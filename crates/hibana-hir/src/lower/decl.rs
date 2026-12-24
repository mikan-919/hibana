//! 宣言降下・公開シグネチャの非公開型リーク検査・`test` ブロック展開。

use super::{LowerCtx, TypeDefRef, check_alias_cycles, split_req_maps};
use crate::loader::LoadedModule;
use crate::{
    AssocOwner, BUILTIN_ASYNC_TRAIT, BUILTIN_CONSOLE_TRAIT, BuiltinCall, ENTRY_MODULE, HirBlock,
    HirEffectItem, HirEffectParam, HirEnum, HirExpr, HirExprKind, HirExternFn, HirExternFnId,
    HirFn, HirFnId, HirImpl, HirImplMethod, HirModuleInfo, HirParam, HirProgram, HirStruct,
    HirTrait, HirTraitBound, HirTraitMethod, HirType, HirTypeAlias, HirTypeKind, HirTypeParam,
    HirVariant, HirWithReq, ModuleId,
};
use hibana_span::{R, Span};
use hibana_syntax::lexer::SyntaxContext;
use hibana_syntax::{
    Block, GenericKind, GenericParam, ImplDecl, Item, Stmt, TestBody, TestDecl, TestSuiteEntry,
    TraitBound,
};
use std::collections::HashSet;

