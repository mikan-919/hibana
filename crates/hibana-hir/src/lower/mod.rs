//! マルチモジュール・衛生マーク `(name, mark)` & `origin_mod` 対応の Surface AST -> HIR 変換（責務別分割）。
//! - `decl.rs`: 宣言収集・インポート表構築・宣言降下・公開シグネチャの非公開型リーク検査・`test`/`describe`/`it` 展開
//! - `ty_pat.rs`: 型式・`with` 要求・`match`/`let` パターン降下
//! - `stmt.rs`: ブロック・文・`for .. in` 脱糖
//! - `expr.rs`: 式・パス解決・組み込み関数（`Ref<T>`, 文字列, `std::math`）・埋め込み文字列脱糖

mod call;
mod collect;
mod decl;
mod expr;
mod pub_check;
mod stmt;
mod ty_pat;

use crate::loader::LoadedModule;
use crate::loader_expand::LoadedBundle;
use crate::{
    BUILTIN_ASYNC_TRAIT, BUILTIN_CONSOLE_TRAIT, BUILTIN_FAIL_TRAIT, BUILTIN_STDERR_TRAIT,
    ENTRY_MODULE, EffectParamId, HirEnumId, HirFnId, HirLocalId, HirPat, HirPatKind, HirProgram,
    HirStructId, HirType, HirTypeAlias, HirTypeKind, ModuleId, TraitId, TypeAliasId, TypeParamId,
};
use hibana_span::{Error, R, SourceFile, Span};
use hibana_syntax::lexer::SyntaxContext;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypeDefRef {
    Alias(TypeAliasId, bool /* is_pub */, usize /* arity */),
    Struct(
        HirStructId,
        bool,  /* is_pub */
        usize, /* arity */
        bool,  /* is_tuple */
    ),
    Enum(HirEnumId, bool /* is_pub */, usize /* arity */),
}

