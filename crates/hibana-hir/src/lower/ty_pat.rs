//! 型式（`TypeExpr` -> `HirType`）・`with` 要求・パターン（`Pat` -> `HirPat`）の降下。

use super::{CtorRef, LowerCtx, TypeDefRef, split_path_mod_and_name};
use crate::{HirEffectItem, HirPat, HirPatKind, HirType, HirTypeKind, HirWithReq};
use hibana_span::R;
use hibana_syntax::{Pat, PatKind, TypeExpr, TypeExprKind, WithReq};

impl LowerCtx {
    pub(crate) fn lower_with_reqs(&mut self, reqs: &[WithReq]) -> R<Vec<HirWithReq>> {
        let mut out = Vec::with_capacity(reqs.len());
        for r in reqs {
            if r.module.is_none()
                && r.type_args.is_empty()
                && let Some(&ep_id) = self.effect_params_scope.get(&r.trait_name)
            {
                out.push(HirWithReq {
                    item: HirEffectItem::Param(ep_id),
                    alias: None,
                    span: r.span,
                });
                continue;
            }
            let (trait_id, arity) =
                self.lookup_trait_def_ctx(r.ctx, r.module.as_deref(), &r.trait_name, r.span)?;
            if !self.trait_is_cap.get(&trait_id).copied().unwrap_or(false) {
                return self.err(
                    format!(
                        "{} は trait です。with 節には capability のみ指定できます（型制約には '<T: {}>' を使ってください）",
                        r.trait_name, r.trait_name
                    ),
                    r.span,
                );
            }
            if r.type_args.len() != arity {
                return self.err(
                    format!("ケイパビリティ {} の型引数数が一致しません", r.trait_name),
                    r.span,
                );
            }
            let mut type_args = Vec::with_capacity(r.type_args.len());
            for ta in &r.type_args {
                type_args.push(self.lower_type(ta)?);
            }
            out.push(HirWithReq {
                item: HirEffectItem::Trait {
                    trait_id,
                    type_args,
                },
                alias: None,
                span: r.span,
            });
        }
        Ok(out)
    }

    pub(crate) fn lower_type(&mut self, ty: &TypeExpr) -> R<HirType> {
        let span = ty.span;
        let kind = match &ty.kind {
            TypeExprKind::Named {
                module,
                name,
                args,
                ctx,
            } => {
                let mut hargs = Vec::with_capacity(args.len());
                for a in args {
                    hargs.push(self.lower_type(a)?);
                }
                if module.is_none() {
                    if let Some(&tp_id) = self.type_params_scope.get(name) {
                        if !hargs.is_empty() {
                            return self.err("型パラメータは型引数を取れません", span);
                        }
                        return Ok(HirType {
                            kind: HirTypeKind::Param(tp_id),
                            span,
                        });
                    }
                    match name.as_str() {
                        "unit" if hargs.is_empty() => {
                            return Ok(HirType {
                                kind: HirTypeKind::Unit,
                                span,
                            });
                        }
                        "int" if hargs.is_empty() => {
                            return Ok(HirType {
                                kind: HirTypeKind::Int,
                                span,
                            });
                        }
                        "float" if hargs.is_empty() => {
                            return Ok(HirType {
                                kind: HirTypeKind::Float,
                                span,
                            });
                        }
                        "bool" if hargs.is_empty() => {
                            return Ok(HirType {
                                kind: HirTypeKind::Bool,
                                span,
                            });
                        }
                        "String" if hargs.is_empty() => {
                            return Ok(HirType {
                                kind: HirTypeKind::Str,
                                span,
                            });
                        }
                        "never" if hargs.is_empty() => {
                            return Ok(HirType {
                                kind: HirTypeKind::Never,
                                span,
                            });
                        }
                        "Self" if self.in_self_ty_context && hargs.is_empty() => {
                            return Ok(HirType {
                                kind: HirTypeKind::SelfTy,
                                span,
                            });
                        }
                        "Vec" => {
                            if hargs.len() != 1 {
                                return self.err("Vec<T> の型引数は 1 個です", span);
                            }
                            return Ok(HirType {
                                kind: HirTypeKind::Vec(Box::new(hargs.pop().unwrap())),
                                span,
                            });
                        }
                        "Ref" => {
                            if self.in_verify_block || self.spec_only_mods.contains(&self.cur_mod) {
                                return self.err(
                                    "verify ブロックおよび .spec.hb 仕様ファイル内では Ref 型は使用できません",
                                    span,
                                );
                            }
                            if hargs.len() != 1 {
                                return self.err("Ref<T> の型引数は 1 個です", span);
                            }
                            return Ok(HirType {
                                kind: HirTypeKind::Ref(Box::new(hargs.pop().unwrap())),
                                span,
                            });
                        }
                        "number" => {
                            return self.err(
                                "number 型は廃止されました。int または float を使ってください",
                                span,
                            );
                        }
                        _ => {}
                    }
                }
                match self.lookup_type_def_ctx(*ctx, module.as_deref(), name, span)? {
                    TypeDefRef::Alias(aid, _, arity) => {
                        if hargs.len() != arity {
                            return self.err(
                                format!("型 {name} の型引数数が一致しません（期待: {arity}）"),
                                span,
                            );
                        }
                        HirTypeKind::Alias(aid, hargs)
                    }
                    TypeDefRef::Struct(sid, _, arity, _) => {
                        if hargs.len() != arity {
                            return self.err(
                                format!("構造体 {name} の型引数数が一致しません（期待: {arity}）"),
                                span,
                            );
                        }
                        HirTypeKind::Struct(sid, hargs)
                    }
                    TypeDefRef::Enum(eid, _, arity) => {
                        if hargs.len() != arity {
                            return self.err(
                                format!("列挙型 {name} の型引数数が一致しません（期待: {arity}）"),
                                span,
                            );
                        }
                        HirTypeKind::Enum(eid, hargs)
                    }
                }
            }
            TypeExprKind::Fn {
                params,
                ret,
                effects,
            } => {
                let mut hparams = Vec::with_capacity(params.len());
                for p in params {
                    hparams.push(self.lower_type(p)?);
                }
                let hret = self.lower_type(ret)?;
                let heffs = self.lower_with_reqs(effects)?;
                HirTypeKind::Fn {
                    params: hparams,
                    ret: Box::new(hret),
                    effects: heffs,
                }
            }
            TypeExprKind::Refine {
                base,
                binder,
                binder_ctx,
                pred,
            } => {
                let hbase = self.lower_type(base)?;
                self.push_scope();
                let binder_id = self.bind_local(binder.clone(), *binder_ctx, false);
                let hpred = self.lower_expr(pred)?;
                self.pop_scope();
                HirTypeKind::Refine {
                    base: Box::new(hbase),
                    binder: binder_id,
                    binder_name: binder.clone(),
                    pred: Box::new(hpred),
                }
            }
        };
        Ok(HirType { kind, span })
    }