impl LowerCtx {
    pub(crate) fn lower_all_modules(&mut self, modules: &[LoadedModule]) -> R<HirProgram> {
        let default_span = Span::default();
        let mut traits = vec![
            HirTrait {
                id: BUILTIN_CONSOLE_TRAIT,
                module: ENTRY_MODULE,
                is_pub: true,
                name: "Console".into(),
                type_params: Vec::new(),
                super_traits: Vec::new(),
                methods: vec![HirTraitMethod {
                    name: "println".into(),
                    self_local: None,
                    params: vec![(
                        self.fresh_local(),
                        "msg".into(),
                        HirType {
                            kind: HirTypeKind::Str,
                            span: default_span,
                        },
                    )],
                    ret: HirType {
                        kind: HirTypeKind::Unit,
                        span: default_span,
                    },
                    effects: Some(Vec::new()),
                    default_body: None,
                    span: default_span,
                }],
                span: default_span,
            },
            HirTrait {
                id: BUILTIN_ASYNC_TRAIT,
                module: ENTRY_MODULE,
                is_pub: true,
                name: "Async".into(),
                type_params: Vec::new(),
                super_traits: Vec::new(),
                methods: Vec::new(),
                span: default_span,
            },
        ];

        let mut type_aliases = Vec::new();
        let mut structs = Vec::new();
        let mut enums = Vec::new();
        let mut impls = Vec::new();
        let mut extern_fns = Vec::new();
        let mut functions = Vec::new();
        let mut tests = Vec::new();

        let mod_infos: Vec<HirModuleInfo> = modules
            .iter()
            .map(|m| HirModuleInfo {
                id: m.id,
                display_prefix: m.display_prefix.clone(),
            })
            .collect();

        for m in modules {
            self.cur_mod = m.id;
            for item in &m.ast.items {
                match item {
                    Item::Syntax(_) | Item::Macro(_) => {}
                    Item::TypeAlias(d) => {
                        let TypeDefRef::Alias(id, _, _) = self.exports[&m.id].types[&d.name] else {
                            unreachable!()
                        };
                        let (tparams, eparams) = self.enter_generics(&d.generics)?;
                        if !eparams.is_empty() {
                            return self.err("型別名に Effect 引数は指定できません", d.span);
                        }
                        let ty = self.lower_type(&d.ty)?;
                        self.clear_generics();
                        if d.is_pub {
                            self.reject_private_types_in_pub(
                                m.id,
                                &d.name,
                                std::slice::from_ref(&ty),
                                &None,
                                d.span,
                            )?;
                        }
                        type_aliases.push(HirTypeAlias {
                            id,
                            module: m.id,
                            is_pub: d.is_pub,
                            name: d.name.clone(),
                            type_params: tparams,
                            ty,
                            span: d.span,
                        });
                    }
                    Item::Struct(d) => {
                        let TypeDefRef::Struct(id, _, _, is_tuple) =
                            self.exports[&m.id].types[&d.name]
                        else {
                            unreachable!()
                        };
                        let (tparams, eparams) = self.enter_generics(&d.generics)?;
                        if !eparams.is_empty() {
                            return self.err("構造体に Effect 引数は指定できません", d.span);
                        }
                        let mut fields = Vec::with_capacity(d.fields.len());
                        let mut seen = HashSet::new();
                        for (fname, fty) in &d.fields {
                            if !seen.insert(fname.clone()) {
                                return self.err(
                                    format!(
                                        "構造体 {} のフィールド {} が重複しています",
                                        d.name, fname
                                    ),
                                    d.span,
                                );
                            }
                            fields.push((fname.clone(), self.lower_type(fty)?));
                        }
                        self.clear_generics();
                        if d.is_pub {
                            let ftys: Vec<HirType> =
                                fields.iter().map(|(_, t)| t.clone()).collect();
                            self.reject_private_types_in_pub(m.id, &d.name, &ftys, &None, d.span)?;
                        }
                        structs.push(HirStruct {
                            id,
                            module: m.id,
                            is_pub: d.is_pub,
                            name: d.name.clone(),
                            type_params: tparams,
                            is_tuple,
                            fields,
                            span: d.span,
                        });
                    }
                    Item::Enum(d) => {
                        let TypeDefRef::Enum(id, _, _) = self.exports[&m.id].types[&d.name] else {
                            unreachable!()
                        };
                        let (tparams, eparams) = self.enter_generics(&d.generics)?;
                        if !eparams.is_empty() {
                            return self.err("列挙型に Effect 引数は指定できません", d.span);
                        }
                        let mut variants = Vec::with_capacity(d.variants.len());
                        let mut seen_v = HashSet::new();
                        let mut all_ftys = Vec::new();
                        for v in &d.variants {
                            if !seen_v.insert(v.name.clone()) {
                                return self.err(
                                    format!(
                                        "列挙型 {} の構築子 {} が重複しています",
                                        d.name, v.name
                                    ),
                                    v.span,
                                );
                            }
                            let mut fields = Vec::with_capacity(v.fields.len());
                            for (fname, fty) in &v.fields {
                                let hty = self.lower_type(fty)?;
                                all_ftys.push(hty.clone());
                                fields.push((fname.clone(), hty));
                            }
                            variants.push(HirVariant {
                                name: v.name.clone(),
                                fields,
                                span: v.span,
                            });
                        }
                        self.clear_generics();
                        if d.is_pub {
                            self.reject_private_types_in_pub(
                                m.id, &d.name, &all_ftys, &None, d.span,
                            )?;
                        }
                        enums.push(HirEnum {
                            id,
                            module: m.id,
                            is_pub: d.is_pub,
                            name: d.name.clone(),
                            type_params: tparams,
                            variants,
                            span: d.span,
                        });
                    }
                    Item::Trait(d) => {
                        let (id, _, _) = self.exports[&m.id].traits[&d.name];
                        let (tparams, eparams) = self.enter_generics(&d.generics)?;
                        if !eparams.is_empty() {
                            return self.err("トレイトに Effect 引数は指定できません", d.span);
                        }
                        self.in_self_ty_context = true;
                        let mut super_traits = Vec::with_capacity(d.super_traits.len());
                        for sb in &d.super_traits {
                            super_traits.push(self.lower_trait_bound(sb)?);
                        }
                        let mut methods = Vec::with_capacity(d.methods.len());
                        for tm in &d.methods {
                            self.push_scope();
                            let self_local =
                                self.bind_local("self".into(), SyntaxContext::default(), false);
                            let mut params = Vec::with_capacity(tm.params.len());
                            for (pname, pty) in &tm.params {
                                let hty = self.lower_type(pty)?;
                                let pid =
                                    self.bind_local(pname.clone(), SyntaxContext::default(), false);
                                params.push((pid, pname.clone(), hty));
                            }
                            let ret = match &tm.ret {
                                Some(r) => self.lower_type(r)?,
                                None => HirType {
                                    kind: HirTypeKind::Unit,
                                    span: tm.span,
                                },
                            };
                            let effects = match &tm.effects {
                                Some(es) => Some(self.lower_with_reqs(es)?),
                                None => None,
                            };
                            if d.is_pub {
                                let mut sig_tys: Vec<HirType> =
                                    params.iter().map(|(_, _, t)| t.clone()).collect();
                                sig_tys.push(ret.clone());
                                self.reject_private_types_in_pub(
                                    m.id, &d.name, &sig_tys, &effects, tm.span,
                                )?;
                            }
                            let default_body = match &tm.default_body {
                                Some(b) => Some(self.lower_block(b)?),
                                None => None,
                            };
                            self.pop_scope();
                            methods.push(HirTraitMethod {
                                name: tm.name.clone(),
                                self_local: Some(self_local),
                                params,
                                ret,
                                effects,
                                default_body,
                                span: tm.span,
                            });
                        }
                        self.in_self_ty_context = false;
                        self.clear_generics();
                        traits.push(HirTrait {
                            id,
                            module: m.id,
                            is_pub: d.is_pub,
                            name: d.name.clone(),
                            type_params: tparams,
                            super_traits,
                            methods,
                            span: d.span,
                        });
                    }
                    Item::Impl(d) => {
                        impls.push(self.lower_impl(d)?);
                    }
                    Item::Fn(d) => {
                        let id = if let Some(owner) = &d.owner_type {
                            self.exports[&m.id].assoc_fns[&(owner.clone(), d.name.clone())].0
                        } else {
                            self.exports[&m.id].fns[&d.name].0
                        };
                        let owner = match &d.owner_type {
                            Some(oname) => Some(self.resolve_assoc_owner(oname, d.span)?),
                            None => None,
                        };
                        let (tparams, eparams) = self.enter_generics(&d.generics)?;
                        self.push_scope();
                        let mut params = Vec::with_capacity(d.params.len());
                        for (pname, pctx, pty) in &d.params {
                            let hty = self.lower_type(pty)?;
                            let pid = self.bind_local(pname.clone(), *pctx, false);
                            params.push(HirParam {
                                id: pid,
                                name: pname.clone(),
                                ty: hty,
                                span: pty.span,
                            });
                        }
                        let ret = match &d.ret {
                            Some(r) => self.lower_type(r)?,
                            None => HirType {
                                kind: HirTypeKind::Unit,
                                span: d.span,
                            },
                        };
                        let effects = match &d.effects {
                            Some(es) => Some(self.lower_with_reqs(es)?),
                            None => None,
                        };
                        if d.is_pub {
                            let mut sig_tys: Vec<HirType> =
                                params.iter().map(|p| p.ty.clone()).collect();
                            sig_tys.push(ret.clone());
                            let decl_name = match &d.owner_type {
                                Some(o) => format!("{o}::{}", d.name),
                                None => d.name.clone(),
                            };
                            self.reject_private_types_in_pub(
                                m.id, &decl_name, &sig_tys, &effects, d.span,
                            )?;
                        }
                        let (named_map, unnamed_vec) =
                            split_req_maps(&effects, d.effects.as_deref());
                        self.named_reqs.push(named_map);
                        self.unnamed_reqs.push(unnamed_vec);
                        let body = self.lower_block(&d.body)?;
                        self.unnamed_reqs.pop();
                        self.named_reqs.pop();
                        self.pop_scope();
                        self.clear_generics();

                        functions.push(HirFn {
                            id,
                            module: m.id,
                            is_pub: d.is_pub,
                            owner,
                            name: d.name.clone(),
                            type_params: tparams,
                            effect_params: eparams,
                            params,
                            ret,
                            effects,
                            body,
                            span: d.span,
                        });
                    }
                    Item::Extern(eb) => {
                        for ef in &eb.fns {
                            let fid = self.exports[&m.id].fns[&ef.name].0;
                            self.push_scope();
                            let mut params = Vec::with_capacity(ef.params.len());
                            let mut arg_exprs = Vec::with_capacity(ef.params.len());
                            for (pname, pctx, pty) in &ef.params {
                                let hty = self.lower_type(pty)?;
                                let pid = self.bind_local(pname.clone(), *pctx, false);
                                params.push(HirParam {
                                    id: pid,
                                    name: pname.clone(),
                                    ty: hty,
                                    span: pty.span,
                                });
                                arg_exprs.push(HirExpr {
                                    kind: HirExprKind::Local(pid),
                                    span: pty.span,
                                });
                            }
                            let ret = match &ef.ret {
                                Some(r) => self.lower_type(r)?,
                                None => HirType {
                                    kind: HirTypeKind::Unit,
                                    span: ef.span,
                                },
                            };
                            // extern 宣言は本体を持たないため、`with` 省略時は同期（`with {}`）とみなす
                            let lowered_effs = match &ef.effects {
                                Some(es) => self.lower_with_reqs(es)?,
                                None => Vec::new(),
                            };
                            let is_async = !lowered_effs.is_empty();
                            let effects = Some(lowered_effs);
                            if ef.is_pub {
                                let mut sig_tys: Vec<HirType> =
                                    params.iter().map(|p| p.ty.clone()).collect();
                                sig_tys.push(ret.clone());
                                self.reject_private_types_in_pub(
                                    m.id, &ef.name, &sig_tys, &effects, ef.span,
                                )?;
                            }
                            self.pop_scope();

                            let ext_id = HirExternFnId(extern_fns.len() as u32);
                            extern_fns.push(HirExternFn {
                                id: ext_id,
                                js_module: eb.module_spec.clone(),
                                js_name: ef.name.clone(),
                                is_async,
                            });
                            let body = HirBlock {
                                stmts: Vec::new(),
                                tail: Some(Box::new(HirExpr {
                                    kind: HirExprKind::CallBuiltin {
                                        builtin: BuiltinCall::Extern(ext_id),
                                        args: arg_exprs,
                                    },
                                    span: ef.span,
                                })),
                                span: ef.span,
                            };
                            functions.push(HirFn {
                                id: fid,
                                module: m.id,
                                is_pub: ef.is_pub,
                                owner: None,
                                name: ef.name.clone(),
                                type_params: Vec::new(),
                                effect_params: Vec::new(),
                                params,
                                ret,
                                effects,
                                body,
                                span: ef.span,
                            });
                        }
                    }
                    Item::Test(td) => {
                        self.lower_test_decl(td, m.id, &mut functions, &mut tests)?;
                    }
                }
            }
        }

        check_alias_cycles(&type_aliases, &self.sources)?;
        let entry = self.exports[&ENTRY_MODULE]
            .fns
            .get("main")
            .map(|(fid, _)| *fid);

        Ok(HirProgram {
            sources: self.sources.clone(),
            modules: mod_infos,
            type_aliases,
            structs,
            enums,
            traits,
            impls,
            extern_fns,
            functions,
            entry,
            tests,
            option_enum: self.option_enum.expect("std::Option present"),
            result_enum: self.result_enum.expect("std::Result present"),
            eq_trait: self.eq_trait,
            ord_trait: self.ord_trait,
            display_trait: self.display_trait,
            build_trait: self.build_trait,
            fs_trait: self.fs_trait,
            env_trait: self.env_trait,
        })
    }