impl TypeDefRef {
    pub(crate) fn is_pub(self) -> bool {
        match self {
            Self::Alias(_, p, _) | Self::Struct(_, p, _, _) | Self::Enum(_, p, _) => p,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CtorRef {
    TupleStruct {
        struct_id: HirStructId,
        is_pub: bool,
        arity: usize,
    },
    Variant {
        enum_id: HirEnumId,
        variant_index: usize,
        is_pub: bool,
        is_record: bool,
        field_count: usize,
    },
}

impl CtorRef {
    pub(crate) fn is_pub(self) -> bool {
        match self {
            Self::TupleStruct { is_pub, .. } | Self::Variant { is_pub, .. } => is_pub,
        }
    }
}

#[derive(Default)]
pub(crate) struct ModuleExports {
    pub(crate) types: HashMap<String, TypeDefRef>,
    pub(crate) traits: HashMap<String, (TraitId, bool /* is_pub */, usize /* arity */)>,
    pub(crate) fns: HashMap<String, (HirFnId, bool /* is_pub */)>,
    pub(crate) assoc_fns: HashMap<(String, String), (HirFnId, bool /* is_pub */)>,
    pub(crate) ctors: HashMap<String, CtorRef>,
    pub(crate) scoped_variants: HashMap<(String, String), CtorRef>,
}

#[derive(Default)]
pub(crate) struct ModuleImportScope {
    pub(crate) qualified_mods: HashMap<String, ModuleId>,
    pub(crate) imported_types: HashMap<String, Vec<(ModuleId, TypeDefRef)>>,
    pub(crate) imported_traits: HashMap<String, Vec<(ModuleId, TraitId, usize)>>,
    pub(crate) imported_fns: HashMap<String, Vec<(ModuleId, HirFnId)>>,
    pub(crate) imported_assoc_fns: HashMap<(String, String), Vec<(ModuleId, HirFnId)>>,
    pub(crate) imported_ctors: HashMap<String, Vec<(ModuleId, CtorRef)>>,
}

pub(crate) fn lower_modules(bundle: LoadedBundle) -> R<HirProgram> {
    let LoadedBundle {
        sources,
        source_texts,
        modules,
        std_mod_id,
        std_collections_mod_id,
        resolved_uses,
        macro_defs,
        macro_traces,
    } = bundle;
    let mut cx = LowerCtx::new(sources, std_mod_id, std_collections_mod_id, &modules);
    cx.collect_all_declarations(&modules)?;
    cx.build_import_scopes(&modules, &resolved_uses)?;
    let mut hir = cx.lower_all_modules(&modules)?;
    hir.source_texts = source_texts;
    hir.macro_defs = macro_defs;
    hir.macro_traces = macro_traces;
    for m in &modules {
        for (u_idx, u) in m.ast.uses.iter().enumerate() {
            if let Some(&target_id) = resolved_uses.get(&(m.id, u_idx)) {
                hir.use_links.push((m.id, u.span, target_id));
            }
        }
    }
    Ok(hir)
}

pub(crate) type EnumVariantsMeta = (String, Vec<(String, bool /* is_record */, Vec<String>)>);

pub(crate) struct LowerCtx {
    pub(crate) sources: Vec<SourceFile>,
    pub(crate) std_mod_id: ModuleId,
    pub(crate) std_collections_mod_id: ModuleId,
    pub(crate) mod_prefixes: HashMap<ModuleId, String>,
    pub(crate) builtin_lib_mods: HashSet<ModuleId>,
    pub(crate) exports: HashMap<ModuleId, ModuleExports>,
    pub(crate) imports: HashMap<ModuleId, ModuleImportScope>,

    pub(crate) struct_fields_meta: HashMap<HirStructId, (String, bool /* is_tuple */, Vec<String>)>,
    pub(crate) enum_variants_meta: HashMap<HirEnumId, EnumVariantsMeta>,
    pub(crate) trait_methods: HashMap<TraitId, Vec<String>>,
    pub(crate) trait_is_cap: HashMap<TraitId, bool>,
    pub(crate) trait_visibility: HashMap<TraitId, (ModuleId, bool /* is_pub */)>,
    pub(crate) struct_visibility: HashMap<HirStructId, (ModuleId, bool)>,
    pub(crate) enum_visibility: HashMap<HirEnumId, (ModuleId, bool)>,
    pub(crate) alias_visibility: HashMap<TypeAliasId, (ModuleId, bool)>,

    pub(crate) option_enum: Option<HirEnumId>,
    pub(crate) result_enum: Option<HirEnumId>,
    pub(crate) json_value_enum: Option<HirEnumId>,
    pub(crate) pair_struct: Option<HirStructId>,
    pub(crate) map_struct: Option<HirStructId>,
    pub(crate) set_struct: Option<HirStructId>,
    pub(crate) eq_trait: Option<TraitId>,
    pub(crate) ord_trait: Option<TraitId>,
    pub(crate) display_trait: Option<TraitId>,
    pub(crate) build_trait: Option<TraitId>,
    pub(crate) fs_trait: Option<TraitId>,
    pub(crate) env_trait: Option<TraitId>,
    pub(crate) http_trait: Option<TraitId>,

    pub(crate) cur_mod: ModuleId,
    pub(crate) in_self_ty_context: bool,
    pub(crate) in_verify_block: bool,
    pub(crate) spec_only_mods: HashSet<ModuleId>,
    pub(crate) companion_of_mod: HashMap<ModuleId, ModuleId>,
    pub(crate) type_params_scope: HashMap<String, TypeParamId>,
    pub(crate) effect_params_scope: HashMap<String, EffectParamId>,

    pub(crate) next_local: u32,
    pub(crate) next_type_param: u32,
    pub(crate) next_effect_param: u32,
    pub(crate) next_fn_id: u32,
    /// 衛生マーク `(変数名, mark)` ごとに分離されたローカル変数スコープ。
    pub(crate) scopes: Vec<HashMap<(String, u32), (HirLocalId, bool /* mutable */)>>,
}

impl LowerCtx {
    pub(crate) fn lower_impl(&mut self, d: &hibana_syntax::ImplDecl) -> R<crate::HirImpl> {
        let (tparams, eparams) = self.enter_generics(&d.generics)?;
        if !eparams.is_empty() {
            return self.err("impl に Capability 引数は指定できません", d.span);
        }
        let (trait_id, arity) = self.lookup_trait_def_ctx(
            d.trait_ctx,
            d.trait_module.as_deref(),
            &d.trait_name,
            d.span,
        )?;
        if self.trait_is_cap.get(&trait_id).copied().unwrap_or(false) {
            return self.err(
                format!(
                    "{} は capability のため impl できません（'with {} {{ ... }} in {{ ... }}' でハンドラを提供してください）",
                    d.trait_name, d.trait_name
                ),
                d.span,
            );
        }
        if d.trait_args.len() != arity {
            return self.err(
                format!("トレイト {} の型引数数が一致しません", d.trait_name),
                d.span,
            );
        }
        let mut trait_args = Vec::with_capacity(d.trait_args.len());
        for ta in &d.trait_args {
            trait_args.push(self.lower_type(ta)?);
        }
        let target_ty = self.lower_type(&d.target_ty)?;
        let mut methods = Vec::with_capacity(d.methods.len());
        for m in &d.methods {
            self.push_scope();
            let self_local = self.bind_local(m.self_param.clone(), m.self_ctx, false);
            let mut params = Vec::with_capacity(m.params.len());
            for (pname, pctx, pty) in &m.params {
                let hty = self.lower_type(pty)?;
                let pid = self.bind_local(pname.clone(), *pctx, false);
                params.push(crate::HirParam {
                    id: pid,
                    name: pname.clone(),
                    ty: hty,
                    span: pty.span,
                });
            }
            let ret = match &m.ret {
                Some(r) => self.lower_type(r)?,
                None => crate::HirType {
                    kind: crate::HirTypeKind::Unit,
                    span: m.span,
                },
            };
            let effects = match &m.effects {
                Some(es) => Some(self.lower_with_reqs(es)?),
                None => None,
            };
            let body = self.lower_block(&m.body)?;
            self.pop_scope();
            methods.push(crate::HirImplMethod {
                name: m.name.clone(),
                self_local,
                self_name: m.self_param.clone(),
                params,
                ret,
                effects,
                body,
                span: m.span,
            });
        }
        self.clear_generics();
        Ok(crate::HirImpl {
            module: self.cur_mod,
            type_params: tparams,
            trait_id,
            trait_args,
            target_ty,
            methods,
            span: d.span,
        })
    }

    fn new(
        sources: Vec<SourceFile>,
        std_mod_id: ModuleId,
        std_collections_mod_id: ModuleId,
        modules: &[LoadedModule],
    ) -> Self {
        let mut trait_methods = HashMap::new();
        trait_methods.insert(BUILTIN_CONSOLE_TRAIT, vec!["println".into()]);
        trait_methods.insert(
            BUILTIN_ASYNC_TRAIT,
            vec!["sleep_ms".into(), "yield_now".into()],
        );
        trait_methods.insert(BUILTIN_FAIL_TRAIT, vec!["fail".into()]);
        trait_methods.insert(BUILTIN_STDERR_TRAIT, vec!["eprintln".into()]);
        let mut trait_is_cap = HashMap::new();
        trait_is_cap.insert(BUILTIN_CONSOLE_TRAIT, true);
        trait_is_cap.insert(BUILTIN_ASYNC_TRAIT, true);
        trait_is_cap.insert(BUILTIN_FAIL_TRAIT, true);
        trait_is_cap.insert(BUILTIN_STDERR_TRAIT, true);
        let mut trait_visibility = HashMap::new();
        trait_visibility.insert(BUILTIN_CONSOLE_TRAIT, (ENTRY_MODULE, true));
        trait_visibility.insert(BUILTIN_ASYNC_TRAIT, (ENTRY_MODULE, true));
        trait_visibility.insert(BUILTIN_FAIL_TRAIT, (ENTRY_MODULE, true));
        trait_visibility.insert(BUILTIN_STDERR_TRAIT, (ENTRY_MODULE, true));
        let mut mod_prefixes = HashMap::new();
        let mut builtin_lib_mods = HashSet::new();
        let mut spec_only_mods = HashSet::new();
        let mut companion_of_mod = HashMap::new();
        for m in modules {
            mod_prefixes.insert(m.id, m.display_prefix.clone());
            if m.is_builtin_lib {
                builtin_lib_mods.insert(m.id);
            }
            if m.is_spec_only {
                spec_only_mods.insert(m.id);
            }
            if let Some(comp) = m.companion_of {
                companion_of_mod.insert(m.id, comp);
            }
        }
        Self {
            sources,
            std_mod_id,
            std_collections_mod_id,
            mod_prefixes,
            builtin_lib_mods,
            exports: HashMap::new(),
            imports: HashMap::new(),
            struct_fields_meta: HashMap::new(),
            enum_variants_meta: HashMap::new(),
            trait_methods,
            trait_is_cap,
            trait_visibility,
            struct_visibility: HashMap::new(),
            enum_visibility: HashMap::new(),
            alias_visibility: HashMap::new(),
            option_enum: None,
            result_enum: None,
            json_value_enum: None,
            pair_struct: None,
            map_struct: None,
            set_struct: None,
            eq_trait: None,
            ord_trait: None,
            display_trait: None,
            build_trait: None,
            fs_trait: None,
            env_trait: None,
            http_trait: None,
            cur_mod: ENTRY_MODULE,
            in_self_ty_context: false,
            in_verify_block: false,
            spec_only_mods,
            companion_of_mod,
            type_params_scope: HashMap::new(),
            effect_params_scope: HashMap::new(),
            next_local: 0,
            next_type_param: 0,
            next_effect_param: 0,
            next_fn_id: 0,
            scopes: vec![HashMap::new()],
        }
    }

    pub(crate) fn err<T>(&self, msg: impl Into<String>, span: Span) -> R<T> {
        Err(Error::new(msg).at(span).with_sources(&self.sources))
    }

    /// トークンの生成元モジュール（`exports` に存在すればそちら、無ければ `cur_mod`）。
    pub(crate) fn eff_mod(&self, ctx: SyntaxContext) -> ModuleId {
        let m = ModuleId(ctx.origin_mod);
        if self.exports.contains_key(&m) {
            m
        } else {
            self.cur_mod
        }
    }

    pub(crate) fn fresh_local(&mut self) -> HirLocalId {
        let id = HirLocalId(self.next_local);
        self.next_local += 1;
        id
    }

    pub(crate) fn fresh_type_param(&mut self) -> TypeParamId {
        let id = TypeParamId(self.next_type_param);
        self.next_type_param += 1;
        id
    }

    pub(crate) fn fresh_effect_param(&mut self) -> EffectParamId {
        let id = EffectParamId(self.next_effect_param);
        self.next_effect_param += 1;
        id
    }

    pub(crate) fn fresh_fn_id(&mut self) -> HirFnId {
        let id = HirFnId(self.next_fn_id);
        self.next_fn_id += 1;
        id
    }

    pub(crate) fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub(crate) fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    pub(crate) fn bind_local(
        &mut self,
        name: String,
        ctx: SyntaxContext,
        mutable: bool,
    ) -> HirLocalId {
        let id = self.fresh_local();
        self.scopes
            .last_mut()
            .expect("scope exists")
            .insert((name, ctx.mark), (id, mutable));
        id
    }

    pub(crate) fn lookup_local(
        &self,
        name: &str,
        ctx: SyntaxContext,
    ) -> Option<(HirLocalId, bool)> {
        let key = (name.to_string(), ctx.mark);
        self.scopes.iter().rev().find_map(|s| s.get(&key).copied())
    }

    pub(crate) fn resolve_qualified_mod_from(
        &self,
        from_mod: ModuleId,
        mod_name: &str,
        span: Span,
    ) -> R<ModuleId> {
        self.imports[&from_mod]
            .qualified_mods
            .get(mod_name)
            .copied()
            .ok_or_else(|| {
                Error::new(format!(
                    "モジュール {mod_name} は未定義（`use {mod_name}` で取り込まれていません）"
                ))
                .at(span)
                .with_sources(&self.sources)
            })
    }

    pub(crate) fn lookup_type_def_ctx(
        &self,
        ctx: SyntaxContext,
        module: Option<&str>,
        name: &str,
        span: Span,
    ) -> R<TypeDefRef> {
        let from_mod = self.eff_mod(ctx);
        if let Some(mname) = module {
            let target_id = self.resolve_qualified_mod_from(from_mod, mname, span)?;
            let Some(&tref) = self.exports[&target_id].types.get(name) else {
                return self.err(format!("未定義の型: {mname}::{name}"), span);
            };
            let is_comp = self.companion_of_mod.get(&from_mod) == Some(&target_id);
            if target_id != from_mod && !is_comp && !tref.is_pub() {
                return self.err(format!("型 {mname}::{name} は非公開です"), span);
            }
            return Ok(tref);
        }
        if let Some(&tref) = self.exports[&from_mod].types.get(name) {
            return Ok(tref);
        }
        if let Some(cands) = self.imports[&from_mod].imported_types.get(name) {
            if cands.len() > 1 {
                return self.err(
                    format!("インポートされた型 {name} が複数のモジュールにあり曖昧です"),
                    span,
                );
            }
            return Ok(cands[0].1);
        }
        if matches!(name, "Result" | "Option")
            && let Some(&tref) = self.exports[&self.std_mod_id].types.get(name)
        {
            return Ok(tref);
        }
        if !self.builtin_lib_mods.contains(&from_mod) {
            for (&mid, exp) in &self.exports {
                if mid != from_mod
                    && !self.builtin_lib_mods.contains(&mid)
                    && let Some(&tref) = exp.types.get(name)
                    && !tref.is_pub()
                {
                    return self.err(format!("型 {name} は非公開です"), span);
                }
            }
        }
        self.err(format!("未定義の型: {name}"), span)
    }

    pub(crate) fn lookup_trait_def_ctx(
        &self,
        ctx: SyntaxContext,
        module: Option<&str>,
        name: &str,
        span: Span,
    ) -> R<(TraitId, usize)> {
        let from_mod = self.eff_mod(ctx);
        if module.is_none() && name == "Console" {
            return Ok((BUILTIN_CONSOLE_TRAIT, 0));
        }
        if module.is_none() && name == "Stderr" {
            return Ok((BUILTIN_STDERR_TRAIT, 0));
        }
        if module.is_none() && name == "Async" {
            return Ok((BUILTIN_ASYNC_TRAIT, 0));
        }
        if module.is_none() && name == "Fail" {
            return Ok((BUILTIN_FAIL_TRAIT, 1));
        }
        if let Some(mname) = module {
            let target_id = self.resolve_qualified_mod_from(from_mod, mname, span)?;
            let Some(&(tid, is_pub, arity)) = self.exports[&target_id].traits.get(name) else {
                return self.err(format!("未定義のトレイト: {mname}::{name}"), span);
            };
            if target_id != from_mod && !is_pub {
                return self.err(format!("トレイト {mname}::{name} は非公開です"), span);
            }
            return Ok((tid, arity));
        }
        if let Some(&(tid, _, arity)) = self.exports[&from_mod].traits.get(name) {
            return Ok((tid, arity));
        }
        if let Some(cands) = self.imports[&from_mod].imported_traits.get(name) {
            if cands.len() > 1 {
                return self.err(
                    format!("インポートされたトレイト {name} が複数のモジュールにあり曖昧です"),
                    span,
                );
            }
            return Ok((cands[0].1, cands[0].2));
        }
        if !self.builtin_lib_mods.contains(&from_mod) {
            for (&mid, exp) in &self.exports {
                if mid != from_mod
                    && !self.builtin_lib_mods.contains(&mid)
                    && let Some(&(_, is_pub, _)) = exp.traits.get(name)
                    && !is_pub
                {
                    return self.err(format!("トレイト {name} は非公開です"), span);
                }
            }
        }
        self.err(format!("未定義のトレイト: {name}"), span)
    }

    pub(crate) fn lookup_ctor_unqualified_ctx(
        &self,
        ctx: SyntaxContext,
        name: &str,
        span: Span,
    ) -> R<Option<CtorRef>> {
        let from_mod = self.eff_mod(ctx);
        if let Some(&cref) = self.exports[&from_mod].ctors.get(name) {
            return Ok(Some(cref));
        }
        if let Some(cands) = self.imports[&from_mod].imported_ctors.get(name) {
            if cands.len() > 1 {
                return self.err(
                    format!("インポートされた構築子 {name} が複数のモジュールにあり曖昧です"),
                    span,
                );
            }
            return Ok(Some(cands[0].1));
        }
        if matches!(name, "Ok" | "Err" | "Some" | "None")
            && let Some(&cref) = self.exports[&self.std_mod_id].ctors.get(name)
        {
            return Ok(Some(cref));
        }
        if !self.builtin_lib_mods.contains(&from_mod) {
            for (&mid, exp) in &self.exports {
                if mid != from_mod
                    && !self.builtin_lib_mods.contains(&mid)
                    && let Some(&cref) = exp.ctors.get(name)
                    && !cref.is_pub()
                {
                    return self.err(format!("構築子 {name} は非公開です"), span);
                }
            }
        }
        Ok(None)
    }

    pub(crate) fn lookup_ctor_path_ctx(
        &self,
        ctx: SyntaxContext,
        path: &[String],
        span: Span,
    ) -> R<Option<CtorRef>> {
        let from_mod = self.eff_mod(ctx);
        match path {
            [single] => self.lookup_ctor_unqualified_ctx(ctx, single, span),
            [a, b] => {
                if let Some(&cref) = self.exports[&from_mod]
                    .scoped_variants
                    .get(&(a.clone(), b.clone()))
                {
                    return Ok(Some(cref));
                }
                if let Some(cands) = self.imports[&from_mod].imported_types.get(a) {
                    if cands.len() > 1 {
                        return self.err(
                            format!("インポートされた型 {a} が複数のモジュールにあり曖昧です"),
                            span,
                        );
                    }
                    let (mid, _) = cands[0];
                    if let Some(&cref) = self.exports[&mid]
                        .scoped_variants
                        .get(&(a.clone(), b.clone()))
                    {
                        return Ok(Some(cref));
                    }
                }
                if matches!(a.as_str(), "Option" | "Result")
                    && let Some(&cref) = self.exports[&self.std_mod_id]
                        .scoped_variants
                        .get(&(a.clone(), b.clone()))
                {
                    return Ok(Some(cref));
                }
                if let Some(&target_id) = self.imports[&from_mod].qualified_mods.get(a)
                    && let Some(&cref) = self.exports[&target_id].ctors.get(b)
                {
                    if target_id != from_mod && !cref.is_pub() {
                        return self.err(format!("構築子 {a}::{b} は非公開です"), span);
                    }
                    return Ok(Some(cref));
                }
                Ok(None)
            }
            [mname, ename, vname] => {
                let target_id = self.resolve_qualified_mod_from(from_mod, mname, span)?;
                if let Some(&cref) = self.exports[&target_id]
                    .scoped_variants
                    .get(&(ename.clone(), vname.clone()))
                {
                    if target_id != from_mod && !cref.is_pub() {
                        return self.err(
                            format!("構築子 {mname}::{ename}::{vname} は非公開です"),
                            span,
                        );
                    }
                    return Ok(Some(cref));
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }
}

pub(crate) fn push_unique_by<K: Eq + std::hash::Hash, V>(
    map: &mut HashMap<K, Vec<V>>,
    k: K,
    v: V,
    same: impl Fn(&V, &V) -> bool,
) {
    let list = map.entry(k).or_default();
    if !list.iter().any(|existing| same(existing, &v)) {
        list.push(v);
    }
}

pub(crate) fn split_path_mod_and_name<'a>(
    path: &'a [String],
    span: Span,
    sources: &[SourceFile],
) -> R<(Option<&'a str>, &'a str)> {
    match path {
        [name] => Ok((None, name.as_str())),
        [mname, name] => Ok((Some(mname.as_str()), name.as_str())),
        _ => Err(Error::new("修飾パスが深すぎます")
            .at(span)
            .with_sources(sources)),
    }
}

pub(crate) fn is_irrefutable_struct_pat(pat: &HirPat) -> bool {
    match &pat.kind {
        HirPatKind::Wildcard | HirPatKind::Bind(..) => true,
        HirPatKind::Struct { fields, .. } => fields.iter().all(is_irrefutable_struct_pat),
        _ => false,
    }
}

pub(crate) fn check_alias_cycles(aliases: &[HirTypeAlias], sources: &[SourceFile]) -> R<()> {
    let map: HashMap<TypeAliasId, &HirTypeAlias> = aliases.iter().map(|a| (a.id, a)).collect();
    for a in aliases {
        let mut visiting = HashSet::new();
        visit_alias(a.id, &map, &mut visiting, a.span, sources)?;
    }
    Ok(())
}

fn visit_alias(
    id: TypeAliasId,
    map: &HashMap<TypeAliasId, &HirTypeAlias>,
    visiting: &mut HashSet<TypeAliasId>,
    span: Span,
    sources: &[SourceFile],
) -> R<()> {
    if !visiting.insert(id) {
        return Err(Error::new("型別名が循環しています")
            .at(span)
            .with_sources(sources));
    }
    if let Some(a) = map.get(&id) {
        visit_type_aliases(&a.ty, map, visiting, span, sources)?;
    }
    visiting.remove(&id);
    Ok(())
}

fn visit_type_aliases(
    ty: &HirType,
    map: &HashMap<TypeAliasId, &HirTypeAlias>,
    visiting: &mut HashSet<TypeAliasId>,
    span: Span,
    sources: &[SourceFile],
) -> R<()> {
    match &ty.kind {
        HirTypeKind::Alias(aid, args) => {
            visit_alias(*aid, map, visiting, span, sources)?;
            for arg in args {
                visit_type_aliases(arg, map, visiting, span, sources)?;
            }
        }
        HirTypeKind::Struct(_, args) | HirTypeKind::Enum(_, args) => {
            for arg in args {
                visit_type_aliases(arg, map, visiting, span, sources)?;
            }
        }
        HirTypeKind::Vec(inner)
        | HirTypeKind::Ref(inner)
        | HirTypeKind::Refine { base: inner, .. } => {
            visit_type_aliases(inner, map, visiting, span, sources)?;
        }
        HirTypeKind::Fn { params, ret, .. } => {
            for p in params {
                visit_type_aliases(p, map, visiting, span, sources)?;
            }
            visit_type_aliases(ret, map, visiting, span, sources)?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{BUILTIN_CONSOLE_TRAIT, BUILTIN_STDERR_TRAIT, HirExprKind, lower_program};
    use hibana_syntax::parse;

    #[test]
    fn put_and_eput_desugar_to_console_and_stderr_capabilities() {
        let ast = parse("fn main() { put(42)\neput('warn') }").unwrap();
        let hir = lower_program(&ast).unwrap();
        let main_fn = hir.functions.iter().find(|f| f.name == "main").unwrap();
        let Some(tail) = &main_fn.body.tail else {
            panic!("expected tail");
        };
        assert!(matches!(
            &tail.kind,
            HirExprKind::CallEffect {
                trait_id,
                method,
                ..
            } if *trait_id == BUILTIN_STDERR_TRAIT && method == "eprintln"
        ));
        assert!(matches!(
            &main_fn.body.stmts[0],
            crate::HirStmt::Expr(crate::HirExpr {
                kind: HirExprKind::CallEffect {
                    trait_id,
                    method,
                    ..
                },
                ..
            }) if *trait_id == BUILTIN_CONSOLE_TRAIT && method == "println"
        ));
    }

    #[test]
    fn rejects_immutable_assign_and_legacy_number() {
        let ast1 = parse("fn main() { let x = 1\nx = 2 }").unwrap();
        let err1 = lower_program(&ast1).unwrap_err();
        assert!(err1.msg.contains("書き換えできない変数への代入"));

        let ast2 = parse("fn f(x: number) {}").unwrap();
        let err2 = lower_program(&ast2).unwrap_err();
        assert!(err2.msg.contains("number 型は廃止されました"));
    }

    #[test]
    fn lowers_verify_assume_assert_and_rejects_outside_assume() {
        let ast = parse(
            "fn clamp(x: int, lo: int, hi: int) -> int { x }\nverify 'ok' (x: int, lo: int, hi: int[h -> lo <= h]) {\n    assume(lo <= hi)\n    assert(clamp(x, lo, hi) == x)\n}\n",
        )
        .unwrap();
        let hir = lower_program(&ast).unwrap();
        assert_eq!(hir.verifies.len(), 1);
        assert_eq!(hir.verifies[0].params.len(), 3);

        let bad = parse("fn main() { assume(true) }").unwrap();
        let err = lower_program(&bad).unwrap_err();
        assert!(err.msg.contains("assume は verify ブロック内でのみ"));
    }
}
