//! 式の降下・衛生スコープ＆生成元モジュール（`origin_mod`）権限解決・組み込み関数解決。

use super::{CtorRef, LowerCtx, TypeDefRef, split_path_mod_and_name};
use crate::{
    BUILTIN_CONSOLE_TRAIT, BinaryOp, BuiltinCall, HirExpr, HirExprKind, HirLambdaParam,
    HirMatchArm, HirType, HirWithProvision,
};
use hibana_span::{R, Span};
use hibana_syntax::lexer::SyntaxContext;
use hibana_syntax::{Expr, ExprKind, TemplatePart, TypeExpr};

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
            ExprKind::Try(inner) => HirExprKind::Try(Box::new(self.lower_expr(inner)?)),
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
                args,
            } => {
                let hargs = self.lower_expr_list(args)?;
                if let ExprKind::Path(p, ctx) = &receiver.kind
                    && p.len() == 1
                {
                    let rname = &p[0];
                    let from_mod = self.eff_mod(*ctx);
                    if self.lookup_local(rname, *ctx).is_none() {
                        if let Some(trait_id) = self.lookup_named_req(rname, *ctx) {
                            let has_method = self
                                .trait_methods
                                .get(&trait_id)
                                .is_some_and(|ms| ms.iter().any(|m| m == method));
                            if !has_method {
                                return self.err(
                                    format!("要求 {rname} にメソッド {method} はありません"),
                                    span,
                                );
                            }
                            return Ok(HirExpr {
                                kind: HirExprKind::CallEffect {
                                    trait_id,
                                    alias: Some(rname.clone()),
                                    method: method.clone(),
                                    args: hargs,
                                },
                                span,
                            });
                        }
                        if self.imports[&from_mod].qualified_mods.contains_key(rname) {
                            return self.err(
                                format!(
                                    "モジュールの呼び出しには '.' ではなく '{rname}::{method}(...)' を使ってください"
                                ),
                                span,
                            );
                        }
                    }
                }
                HirExprKind::MethodCall {
                    receiver: Box::new(self.lower_expr(receiver)?),
                    method: method.clone(),
                    args: hargs,
                }
            }
            ExprKind::StructLit { path, ctx, fields } => {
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
                let mut provided_traits = Vec::with_capacity(provisions.len());
                for p in provisions {
                    let (trait_id, _) = self.lookup_trait_def_ctx(
                        p.ctx,
                        p.module.as_deref(),
                        &p.trait_name,
                        p.span,
                    )?;
                    let hhandler = self.lower_expr(&p.handler)?;
                    provided_traits.push(trait_id);
                    hprovs.push(HirWithProvision {
                        trait_id,
                        handler: hhandler,
                        span: p.span,
                    });
                }
                self.unnamed_reqs.push(provided_traits);
                let hbody = self.lower_block(body)?;
                self.unnamed_reqs.pop();
                HirExprKind::With {
                    provisions: hprovs,
                    body: hbody,
                }
            }
            ExprKind::Exit(inner) => HirExprKind::Exit(Box::new(self.lower_expr(inner)?)),
            ExprKind::Quote(_) => {
                return self.err("quote はマクロ本体の中でだけ使える", span);
            }
        };
        Ok(HirExpr { kind, span })
    }

    fn lower_path_value(&mut self, path: &[String], ctx: SyntaxContext, span: Span) -> R<HirExpr> {
        let from_mod = self.eff_mod(ctx);
        if let [name] = path {
            if let Some((id, _)) = self.lookup_local(name, ctx) {
                return Ok(HirExpr {
                    kind: HirExprKind::Local(id),
                    span,
                });
            }
            if self.lookup_named_req(name, ctx).is_some() {
                return self.err(format!("要求の名前 {name} は値として使えません"), span);
            }
        }
        if let Some(cref) = self.lookup_ctor_path_ctx(ctx, path, span)? {
            match cref {
                CtorRef::Variant {
                    enum_id,
                    variant_index,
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

    fn lower_path_call(
        &mut self,
        path: &[String],
        ctx: SyntaxContext,
        type_args: &[TypeExpr],
        args: &[Expr],
        span: Span,
    ) -> R<HirExpr> {
        let from_mod = self.eff_mod(ctx);
        let mut htype_args = Vec::with_capacity(type_args.len());
        for ta in type_args {
            htype_args.push(self.lower_type(ta)?);
        }
        let hargs = self.lower_expr_list(args)?;

        if let [name] = path {
            if name == "refine" {
                if htype_args.len() != 1 || hargs.len() != 1 {
                    return self.err("refine は refine<型>(値) の形で呼び出してください", span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallBuiltin {
                        builtin: BuiltinCall::Refine(Box::new(htype_args.pop().unwrap())),
                        args: hargs,
                    },
                    span,
                });
            }
            if htype_args.is_empty()
                && let Some((local_id, _)) = self.lookup_local(name, ctx)
            {
                return Ok(HirExpr {
                    kind: HirExprKind::CallIndirect {
                        callee: Box::new(HirExpr {
                            kind: HirExprKind::Local(local_id),
                            span,
                        }),
                        args: hargs,
                    },
                    span,
                });
            }
            if let Some(cref) = self.lookup_ctor_unqualified_ctx(ctx, name, span)? {
                return self.build_ctor_expr(cref, htype_args, hargs, span);
            }
            if let Some(&(fid, _)) = self.exports[&from_mod].fns.get(name) {
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: fid,
                        type_args: htype_args,
                        args: hargs,
                    },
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
                    kind: HirExprKind::CallFn {
                        callee: cands[0].1,
                        type_args: htype_args,
                        args: hargs,
                    },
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
            return self.lower_builtin_or_effect_call(name, ctx, hargs, span);
        }

        if let Some(cref) = self.lookup_ctor_path_ctx(ctx, path, span)? {
            return self.build_ctor_expr(cref, htype_args, hargs, span);
        }

        if let [a, b] = path {
            if let Some(&(fid, _)) = self.exports[&from_mod]
                .assoc_fns
                .get(&(a.clone(), b.clone()))
            {
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: fid,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
            if let Some(cands) = self.imports[&from_mod]
                .imported_assoc_fns
                .get(&(a.clone(), b.clone()))
            {
                if cands.len() > 1 {
                    return self.err(
                        format!("関連関数 {a}::{b} が複数のモジュールにあり曖昧です"),
                        span,
                    );
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: cands[0].1,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
            if a == "Console"
                || self.exports[&from_mod].traits.contains_key(a)
                || self.imports[&from_mod].imported_traits.contains_key(a)
            {
                let (trait_id, _) = self.lookup_trait_def_ctx(ctx, None, a, span)?;
                let has_m = self
                    .trait_methods
                    .get(&trait_id)
                    .is_some_and(|ms| ms.iter().any(|m| m == b));
                if !has_m {
                    return self.err(format!("トレイト {a} にメソッド {b} はありません"), span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallEffect {
                        trait_id,
                        alias: None,
                        method: b.clone(),
                        args: hargs,
                    },
                    span,
                });
            }
            let target_id = self.resolve_qualified_mod_from(from_mod, a, span)?;
            if let Some(&(fid, is_pub)) = self.exports[&target_id].fns.get(b) {
                if target_id != from_mod && !is_pub {
                    return self.err(format!("関数 {a}::{b} は非公開です"), span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: fid,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
            return self.err(format!("未定義の関数: {a}::{b}"), span);
        }

        if let [mname, tname, fname] = path {
            let target_id = self.resolve_qualified_mod_from(from_mod, mname, span)?;
            if let Some(&(fid, is_pub)) = self.exports[&target_id]
                .assoc_fns
                .get(&(tname.clone(), fname.clone()))
            {
                if target_id != from_mod && !is_pub {
                    return self.err(format!("関数 {mname}::{tname}::{fname} は非公開です"), span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: fid,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
        }

        self.err(format!("未定義の呼び出し: {}", path.join("::")), span)
    }

    fn build_ctor_expr(
        &self,
        cref: CtorRef,
        type_args: Vec<HirType>,
        args: Vec<HirExpr>,
        span: Span,
    ) -> R<HirExpr> {
        match cref {
            CtorRef::TupleStruct {
                struct_id, arity, ..
            } => {
                if args.len() != arity {
                    return self.err("タプル構造体の引数数が一致しません", span);
                }
                let fields = args
                    .into_iter()
                    .enumerate()
                    .map(|(i, e)| (i.to_string(), e))
                    .collect();
                Ok(HirExpr {
                    kind: HirExprKind::StructLit {
                        struct_id,
                        type_args,
                        fields,
                    },
                    span,
                })
            }
            CtorRef::Variant {
                enum_id,
                variant_index,
                field_count,
                ..
            } => {
                if args.len() != field_count {
                    return self.err("構築子の引数数が一致しません", span);
                }
                Ok(HirExpr {
                    kind: HirExprKind::EnumLit {
                        enum_id,
                        variant_index,
                        type_args,
                        fields: args,
                    },
                    span,
                })
            }
        }
    }

    fn lower_builtin_or_effect_call(
        &mut self,
        name: &str,
        ctx: SyntaxContext,
        args: Vec<HirExpr>,
        span: Span,
    ) -> R<HirExpr> {
        let from_mod = self.eff_mod(ctx);
        // 組み込みライブラリ専用内部フック（利用者モジュールからは未定義とする: spec §9）
        if self.builtin_lib_mods.contains(&from_mod) {
            match name {
                "__parse_int" => {
                    return Ok(HirExpr {
                        kind: HirExprKind::CallBuiltin {
                            builtin: BuiltinCall::StrParseInt,
                            args,
                        },
                        span,
                    });
                }
                "__math_sqrt" => {
                    return Ok(HirExpr {
                        kind: HirExprKind::CallBuiltin {
                            builtin: BuiltinCall::FloatSqrt,
                            args,
                        },
                        span,
                    });
                }
                "__math_floor" => {
                    return Ok(HirExpr {
                        kind: HirExprKind::CallBuiltin {
                            builtin: BuiltinCall::FloatFloor,
                            args,
                        },
                        span,
                    });
                }
                "__parallel_join" => {
                    return Ok(HirExpr {
                        kind: HirExprKind::CallBuiltin {
                            builtin: BuiltinCall::ParallelJoin,
                            args,
                        },
                        span,
                    });
                }
                _ => {}
            }
        }

        let builtin = match name {
            "println" => {
                if args.len() != 1 {
                    return self.err("println の引数は 1 個です", span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallEffect {
                        trait_id: BUILTIN_CONSOLE_TRAIT,
                        alias: None,
                        method: "println".into(),
                        args,
                    },
                    span,
                });
            }
            "put" => {
                if args.len() != 1 {
                    return self.err("put の引数は 1 個です", span);
                }
                let to_str = HirExpr {
                    kind: HirExprKind::CallBuiltin {
                        builtin: BuiltinCall::ToString,
                        args,
                    },
                    span,
                };
                return Ok(HirExpr {
                    kind: HirExprKind::CallEffect {
                        trait_id: BUILTIN_CONSOLE_TRAIT,
                        alias: None,
                        method: "println".into(),
                        args: vec![to_str],
                    },
                    span,
                });
            }
            "len" => Some(BuiltinCall::Len),
            "push" => Some(BuiltinCall::Push),
            "set_at" => Some(BuiltinCall::SetAt),
            "panic" => Some(BuiltinCall::Panic),
            "split" => Some(BuiltinCall::StrSplit),
            "slice" => Some(BuiltinCall::StrSlice),
            "starts_with" => Some(BuiltinCall::StrStartsWith),
            "chars" => Some(BuiltinCall::StrChars),
            "code" => Some(BuiltinCall::StrCode),
            "new_ref" | "ref" => Some(BuiltinCall::RefNew),
            "read" => Some(BuiltinCall::RefRead),
            "write" => Some(BuiltinCall::RefWrite),
            "sleep_ms" => Some(BuiltinCall::AsyncSleep),
            "yield_now" => Some(BuiltinCall::AsyncYield),
            "all" => Some(BuiltinCall::ParallelAll),
            _ => None,
        };
        if let Some(b) = builtin {
            return Ok(HirExpr {
                kind: HirExprKind::CallBuiltin { builtin: b, args },
                span,
            });
        }

        let mut active_hits = Vec::new();
        for scope in self.unnamed_reqs.iter().rev() {
            for &tid in scope {
                if self
                    .trait_methods
                    .get(&tid)
                    .is_some_and(|ms| ms.iter().any(|m| m == name))
                    && !active_hits.contains(&tid)
                {
                    active_hits.push(tid);
                }
            }
        }
        if active_hits.len() > 1 {
            return self.err(format!("要求の操作 {name} が曖昧です"), span);
        }
        if let [trait_id] = active_hits.as_slice() {
            return Ok(HirExpr {
                kind: HirExprKind::CallEffect {
                    trait_id: *trait_id,
                    alias: None,
                    method: name.to_string(),
                    args,
                },
                span,
            });
        }

        let mut visible_traits = vec![BUILTIN_CONSOLE_TRAIT];
        for &(tid, _, _) in self.exports[&from_mod].traits.values() {
            if !visible_traits.contains(&tid) {
                visible_traits.push(tid);
            }
        }
        for cands in self.imports[&from_mod].imported_traits.values() {
            for &(_, tid, _) in cands {
                if !visible_traits.contains(&tid) {
                    visible_traits.push(tid);
                }
            }
        }
        let mut global_hits = Vec::new();
        for tid in visible_traits {
            if self
                .trait_methods
                .get(&tid)
                .is_some_and(|ms| ms.iter().any(|m| m == name))
            {
                global_hits.push(tid);
            }
        }
        if let [trait_id] = global_hits.as_slice() {
            return Ok(HirExpr {
                kind: HirExprKind::CallEffect {
                    trait_id: *trait_id,
                    alias: None,
                    method: name.to_string(),
                    args,
                },
                span,
            });
        }
        if global_hits.len() > 1 {
            return self.err(
                format!("要求の操作 {name} が複数のトレイトにあります"),
                span,
            );
        }

        self.err(format!("未定義の関数: {name}"), span)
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