    fn lower_test_decl(
        &mut self,
        td: &TestDecl,
        mod_id: ModuleId,
        functions: &mut Vec<HirFn>,
        tests: &mut Vec<(String, ModuleId, HirFnId)>,
    ) -> R<()> {
        let mut flat_cases: Vec<(String, Block, Span)> = Vec::new();
        match &td.body {
            TestBody::Simple(block) => {
                flat_cases.push((td.name.clone(), block.clone(), td.span));
            }
            TestBody::Suite { setup, entries } => {
                collect_suite_cases(&td.name, setup, entries, &mut flat_cases);
            }
        }
        for (idx, (label, block, case_span)) in flat_cases.into_iter().enumerate() {
            let fid = self.fresh_fn_id();
            let hbody = self.lower_block(&block)?;
            functions.push(HirFn {
                id: fid,
                module: mod_id,
                is_pub: false,
                owner: None,
                name: format!("$test_{}_{idx}", tests.len()),
                type_params: Vec::new(),
                effect_params: Vec::new(),
                params: Vec::new(),
                ret: HirType {
                    kind: HirTypeKind::Unit,
                    span: case_span,
                },
                effects: None,
                body: hbody,
                span: case_span,
            });
            tests.push((label, mod_id, fid));
        }
        Ok(())
    }

