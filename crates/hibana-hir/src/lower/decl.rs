//! 宣言降下（`type`, `struct`, `enum`, `trait`, `capability`, `impl`, `fn`, `extern`）。

use super::{LowerCtx, TypeDefRef, check_alias_cycles};
use crate::loader::LoadedModule;
use crate::{
    AssocOwner, BUILTIN_ASYNC_TRAIT, BUILTIN_CONSOLE_TRAIT, BUILTIN_FAIL_TRAIT,
    BUILTIN_STDERR_TRAIT, BinaryOp, BuiltinCall, ENTRY_MODULE, HirBlock, HirEffectParam, HirEnum,
    HirExpr, HirExprKind, HirExternFn, HirExternFnId, HirFn, HirImpl, HirImplMethod, HirModuleInfo,
    HirParam, HirProgram, HirStruct, HirTrait, HirTraitBound, HirTraitMethod, HirType,
    HirTypeAlias, HirTypeKind, HirTypeParam, HirVariant,
};
use hibana_span::{R, Span};
use hibana_syntax::lexer::SyntaxContext;
use hibana_syntax::{GenericKind, GenericParam, ImplDecl, Item, TraitBound};
use std::collections::HashSet;

impl LowerCtx {
    pub(crate) fn lower_all_modules(&mut self, modules: &[LoadedModule]) -> R<HirProgram> {
        let default_span = Span::default();
        let fail_tp = self.fresh_type_param();
        let sleep_b = self.fresh_local();
        let sleep_ms_ty = HirType {
            kind: HirTypeKind::Refine {
                base: Box::new(HirType {
                    kind: HirTypeKind::Int,
                    span: default_span,
                }),
                binder: sleep_b,
                binder_name: "x".into(),
                pred: Box::new(HirExpr {
                    kind: HirExprKind::Binary {
                        op: BinaryOp::Ge,
                        lhs: Box::new(HirExpr {
                            kind: HirExprKind::Local(sleep_b),
                            span: default_span,
                        }),
                        rhs: Box::new(HirExpr {
                            kind: HirExprKind::Int(0),
                            span: default_span,
                        }),
                    },
                    span: default_span,
                }),
            },
            span: default_span,
        };
        let mut traits = vec![
            HirTrait {
                id: BUILTIN_CONSOLE_TRAIT,
                module: ENTRY_MODULE,
                is_pub: true,
                is_capability: true,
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
                is_capability: true,
                name: "Async".into(),
                type_params: Vec::new(),
                super_traits: Vec::new(),
                methods: vec![
                    HirTraitMethod {
                        name: "sleep_ms".into(),
                        self_local: None,
                        params: vec![(self.fresh_local(), "ms".into(), sleep_ms_ty)],
                        ret: HirType {
                            kind: HirTypeKind::Unit,
                            span: default_span,
                        },
                        effects: Some(Vec::new()),
                        default_body: None,
                        span: default_span,
                    },
                    HirTraitMethod {
                        name: "yield_now".into(),
                        self_local: None,
                        params: Vec::new(),
                        ret: HirType {
                            kind: HirTypeKind::Unit,
                            span: default_span,
                        },
                        effects: Some(Vec::new()),
                        default_body: None,
                        span: default_span,
                    },
                ],
                span: default_span,
            },
            HirTrait {
                id: BUILTIN_FAIL_TRAIT,
                module: ENTRY_MODULE,
                is_pub: true,
                is_capability: true,
                name: "Fail".into(),
                type_params: vec![HirTypeParam {
                    id: fail_tp,
                    name: "E".into(),
                    bounds: Vec::new(),
                    span: default_span,
                }],
                super_traits: Vec::new(),
                methods: vec![HirTraitMethod {
                    name: "fail".into(),
                    self_local: None,
                    params: vec![(
                        self.fresh_local(),
                        "err".into(),
                        HirType {
                            kind: HirTypeKind::Param(fail_tp),
                            span: default_span,
                        },
                    )],
                    ret: HirType {
                        kind: HirTypeKind::Never,
                        span: default_span,
                    },
                    effects: Some(Vec::new()),
                    default_body: None,
                    span: default_span,
                }],
                span: default_span,
            },
            HirTrait {
                id: BUILTIN_STDERR_TRAIT,
                module: ENTRY_MODULE,
                is_pub: true,
                is_capability: true,
                name: "Stderr".into(),
                type_params: Vec::new(),
                super_traits: Vec::new(),
                methods: vec![HirTraitMethod {
                    name: "eprintln".into(),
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
        ];

        let mut type_aliases = Vec::new();
        let mut structs = Vec::new();
        let mut enums = Vec::new();
        let mut impls = Vec::new();
        let mut extern_fns = Vec::new();
        let mut functions = Vec::new();
        let mut tests = Vec::new();
        let mut verifies = Vec::new();

        let mod_infos: Vec<HirModuleInfo> = modules
            .iter()
            .map(|m| HirModuleInfo {
                id: m.id,
                display_prefix: m.display_prefix.clone(),
                is_spec_only: m.is_spec_only,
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
                            return self.err("型別名に Capability 引数は指定できません", d.span);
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
                        if self
                            .struct_visibility
                            .get(&id)
                            .is_some_and(|&(owner, _)| owner != m.id)
                        {
                            continue;
                        }
                        let (tparams, eparams) = self.enter_generics(&d.generics)?;
                        if !eparams.is_empty() {
                            return self.err("構造体に Capability 引数は指定できません", d.span);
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
                            return self.err("列挙型に Capability 引数は指定できません", d.span);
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
                            return self.err("トレイトに Capability 引数は指定できません", d.span);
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
                            is_capability: false,
                            name: d.name.clone(),
                            type_params: tparams,
                            super_traits,
                            methods,
                            span: d.span,
                        });
                    }
                    Item::Capability(d) => {
                        let (id, _, _) = self.exports[&m.id].traits[&d.name];
                        let (tparams, eparams) = self.enter_generics(&d.generics)?;
                        if !eparams.is_empty() {
                            return self
                                .err("ケイパビリティに Capability 引数は指定できません", d.span);
                        }
                        let mut methods = Vec::with_capacity(d.ops.len());
                        let mut seen_ops = HashSet::new();
                        for op in &d.ops {
                            if !seen_ops.insert(op.name.clone()) {
                                return self.err(
                                    format!(
                                        "ケイパビリティ {} の操作 {} が重複しています",
                                        d.name, op.name
                                    ),
                                    op.span,
                                );
                            }
                            self.push_scope();
                            let mut params = Vec::with_capacity(op.params.len());
                            for (pname, pty) in &op.params {
                                let hty = self.lower_type(pty)?;
                                let pid =
                                    self.bind_local(pname.clone(), SyntaxContext::default(), false);
                                params.push((pid, pname.clone(), hty));
                            }
                            let ret = match &op.ret {
                                Some(r) => self.lower_type(r)?,
                                None => HirType {
                                    kind: HirTypeKind::Unit,
                                    span: op.span,
                                },
                            };
                            let effects = match &op.effects {
                                Some(es) => Some(self.lower_with_reqs(es)?),
                                None => None,
                            };
                            if d.is_pub {
                                let mut sig_tys: Vec<HirType> =
                                    params.iter().map(|(_, _, t)| t.clone()).collect();
                                sig_tys.push(ret.clone());
                                self.reject_private_types_in_pub(
                                    m.id, &d.name, &sig_tys, &effects, op.span,
                                )?;
                            }
                            self.pop_scope();
                            methods.push(HirTraitMethod {
                                name: op.name.clone(),
                                self_local: None,
                                params,
                                ret,
                                effects,
                                default_body: None,
                                span: op.span,
                            });
                        }
                        self.clear_generics();
                        traits.push(HirTrait {
                            id,
                            module: m.id,
                            is_pub: d.is_pub,
                            is_capability: true,
                            name: d.name.clone(),
                            type_params: tparams,
                            super_traits: Vec::new(),
                            methods,
                            span: d.span,
                        });
                    }
                    Item::Impl(d) => {
                        if m.is_sql_module
                            && let hibana_syntax::TypeExprKind::Named { name, .. } =
                                &d.target_ty.kind
                            && let Some(TypeDefRef::Struct(sid, ..)) =
                                self.exports[&m.id].types.get(name.as_str())
                            && self
                                .struct_visibility
                                .get(sid)
                                .is_some_and(|&(owner, _)| owner != m.id)
                        {
                            continue;
                        }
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
                        let body = self.lower_block(&d.body)?;
                        self.pop_scope();
                        self.clear_generics();

                        functions.push(HirFn {
                            id,
                            module: m.id,
                            is_pub: d.is_pub,
                            is_spec_only: m.is_spec_only,
                            owner,
                            name: d.name.clone(),
                            type_params: tparams,
                            effect_params: eparams,
                            params,
                            ret,
                            effects: if m.is_spec_only {
                                Some(Vec::new())
                            } else {
                                effects
                            },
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
                                is_spec_only: false,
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
                        if m.is_spec_only {
                            return self.err(
                                ".spec.hb 仕様ファイル内では test の代わりに verify を記述してください",
                                td.span,
                            );
                        }
                        self.lower_test_decl(td, m.id, &mut functions, &mut tests)?;
                    }
                    Item::Verify(vd) => {
                        self.lower_verify_decl(vd, m.id, &mut verifies)?;
                    }
                }
            }
        }

        check_alias_cycles(&type_aliases, &self.sources)?;
        let entry = if self.spec_only_mods.contains(&ENTRY_MODULE) {
            None
        } else {
            self.exports[&ENTRY_MODULE]
                .fns
                .get("main")
                .map(|(fid, _)| *fid)
        };

        let mut visible_fns = Vec::new();
        for m in modules {
            let mut by_name: std::collections::HashMap<String, Vec<crate::HirFnId>> =
                std::collections::HashMap::new();
            for (fname, &(fid, _)) in &self.exports[&m.id].fns {
                by_name.entry(fname.clone()).or_default().push(fid);
            }
            if let Some(imp) = self.imports.get(&m.id) {
                for (fname, cands) in &imp.imported_fns {
                    if !by_name.contains_key(fname) {
                        by_name.insert(fname.clone(), cands.iter().map(|&(_, fid)| fid).collect());
                    }
                }
            }
            for (fname, fids) in by_name {
                visible_fns.push((m.id, fname, fids));
            }
        }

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
            verifies,
            visible_fns,
            option_enum: self.option_enum.expect("std::Option present"),
            result_enum: self.result_enum.expect("std::Result present"),
            eq_trait: self.eq_trait,
            ord_trait: self.ord_trait,
            display_trait: self.display_trait,
            build_trait: self.build_trait,
            fs_trait: self.fs_trait,
            env_trait: self.env_trait,
            http_trait: self.http_trait,
        })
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
                GenericKind::Capability => {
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
        if self.trait_is_cap.get(&trait_id).copied().unwrap_or(false) {
            return self.err(
                format!(
                    "{} は capability です。型パラメータのトレイト境界には指定できません（with 節に書いてください）",
                    b.trait_name
                ),
                b.span,
            );
        }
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
            let body = self.lower_block(&m.body)?;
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