    pub(crate) fn lower_pat(&mut self, pat: &Pat, allow_bind: bool) -> R<HirPat> {
        let span = pat.span;
        let kind = match &pat.kind {
            PatKind::Wildcard => HirPatKind::Wildcard,
            PatKind::Int(n) => HirPatKind::Int(*n),
            PatKind::Bool(b) => HirPatKind::Bool(*b),
            PatKind::Str(s) => HirPatKind::Str(s.clone()),
            PatKind::Ident(name, ctx) => {
                if let Some(cref) = self.lookup_ctor_unqualified_ctx(*ctx, name, span)? {
                    match cref {
                        CtorRef::Variant {
                            enum_id,
                            variant_index,
                            is_record: false,
                            field_count: 0,
                            ..
                        } => HirPatKind::Variant {
                            enum_id,
                            variant_index,
                            fields: Vec::new(),
                        },
                        CtorRef::Variant {
                            is_record: true, ..
                        } => {
                            if !allow_bind {
                                return self.err(
                                    format!(
                                        "レコード構築子パターン {name} は {name} {{ ... }} で分解してください"
                                    ),
                                    span,
                                );
                            }
                            let id = self.bind_local(name.clone(), *ctx, false);
                            HirPatKind::Bind(id, name.clone())
                        }
                        CtorRef::TupleStruct {
                            struct_id,
                            arity: 0,
                            ..
                        } => HirPatKind::Struct {
                            struct_id,
                            fields: Vec::new(),
                        },
                        _ => {
                            if !allow_bind {
                                return self.err(format!("構築子 {name} には引数が必要です"), span);
                            }
                            let id = self.bind_local(name.clone(), *ctx, false);
                            HirPatKind::Bind(id, name.clone())
                        }
                    }
                } else {
                    let id = self.bind_local(name.clone(), *ctx, false);
                    HirPatKind::Bind(id, name.clone())
                }
            }
            PatKind::Path(path, ctx) => {
                let Some(cref) = self.lookup_ctor_path_ctx(*ctx, path, span)? else {
                    return self.err(format!("未定義の構築子パターン: {}", path.join("::")), span);
                };
                match cref {
                    CtorRef::Variant {
                        enum_id,
                        variant_index,
                        is_record: false,
                        field_count: 0,
                        ..
                    } => HirPatKind::Variant {
                        enum_id,
                        variant_index,
                        fields: Vec::new(),
                    },
                    CtorRef::Variant {
                        is_record: true, ..
                    } => {
                        let label = path.join("::");
                        return self.err(
                            format!(
                                "レコード構築子パターン {label} は {label} {{ ... }} で分解してください"
                            ),
                            span,
                        );
                    }
                    CtorRef::TupleStruct {
                        struct_id,
                        arity: 0,
                        ..
                    } => HirPatKind::Struct {
                        struct_id,
                        fields: Vec::new(),
                    },
                    _ => {
                        return self.err(
                            format!("構築子 {} には引数が必要です", path.join("::")),
                            span,
                        );
                    }
                }
            }
            PatKind::TupleCtor { path, ctx, args } => {
                let Some(cref) = self.lookup_ctor_path_ctx(*ctx, path, span)? else {
                    return self.err(format!("未定義の構築子: {}", path.join("::")), span);
                };
                let mut hargs = Vec::with_capacity(args.len());
                for a in args {
                    hargs.push(self.lower_pat(a, true)?);
                }
                match cref {
                    CtorRef::TupleStruct {
                        struct_id, arity, ..
                    } => {
                        if hargs.len() != arity {
                            return self.err("タプル構造体パターンの引数数が一致しません", span);
                        }
                        HirPatKind::Struct {
                            struct_id,
                            fields: hargs,
                        }
                    }
                    CtorRef::Variant {
                        enum_id,
                        variant_index,
                        is_record,
                        field_count,
                        ..
                    } => {
                        if is_record {
                            return self
                                .err("レコード構築子パターンは { ... } で分解してください", span);
                        }
                        if hargs.len() != field_count {
                            return self.err("構築子パターンの引数数が一致しません", span);
                        }
                        HirPatKind::Variant {
                            enum_id,
                            variant_index,
                            fields: hargs,
                        }
                    }
                }
            }
            PatKind::Struct { path, ctx, fields } => {
                if let Some(cref) = self.lookup_ctor_path_ctx(*ctx, path, span)? {
                    match cref {
                        CtorRef::Variant {
                            enum_id,
                            variant_index,
                            is_record,
                            ..
                        } => {
                            let label = path.join("::");
                            if !is_record {
                                return self.err(
                                    format!(
                                        "構築子パターン {label} は {label}(...) で分解してください"
                                    ),
                                    span,
                                );
                            }
                            let (ename, vars) = self.enum_variants_meta[&enum_id].clone();
                            let (vname, _, decl_fnames) = &vars[variant_index];
                            let mut ordered: Vec<Option<HirPat>> = vec![None; decl_fnames.len()];
                            for (fname, fpat) in fields {
                                let Some(idx) = decl_fnames.iter().position(|n| n == fname) else {
                                    return self.err(
                                        format!(
                                            "構築子 {ename}::{vname} にフィールド {fname} はありません"
                                        ),
                                        span,
                                    );
                                };
                                if ordered[idx].is_some() {
                                    return self.err(
                                        format!("パターン内のフィールド {fname} が重複しています"),
                                        span,
                                    );
                                }
                                ordered[idx] = Some(self.lower_pat(fpat, true)?);
                            }
                            let final_fields = ordered
                                .into_iter()
                                .map(|opt| {
                                    opt.unwrap_or(HirPat {
                                        kind: HirPatKind::Wildcard,
                                        span,
                                    })
                                })
                                .collect();
                            return Ok(HirPat {
                                kind: HirPatKind::Variant {
                                    enum_id,
                                    variant_index,
                                    fields: final_fields,
                                },
                                span,
                            });
                        }
                        CtorRef::TupleStruct { .. } => {
                            let label = path.join("::");
                            return self.err(
                                format!("タプル構造体 {label} は {label}(...) で分解してください"),
                                span,
                            );
                        }
                    }
                }
                let (module, sname) = split_path_mod_and_name(path, span, &self.sources)?;
                let TypeDefRef::Struct(struct_id, _, _, is_tuple) =
                    self.lookup_type_def_ctx(*ctx, module, sname, span)?
                else {
                    return self.err(format!("{sname} は構造体ではありません"), span);
                };
                if is_tuple {
                    return self.err(
                        format!("タプル構造体 {sname} は {sname}(...) で分解してください"),
                        span,
                    );
                }
                let (_, _, decl_fnames) = self.struct_fields_meta[&struct_id].clone();
                let mut ordered: Vec<Option<HirPat>> = vec![None; decl_fnames.len()];
                for (fname, fpat) in fields {
                    let Some(idx) = decl_fnames.iter().position(|n| n == fname) else {
                        return self.err(
                            format!("構造体 {sname} にフィールド {fname} はありません"),
                            span,
                        );
                    };
                    if ordered[idx].is_some() {
                        return self.err(
                            format!("パターン内のフィールド {fname} が重複しています"),
                            span,
                        );
                    }
                    ordered[idx] = Some(self.lower_pat(fpat, true)?);
                }
                let final_fields = ordered
                    .into_iter()
                    .map(|opt| {
                        opt.unwrap_or(HirPat {
                            kind: HirPatKind::Wildcard,
                            span,
                        })
                    })
                    .collect();
                HirPatKind::Struct {
                    struct_id,
                    fields: final_fields,
                }
            }
        };
        Ok(HirPat { kind, span })
    }
}