    fn reject_private_types_in_pub(
        &self,
        decl_mod: ModuleId,
        decl_name: &str,
        tys: &[HirType],
        effects: &Option<Vec<HirWithReq>>,
        span: Span,
    ) -> R<()> {
        let full_decl = match self.mod_prefixes.get(&decl_mod) {
            Some(p) if !p.is_empty() => format!("{p}::{decl_name}"),
            _ => decl_name.to_string(),
        };
        for ty in tys {
            if let Some(priv_name) = self.find_private_in_type(ty) {
                return self.err(
                    format!("公開宣言 {full_decl} に非公開型 {priv_name} は使えません"),
                    span,
                );
            }
        }
        if let Some(reqs) = effects {
            for r in reqs {
                if let HirEffectItem::Trait {
                    trait_id,
                    type_args,
                } = &r.item
                {
                    if let Some(&(tmod, is_pub)) = self.trait_visibility.get(trait_id)
                        && !is_pub
                    {
                        let tname = self.exports[&tmod]
                            .traits
                            .iter()
                            .find_map(|(n, &(id, _, _))| (id == *trait_id).then(|| n.clone()))
                            .unwrap_or_else(|| "?".into());
                        return self.err(
                            format!("公開宣言 {full_decl} に非公開型 {tname} は使えません"),
                            r.span,
                        );
                    }
                    for ta in type_args {
                        if let Some(priv_name) = self.find_private_in_type(ta) {
                            return self.err(
                                format!("公開宣言 {full_decl} に非公開型 {priv_name} は使えません"),
                                r.span,
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn find_private_in_type(&self, ty: &HirType) -> Option<String> {
        match &ty.kind {
            HirTypeKind::Struct(sid, args) => {
                if let Some(&(_, false)) = self.struct_visibility.get(sid) {
                    return Some(self.struct_fields_meta[sid].0.clone());
                }
                args.iter().find_map(|a| self.find_private_in_type(a))
            }
            HirTypeKind::Enum(eid, args) => {
                if let Some(&(_, false)) = self.enum_visibility.get(eid) {
                    return Some(self.enum_variants_meta[eid].0.clone());
                }
                args.iter().find_map(|a| self.find_private_in_type(a))
            }
            HirTypeKind::Alias(aid, args) => {
                if let Some(&(amod, false)) = self.alias_visibility.get(aid) {
                    let aname = self.exports[&amod]
                        .types
                        .iter()
                        .find_map(|(n, tref)| match tref {
                            TypeDefRef::Alias(id, _, _) if *id == *aid => Some(n.clone()),
                            _ => None,
                        })
                        .unwrap_or_else(|| "?".into());
                    return Some(aname);
                }
                args.iter().find_map(|a| self.find_private_in_type(a))
            }
            HirTypeKind::Vec(inner)
            | HirTypeKind::Ref(inner)
            | HirTypeKind::Refine { base: inner, .. } => self.find_private_in_type(inner),
            HirTypeKind::Fn {
                params,
                ret,
                effects,
            } => {
                for p in params {
                    if let Some(hit) = self.find_private_in_type(p) {
                        return Some(hit);
                    }
                }
                if let Some(hit) = self.find_private_in_type(ret) {
                    return Some(hit);
                }
                for req in effects {
                    if let HirEffectItem::Trait {
                        trait_id,
                        type_args,
                    } = &req.item
                    {
                        if let Some(&(tmod, false)) = self.trait_visibility.get(trait_id) {
                            let tname = self.exports[&tmod]
                                .traits
                                .iter()
                                .find_map(|(n, &(id, _, _))| (id == *trait_id).then(|| n.clone()))
                                .unwrap_or_else(|| "?".into());
                            return Some(tname);
                        }
                        for ta in type_args {
                            if let Some(hit) = self.find_private_in_type(ta) {
                                return Some(hit);
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    pub(crate) fn resolve_assoc_owner(&self, name: &str, span: Span) -> R<AssocOwner> {
        match name {
            "int" => Ok(AssocOwner::Int),
            "float" => Ok(AssocOwner::Float),
            "bool" => Ok(AssocOwner::Bool),
            "String" => Ok(AssocOwner::Str),
            "Vec" => Ok(AssocOwner::Vec),
            "Ref" => Ok(AssocOwner::Ref),
            other => {
                let ctx = SyntaxContext {
                    origin_mod: self.cur_mod.0,
                    mark: 0,
                };
                match self.lookup_type_def_ctx(ctx, None, other, span)? {
                    TypeDefRef::Struct(sid, _, _, _) => Ok(AssocOwner::Struct(sid)),
                    TypeDefRef::Enum(eid, _, _) => Ok(AssocOwner::Enum(eid)),
                    TypeDefRef::Alias(..) => self.err("型別名には関連関数を定義できません", span),
                }
            }
        }
    }

    pub(crate) fn enter_generics(
        &mut self,
        generics: &[GenericParam],
    ) -> R<(Vec<HirTypeParam>, Vec<HirEffectParam>)> {
        self.type_params_scope.clear();
        self.effect_params_scope.clear();
        let mut raw_tparams = Vec::new();
        let mut eparams = Vec::new();

        for g in generics {
            if self.type_params_scope.contains_key(&g.name)
                || self.effect_params_scope.contains_key(&g.name)
            {
                return self.err(
                    format!("ジェネリック引数 {} が重複しています", g.name),
                    g.span,
                );
            }
            match &g.kind {
                GenericKind::Type { bounds } => {
                    let id = self.fresh_type_param();
                    self.type_params_scope.insert(g.name.clone(), id);
                    raw_tparams.push((id, g.name.clone(), bounds, g.span));
                }
                GenericKind::Effect => {
                    let id = self.fresh_effect_param();
                    self.effect_params_scope.insert(g.name.clone(), id);
                    eparams.push(HirEffectParam {
                        id,
                        name: g.name.clone(),
                        span: g.span,
                    });
                }
            }
        }

        let mut tparams = Vec::with_capacity(raw_tparams.len());
        for (id, name, bounds, span) in raw_tparams {
            let mut hbounds = Vec::with_capacity(bounds.len());
            for b in bounds {
                hbounds.push(self.lower_trait_bound(b)?);
            }
            tparams.push(HirTypeParam {
                id,
                name,
                bounds: hbounds,
                span,
            });
        }
        Ok((tparams, eparams))
    }

    pub(crate) fn clear_generics(&mut self) {
        self.type_params_scope.clear();
        self.effect_params_scope.clear();
    }

    pub(crate) fn lower_trait_bound(&mut self, b: &TraitBound) -> R<HirTraitBound> {
        let (trait_id, arity) =
            self.lookup_trait_def_ctx(b.ctx, b.module.as_deref(), &b.trait_name, b.span)?;
        if b.type_args.len() != arity {
            return self.err(
                format!(
                    "トレイト {} の型引数数が一致しません（期待: {arity}, 実際: {}）",
                    b.trait_name,
                    b.type_args.len()
                ),
                b.span,
            );
        }
        let mut targs = Vec::with_capacity(b.type_args.len());
        for ta in &b.type_args {
            targs.push(self.lower_type(ta)?);
        }
        Ok(HirTraitBound {
            trait_id,
            type_args: targs,
            span: b.span,
        })
    }

    pub(crate) fn lower_impl(&mut self, d: &ImplDecl) -> R<HirImpl> {
        let (tparams, eparams) = self.enter_generics(&d.generics)?;
        if !eparams.is_empty() {
            return self.err("impl に Effect 引数は指定できません", d.span);
        }
        let (trait_id, arity) = self.lookup_trait_def_ctx(
            d.trait_ctx,
            d.trait_module.as_deref(),
            &d.trait_name,
            d.span,
        )?;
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
                params.push(HirParam {
                    id: pid,
                    name: pname.clone(),
                    ty: hty,
                    span: pty.span,
                });
            }
            let ret = match &m.ret {
                Some(r) => self.lower_type(r)?,
                None => HirType {
                    kind: HirTypeKind::Unit,
                    span: m.span,
                },
            };
            let effects = match &m.effects {
                Some(es) => Some(self.lower_with_reqs(es)?),
                None => None,
            };
            let (named_map, unnamed_vec) = split_req_maps(&effects, m.effects.as_deref());
            self.named_reqs.push(named_map);
            self.unnamed_reqs.push(unnamed_vec);
            let body = self.lower_block(&m.body)?;
            self.unnamed_reqs.pop();
            self.named_reqs.pop();
            self.pop_scope();
            methods.push(HirImplMethod {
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
        Ok(HirImpl {
            module: self.cur_mod,
            type_params: tparams,
            trait_id,
            trait_args,
            target_ty,
            methods,
            span: d.span,
        })
    }
}

fn collect_suite_cases(
    prefix: &str,
    setup: &[Stmt],
    entries: &[TestSuiteEntry],
    out: &mut Vec<(String, Block, Span)>,
) {
    for entry in entries {
        match entry {
            TestSuiteEntry::It { name, body, span } => {
                let label = format!("{prefix} / {name}");
                let mut stmts = setup.to_vec();
                stmts.extend(body.stmts.clone());
                out.push((
                    label,
                    Block {
                        stmts,
                        tail: body.tail.clone(),
                        span: body.span,
                    },
                    *span,
                ));
            }
            TestSuiteEntry::Describe {
                name,
                setup: sub_setup,
                entries: sub_entries,
                ..
            } => {
                let label = format!("{prefix} / {name}");
                let mut combined = setup.to_vec();
                combined.extend(sub_setup.iter().cloned());
                collect_suite_cases(&label, &combined, sub_entries, out);
            }
        }
    }
}
