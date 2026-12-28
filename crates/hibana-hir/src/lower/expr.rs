//! 式の降下（リテラル・演算子・`?`・`try`・UFCS `MethodCall`・`with ... in`・`match`・ラムダ）。

use super::{CtorRef, LowerCtx, TypeDefRef, split_path_mod_and_name};
use crate::{
    BUILTIN_CONSOLE_TRAIT, BUILTIN_STDERR_TRAIT, BinaryOp, BuiltinCall, HirExpr, HirExprKind,
    HirLambdaParam, HirMatchArm, HirPropagateMap, HirWithOpArm, HirWithProvision,
};
use hibana_span::{R, Span};
use hibana_syntax::lexer::SyntaxContext;
use hibana_syntax::{Expr, ExprKind, TemplatePart};

impl LowerCtx {
    pub(crate) fn lower_expr(&mut self, expr: &Expr) -> R<HirExpr> {
        let span = expr.span;
        let kind = match &expr.kind {
            ExprKind::Unit => HirExprKind::Unit,
            ExprKind::Int(n) => HirExprKind::Int(*n),
            ExprKind::Float(x) => HirExprKind::Float(*x),
            ExprKind::Bool(b) => HirExprKind::Bool(*b),
            ExprKind::Str(s) => HirExprKind::Str(s.clone()),
            ExprKind::Template(parts) => return self.desugar_template(parts, span),
            ExprKind::Path(path, ctx) => return self.lower_path_value(path, *ctx, span),
            ExprKind::PathCall {
                path,
                ctx,
                type_args,
                args,
            } => return self.lower_path_call(path, *ctx, type_args, args, span),
            ExprKind::Unary { op, expr: inner } => HirExprKind::Unary {
                op: *op,
                expr: Box::new(self.lower_expr(inner)?),
            },
            ExprKind::Binary { op, lhs, rhs } => HirExprKind::Binary {
                op: *op,
                lhs: Box::new(self.lower_expr(lhs)?),
                rhs: Box::new(self.lower_expr(rhs)?),
            },
            ExprKind::Propagate {
                expr: inner,
                err_map,
            } => {
                let hinner = self.lower_expr(inner)?;
                let hmap = match err_map {
                    None => None,
                    Some(m) => {
                        self.push_scope();
                        let hbinder = m.binder.as_ref().map(|(name, ctx)| {
                            let id = self.bind_local(name.clone(), *ctx, false);
                            (id, name.clone())
                        });
                        let hbody = self.lower_block(&m.body)?;
                        self.pop_scope();
                        Some(HirPropagateMap {
                            binder: hbinder,
                            body: hbody,
                            span: m.span,
                        })
                    }
                };
                HirExprKind::Propagate {
                    expr: Box::new(hinner),
                    err_map: hmap,
                }
            }
            ExprKind::TryBlock(b) => HirExprKind::TryBlock(self.lower_block(b)?),
            ExprKind::Array(elems) => HirExprKind::Array(self.lower_expr_list(elems)?),
            ExprKind::Index { base, index } => HirExprKind::Index {
                base: Box::new(self.lower_expr(base)?),
                index: Box::new(self.lower_expr(index)?),
            },
            ExprKind::Field { base, field } => {
                if let ExprKind::Path(p, ctx) = &base.kind
                    && p.len() == 1
                    && self.lookup_local(&p[0], *ctx).is_none()
                    && self.imports[&self.eff_mod(*ctx)]
                        .qualified_mods
                        .contains_key(&p[0])
                {
                    return self.err(
                        format!(
                            "モジュールの参照には '.' ではなく '{}::{field}' を使ってください",
                            p[0]
                        ),
                        span,
                    );
                }
                HirExprKind::Field {
                    base: Box::new(self.lower_expr(base)?),
                    field: field.clone(),
                }
            }
            ExprKind::MethodCall {
                receiver,
                method,
                type_args,
                args,
            } => {
                let mut call_mod = self.cur_mod;
                if let ExprKind::Path(p, ctx) = &receiver.kind
                    && p.len() == 1
                {
                    let rname = &p[0];
                    let from_mod = self.eff_mod(*ctx);
                    call_mod = from_mod;
                    if self.lookup_local(rname, *ctx).is_none()
                        && self.imports[&from_mod].qualified_mods.contains_key(rname)
                    {
                        return self.err(
                            format!(
                                "モジュールの呼び出しには '.' ではなく '{rname}::{method}(...)' を使ってください"
                            ),
                            span,
                        );
                    }
                }
                if (self.in_verify_block || self.spec_only_mods.contains(&self.cur_mod))
                    && let ExprKind::Path(p, ctx) = &receiver.kind
                    && p.len() == 1
                    && p[0] == "Ref"
                    && self.lookup_local("Ref", *ctx).is_none()
                {
                    return self.err(
                        "verify ブロックおよび .spec.hb 仕様ファイル内では Ref による状態変更は使用できません",
                        span,
                    );
                }
                let hrecv = self.lower_expr(receiver)?;
                let mut htype_args = Vec::with_capacity(type_args.len());
                for ta in type_args {
                    htype_args.push(self.lower_type(ta)?);
                }
                let hargs = self.lower_expr_list(args)?;
                if htype_args.is_empty() && method == "println" && hargs.is_empty() {
                    return Ok(HirExpr {
                        kind: HirExprKind::CallEffect {
                            trait_id: BUILTIN_CONSOLE_TRAIT,
                            type_args: Vec::new(),
                            alias: None,
                            method: "println".into(),
                            args: vec![hrecv],
                        },
                        span,
                    });
                }
                if htype_args.is_empty() && method == "eprintln" && hargs.is_empty() {
                    return Ok(HirExpr {
                        kind: HirExprKind::CallEffect {
                            trait_id: BUILTIN_STDERR_TRAIT,
                            type_args: Vec::new(),
                            alias: None,
                            method: "eprintln".into(),
                            args: vec![hrecv],
                        },
                        span,
                    });
                }
                if htype_args.is_empty() && method == "put" && hargs.is_empty() {
                    let to_str = HirExpr {
                        kind: HirExprKind::CallBuiltin {
                            builtin: BuiltinCall::ToString,
                            args: vec![hrecv],
                        },
                        span,
                    };
                    return Ok(HirExpr {
                        kind: HirExprKind::CallEffect {
                            trait_id: BUILTIN_CONSOLE_TRAIT,
                            type_args: Vec::new(),
                            alias: None,
                            method: "println".into(),
                            args: vec![to_str],
                        },
                        span,
                    });
                }
                if htype_args.is_empty() && method == "eput" && hargs.is_empty() {
                    let to_str = HirExpr {
                        kind: HirExprKind::CallBuiltin {
                            builtin: BuiltinCall::ToString,
                            args: vec![hrecv],
                        },
                        span,
                    };
                    return Ok(HirExpr {
                        kind: HirExprKind::CallEffect {
                            trait_id: BUILTIN_STDERR_TRAIT,
                            type_args: Vec::new(),
                            alias: None,
                            method: "eprintln".into(),
                            args: vec![to_str],
                        },
                        span,
                    });
                }
                HirExprKind::MethodCall {
                    from_mod: call_mod,
                    receiver: Box::new(hrecv),
                    method: method.clone(),
                    type_args: htype_args,
                    args: hargs,
                }
            }
            ExprKind::StructLit { path, ctx, fields } => {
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
                                    format!("構築子 {label} は {label}(...) で構築してください"),
                                    span,
                                );
                            }
                            let (ename, vars) = self.enum_variants_meta[&enum_id].clone();
                            let (vname, _, decl_fnames) = &vars[variant_index];
                            let mut ordered: Vec<Option<HirExpr>> = vec![None; decl_fnames.len()];
                            for (fname, fexpr) in fields {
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
                                        format!(
                                            "構築子 {ename}::{vname} のフィールド {fname} が重複しています"
                                        ),
                                        span,
                                    );
                                }
                                ordered[idx] = Some(self.lower_expr(fexpr)?);
                            }
                            let mut final_fields = Vec::with_capacity(decl_fnames.len());
                            for (idx, opt) in ordered.into_iter().enumerate() {
                                let Some(fe) = opt else {
                                    return self.err(
                                        format!(
                                            "構築子 {ename}::{vname} のフィールド {} が不足しています",
                                            decl_fnames[idx]
                                        ),
                                        span,
                                    );
                                };
                                final_fields.push(fe);
                            }
                            return Ok(HirExpr {
                                kind: HirExprKind::EnumLit {
                                    enum_id,
                                    variant_index,
                                    type_args: Vec::new(),
                                    fields: final_fields,
                                },
                                span,
                            });
                        }
                        CtorRef::TupleStruct { .. } => {
                            let label = path.join("::");
                            return self.err(
                                format!("タプル構造体 {label} は {label}(...) で構築してください"),
                                span,
                            );
                        }
                    }
                }
                let (module, sname) = split_path_mod_and_name(path, span, &self.sources)?;
                let TypeDefRef::Struct(struct_id, _, _, is_tuple) =
                    self.lookup_type_def_ctx(*ctx, module, sname, span)?
                else {
                    return self.err(format!("未定義の構造体: {}", path.join("::")), span);
                };
                if is_tuple {
                    return self.err(
                        format!("タプル構造体 {sname} は {sname}(...) で構築してください"),
                        span,
                    );
                }
                let mut hfields = Vec::with_capacity(fields.len());
                for (fname, fexpr) in fields {
                    hfields.push((fname.clone(), self.lower_expr(fexpr)?));
                }
                HirExprKind::StructLit {
                    struct_id,
                    type_args: Vec::new(),
                    fields: hfields,
                }
            }
            ExprKind::Call { callee, args } => {
                let hargs = self.lower_expr_list(args)?;
                HirExprKind::CallIndirect {
                    callee: Box::new(self.lower_expr(callee)?),
                    args: hargs,
                }
            }
            ExprKind::Lambda { params, ret, body } => {
                self.push_scope();
                let mut hparams = Vec::with_capacity(params.len());
                for (pname, pctx, pty) in params {
                    let hty = match pty {
                        Some(t) => Some(self.lower_type(t)?),
                        None => None,
                    };
                    let pid = self.bind_local(pname.clone(), *pctx, false);
                    hparams.push(HirLambdaParam {
                        id: pid,
                        name: pname.clone(),
                        ty: hty,
                        span,
                    });
                }
                let hret = match ret {
                    Some(r) => Some(self.lower_type(r)?),
                    None => None,
                };
                let hbody = self.lower_block(body)?;
                self.pop_scope();
                HirExprKind::Lambda {
                    params: hparams,
                    ret: hret,
                    body: hbody,
                }
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let hcond = self.lower_expr(cond)?;
                let hthen = self.lower_block(then_branch)?;
                let helse = match else_branch {
                    Some(e) => Some(Box::new(self.lower_expr(e)?)),
                    None => None,
                };
                HirExprKind::If {
                    cond: Box::new(hcond),
                    then_branch: hthen,
                    else_branch: helse,
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let hscrut = self.lower_expr(scrutinee)?;
                let mut harms = Vec::with_capacity(arms.len());
                for arm in arms {
                    self.push_scope();
                    let hpat = self.lower_pat(&arm.pat, true)?;
                    let hbody = self.lower_expr(&arm.body)?;
                    self.pop_scope();
                    harms.push(HirMatchArm {
                        pat: hpat,
                        body: hbody,
                        span: arm.span,
                    });
                }
                HirExprKind::Match {
                    scrutinee: Box::new(hscrut),
                    arms: harms,
                }
            }
            ExprKind::Block(b) => HirExprKind::Block(self.lower_block(b)?),
            ExprKind::With { provisions, body } => {
                let mut hprovs = Vec::with_capacity(provisions.len());
                for p in provisions {
                    let (trait_id, arity) =
                        self.lookup_trait_def_ctx(p.ctx, p.module.as_deref(), &p.cap_name, p.span)?;
                    if !self.trait_is_cap.get(&trait_id).copied().unwrap_or(false) {
                        return self.err(
                            format!(
                                "{} は trait のため with ハンドラでは提供できません（capability のみ提供可能です）",
                                p.cap_name
                            ),
                            p.span,
                        );
                    }
                    if !p.type_args.is_empty() && p.type_args.len() != arity {
                        return self.err(
                            format!(
                                "ケイパビリティ {} の型引数数が一致しません（期待: {arity}, 実際: {}）",
                                p.cap_name,
                                p.type_args.len()
                            ),
                            p.span,
                        );
                    }
                    let mut htype_args = Vec::with_capacity(p.type_args.len());
                    for ta in &p.type_args {
                        htype_args.push(self.lower_type(ta)?);
                    }
                    let mut harms = Vec::with_capacity(p.arms.len());
                    for arm in &p.arms {
                        self.push_scope();
                        let mut hparams = Vec::with_capacity(arm.params.len());
                        for (pname, pctx, pty) in &arm.params {
                            let hty = match pty {
                                Some(t) => Some(self.lower_type(t)?),
                                None => None,
                            };
                            let pid = self.bind_local(pname.clone(), *pctx, false);
                            hparams.push(HirLambdaParam {
                                id: pid,
                                name: pname.clone(),
                                ty: hty,
                                span: arm.span,
                            });
                        }
                        let arm_body = self.lower_block(&arm.body)?;
                        self.pop_scope();
                        harms.push(HirWithOpArm {
                            op_name: arm.op_name.clone(),
                            params: hparams,
                            body: arm_body,
                            span: arm.span,
                        });
                    }
                    hprovs.push(HirWithProvision {
                        trait_id,
                        type_args: htype_args,
                        arms: harms,
                        span: p.span,
                    });
                }
                let hbody = self.lower_block(body)?;
                HirExprKind::With {
                    provisions: hprovs,
                    body: hbody,
                }
            }
            ExprKind::Exit(inner) => HirExprKind::Exit(Box::new(self.lower_expr(inner)?)),
            ExprKind::Quote { .. } => {
                return self.err("quote はマクロ本体の中でだけ使える", span);
            }
        };
        Ok(HirExpr { kind, span })
    }

    pub(crate) fn lower_path_value(
        &mut self,
        path: &[String],
        ctx: SyntaxContext,
        span: Span,
    ) -> R<HirExpr> {
        let from_mod = self.eff_mod(ctx);
        if let [name] = path
            && let Some((id, _)) = self.lookup_local(name, ctx)
        {
            return Ok(HirExpr {
                kind: HirExprKind::Local(id),
                span,
            });
        }
        if let Some(cref) = self.lookup_ctor_path_ctx(ctx, path, span)? {
            match cref {
                CtorRef::Variant {
                    enum_id,
                    variant_index,
                    is_record: false,
                    field_count: 0,
                    ..
                } => {
                    return Ok(HirExpr {
                        kind: HirExprKind::EnumLit {
                            enum_id,
                            variant_index,
                            type_args: Vec::new(),
                            fields: Vec::new(),
                        },
                        span,
                    });
                }
                CtorRef::Variant {
                    is_record: true, ..
                } => {
                    let label = path.join("::");
                    return self.err(
                        format!("レコード構築子 {label} は {label} {{ ... }} で構築してください"),
                        span,
                    );
                }
                CtorRef::TupleStruct {
                    struct_id,
                    arity: 0,
                    ..
                } => {
                    return Ok(HirExpr {
                        kind: HirExprKind::StructLit {
                            struct_id,
                            type_args: Vec::new(),
                            fields: Vec::new(),
                        },
                        span,
                    });
                }
                _ => {
                    return self.err(
                        format!("構築子 {} には引数が必要です", path.join("::")),
                        span,
                    );
                }
            }
        }
        match path {
            [name] => {
                if let Some(&(fid, _)) = self.exports[&from_mod].fns.get(name) {
                    return Ok(HirExpr {
                        kind: HirExprKind::FnRef(fid),
                        span,
                    });
                }
                if let Some(cands) = self.imports[&from_mod].imported_fns.get(name) {
                    if cands.len() > 1 {
                        return self.err(
                            format!("インポートされた関数 {name} が複数のモジュールにあり曖昧です"),
                            span,
                        );
                    }
                    return Ok(HirExpr {
                        kind: HirExprKind::FnRef(cands[0].1),
                        span,
                    });
                }
                for (&mid, exp) in &self.exports {
                    if mid != from_mod
                        && !self.builtin_lib_mods.contains(&mid)
                        && let Some(&(_, is_pub)) = exp.fns.get(name)
                        && !is_pub
                    {
                        return self.err(format!("関数 {name} は非公開です"), span);
                    }
                }
                self.err(format!("未定義の変数: {name}"), span)
            }
            [mname, fname] => {
                let target_id = self.resolve_qualified_mod_from(from_mod, mname, span)?;
                if let Some(&(fid, is_pub)) = self.exports[&target_id].fns.get(fname) {
                    if target_id != from_mod && !is_pub {
                        return self.err(format!("関数 {mname}::{fname} は非公開です"), span);
                    }
                    return Ok(HirExpr {
                        kind: HirExprKind::FnRef(fid),
                        span,
                    });
                }
                self.err(format!("未定義の値: {mname}::{fname}"), span)
            }
            _ => self.err(format!("未定義のパス: {}", path.join("::")), span),
        }
    }

    pub(crate) fn lower_expr_list(&mut self, exprs: &[Expr]) -> R<Vec<HirExpr>> {
        let mut out = Vec::with_capacity(exprs.len());
        for e in exprs {
            out.push(self.lower_expr(e)?);
        }
        Ok(out)
    }

    fn desugar_template(&mut self, parts: &[TemplatePart], span: Span) -> R<HirExpr> {
        if parts.is_empty() {
            return Ok(HirExpr {
                kind: HirExprKind::Str(String::new()),
                span,
            });
        }
        let mut acc: Option<HirExpr> = None;
        for part in parts {
            let piece = match part {
                TemplatePart::Lit(s) => HirExpr {
                    kind: HirExprKind::Str(s.clone()),
                    span,
                },
                TemplatePart::Expr(e) => {
                    let he = self.lower_expr(e)?;
                    HirExpr {
                        kind: HirExprKind::CallBuiltin {
                            builtin: BuiltinCall::ToString,
                            args: vec![he],
                        },
                        span: e.span,
                    }
                }
            };
            acc = Some(match acc {
                None => piece,
                Some(lhs) => HirExpr {
                    kind: HirExprKind::Binary {
                        op: BinaryOp::Add,
                        lhs: Box::new(lhs),
                        rhs: Box::new(piece),
                    },
                    span,
                },
            });
        }
        Ok(acc.unwrap())
    }
}
