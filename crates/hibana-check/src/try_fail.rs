//! `Result` / `Option` と `Fail<E>` を結ぶ `?`・`? { ... }`・`try { ... }`・自動捕捉ハンドラ生成。

use crate::decl::GlobalCtx;
use crate::mono::{CheckedExpr, FnChecker, LocalEntry};
use crate::refine::{cast_block_rep, expr_to_block};
use crate::smt::SymTerm;
use crate::ty::{CanonTy, Ty, collect_type_facts};
use hibana_core::{
    Block, EffectOpId, Expr, ExprKind, HandlerArm, Lit, Param, PhysicalRep, Stmt, TagArm,
};
use hibana_hir::{BUILTIN_FAIL_TRAIT, HirBlock, HirExpr, HirProgram, HirPropagateMap};
use hibana_span::{R, Span};
use std::collections::HashSet;

/// 戻り値型が `Result<T, E>` または `Option<T>` のとき、自動捕捉すべき `Fail<E>` のエラー型 `E` を返す。
pub(crate) fn auto_caught_fail_error_ty(ret_ty: &Ty, hir: &HirProgram) -> Option<Ty> {
    match ret_ty.unrefine() {
        Ty::Enum(eid, args) if *eid == hir.result_enum && args.len() == 2 => {
            Some(args[1].deep_unrefine())
        }
        Ty::Enum(eid, args) if *eid == hir.option_enum && args.len() == 1 => Some(Ty::Unit),
        _ => None,
    }
}

/// Core IR ブロック内で未捕捉の特定 `Fail<E>::fail` 操作 `target_op` が送出されうるかを判定する。
/// 純粋な `Ok(1)` / `Option::unwrap` 等に不要な `Handle` フレームを被せずインライン展開を保つために用いる。
pub(crate) fn block_may_perform_fail_op(b: &Block, target_op: &EffectOpId) -> bool {
    b.stmts
        .iter()
        .any(|s| stmt_may_perform_fail_op(s, target_op))
        || b.tail
            .as_deref()
            .is_some_and(|e| expr_may_perform_fail_op(e, target_op))
}

fn stmt_may_perform_fail_op(s: &Stmt, target_op: &EffectOpId) -> bool {
    match s {
        Stmt::Let { init, .. } | Stmt::Assign { value: init, .. } | Stmt::Expr(init) => {
            expr_may_perform_fail_op(init, target_op)
        }
        Stmt::While { cond, body, .. } => {
            expr_may_perform_fail_op(cond, target_op) || block_may_perform_fail_op(body, target_op)
        }
        Stmt::Return { value: Some(v), .. } => expr_may_perform_fail_op(v, target_op),
        Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Return { value: None, .. } => false,
    }
}

fn expr_may_perform_fail_op(e: &Expr, target_op: &EffectOpId) -> bool {
    match &e.kind {
        ExprKind::Perform { op, args } => {
            op == target_op || args.iter().any(|a| expr_may_perform_fail_op(a, target_op))
        }
        ExprKind::CallDirect { .. }
        | ExprKind::CallIndirect { .. }
        | ExprKind::ParallelAll { .. }
        | ExprKind::ParallelJoin { .. } => true,
        ExprKind::Handle { arms, body, .. } => {
            let catches_target = arms.iter().any(|a| &a.op == target_op);
            arms.iter()
                .any(|a| block_may_perform_fail_op(&a.body, target_op))
                || (!catches_target && block_may_perform_fail_op(body, target_op))
        }
        ExprKind::Lit(_) | ExprKind::Local(_) | ExprKind::Closure { .. } | ExprKind::AsyncYield => {
            false
        }
        ExprKind::IntCast { expr: x, .. }
        | ExprKind::IntNeg { expr: x, .. }
        | ExprKind::IntBitNot(x)
        | ExprKind::IntU8Mask(x)
        | ExprKind::IntToFloat(x)
        | ExprKind::FloatNeg(x)
        | ExprKind::FloatAbs(x)
        | ExprKind::FloatSqrt(x)
        | ExprKind::FloatFloor(x)
        | ExprKind::FloatCeil(x)
        | ExprKind::FloatRound(x)
        | ExprKind::Not(x)
        | ExprKind::StrLen(x)
        | ExprKind::StrChars(x)
        | ExprKind::StrCode(x)
        | ExprKind::StrCharFromCode { code: x, .. }
        | ExprKind::StrParseInt { s: x, .. }
        | ExprKind::StrParseFloat { s: x, .. }
        | ExprKind::StrToUtf8Bytes(x)
        | ExprKind::StrFromUtf8Bytes { bytes: x, .. }
        | ExprKind::ToString(x)
        | ExprKind::VecLen(x)
        | ExprKind::FieldGet { base: x, .. }
        | ExprKind::RefNew(x)
        | ExprKind::RefGet(x)
        | ExprKind::AsyncSleep(x)
        | ExprKind::Panic(x)
        | ExprKind::Exit { value: x, .. } => expr_may_perform_fail_op(x, target_op),
        ExprKind::IntBin { lhs, rhs, .. }
        | ExprKind::IntBitBin { lhs, rhs, .. }
        | ExprKind::IntPow { lhs, rhs, .. }
        | ExprKind::IntCmp { lhs, rhs, .. }
        | ExprKind::FloatBin { lhs, rhs, .. }
        | ExprKind::FloatPow { lhs, rhs, .. }
        | ExprKind::FloatCmp { lhs, rhs, .. }
        | ExprKind::BoolEq { lhs, rhs, .. }
        | ExprKind::DeepEq { lhs, rhs, .. }
        | ExprKind::And(lhs, rhs)
        | ExprKind::Or(lhs, rhs)
        | ExprKind::StrConcat(lhs, rhs)
        | ExprKind::StrCmp { lhs, rhs, .. }
        | ExprKind::StrSplit { s: lhs, sep: rhs }
        | ExprKind::StrStartsWith {
            s: lhs,
            prefix: rhs,
        }
        | ExprKind::StrEndsWith {
            s: lhs,
            suffix: rhs,
        }
        | ExprKind::StrContains {
            s: lhs,
            needle: rhs,
        }
        | ExprKind::StrIndexOf {
            s: lhs,
            needle: rhs,
            ..
        }
        | ExprKind::VecGet {
            vec: lhs,
            index: rhs,
            ..
        }
        | ExprKind::VecPush {
            vec: lhs,
            elem: rhs,
        }
        | ExprKind::RefSet {
            cell: lhs,
            value: rhs,
        } => expr_may_perform_fail_op(lhs, target_op) || expr_may_perform_fail_op(rhs, target_op),
        ExprKind::StrSlice { s, start, end }
        | ExprKind::VecSet {
            vec: s,
            index: start,
            elem: end,
            ..
        } => {
            expr_may_perform_fail_op(s, target_op)
                || expr_may_perform_fail_op(start, target_op)
                || expr_may_perform_fail_op(end, target_op)
        }
        ExprKind::VecLit { elems: xs, .. }
        | ExprKind::StructLit { fields: xs, .. }
        | ExprKind::EnumLit { fields: xs, .. }
        | ExprKind::CallExtern { args: xs, .. }
        | ExprKind::NativeSys { args: xs, .. } => {
            xs.iter().any(|x| expr_may_perform_fail_op(x, target_op))
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_may_perform_fail_op(cond, target_op)
                || block_may_perform_fail_op(then_branch, target_op)
                || else_branch
                    .as_ref()
                    .is_some_and(|b| block_may_perform_fail_op(b, target_op))
        }
        ExprKind::SwitchTag {
            scrutinee,
            arms,
            default,
            ..
        } => {
            expr_may_perform_fail_op(scrutinee, target_op)
                || arms
                    .iter()
                    .any(|a| block_may_perform_fail_op(&a.body, target_op))
                || default
                    .as_ref()
                    .is_some_and(|b| block_may_perform_fail_op(b, target_op))
        }
        ExprKind::Block(b) => block_may_perform_fail_op(b, target_op),
    }
}

/// `Result<T, E>` / `Option<T>` を返す関数・メソッド・無名関数の本体を具体 `Fail<E>` 自動捕捉ハンドラで包む。
pub(crate) fn wrap_auto_fail_handler(
    g: &mut GlobalCtx<'_>,
    body_blk: Block,
    ret_ty: &Ty,
    ret_rep: &PhysicalRep,
    span: Span,
) -> R<Block> {
    let Some(caught_err_ty) = auto_caught_fail_error_ty(ret_ty, g.hir) else {
        return Ok(body_blk);
    };
    let target_op = g.effect_op_id(
        BUILTIN_FAIL_TRAIT,
        std::slice::from_ref(&caught_err_ty),
        "fail",
    );
    if !block_may_perform_fail_op(&body_blk, &target_op) {
        return Ok(body_blk);
    }
    let hid = g.fresh_handler_id();
    let err_param = g.fresh_core_local();

    let arm = match ret_ty.unrefine() {
        Ty::Enum(eid, args) if *eid == g.hir.result_enum && args.len() == 2 => {
            let mono_ret = g.ensure_mono_enum(g.hir.result_enum, args)?;
            let err_field_rep = mono_ret.variants[1].fields[0].2.clone();
            let boundary_err_rep = g.physical_rep_of_ty(&caught_err_ty, &[])?;
            let coerced_err = g.coerce_expr_rep(
                Expr::new(ExprKind::Local(err_param), boundary_err_rep.clone(), span),
                &err_field_rep,
                span,
            );
            let err_val = Expr::new(
                ExprKind::EnumLit {
                    enum_id: mono_ret.core_id,
                    variant_index: 1,
                    fields: vec![coerced_err],
                },
                ret_rep.clone(),
                span,
            );
            let exit_expr = Expr::new(
                ExprKind::Exit {
                    handler_id: hid,
                    value: Box::new(err_val),
                },
                PhysicalRep::Never,
                span,
            );
            HandlerArm {
                op: target_op,
                captures: Vec::new(),
                params: vec![Param {
                    id: err_param,
                    name: "$fail_e".into(),
                    rep: boundary_err_rep,
                }],
                ret: PhysicalRep::Never,
                body: expr_to_block(exit_expr, PhysicalRep::Never),
                span,
            }
        }
        Ty::Enum(eid, args) if *eid == g.hir.option_enum && args.len() == 1 => {
            let mono_ret = g.ensure_mono_enum(g.hir.option_enum, args)?;
            let none_val = Expr::new(
                ExprKind::EnumLit {
                    enum_id: mono_ret.core_id,
                    variant_index: 0,
                    fields: Vec::new(),
                },
                ret_rep.clone(),
                span,
            );
            let exit_expr = Expr::new(
                ExprKind::Exit {
                    handler_id: hid,
                    value: Box::new(none_val),
                },
                PhysicalRep::Never,
                span,
            );
            HandlerArm {
                op: target_op,
                captures: Vec::new(),
                params: vec![Param {
                    id: err_param,
                    name: "$fail_u".into(),
                    rep: PhysicalRep::Unit,
                }],
                ret: PhysicalRep::Never,
                body: expr_to_block(exit_expr, PhysicalRep::Never),
                span,
            }
        }
        _ => return Ok(body_blk),
    };

    let coerced_body = cast_block_rep(body_blk, ret_rep, span);
    let handle_expr = Expr::new(
        ExprKind::Handle {
            handler_id: hid,
            arms: vec![arm],
            body: coerced_body,
        },
        ret_rep.clone(),
        span,
    );
    Ok(expr_to_block(handle_expr, ret_rep.clone()))
}

/// `main` / `test` で未捕捉の各具体 `Fail<E>` を受け止め、エラー文字列表現で実行時トラップ（`Panic`）させるハンドラを生成する。
pub(crate) fn wrap_root_fail_panic_handler(
    g: &mut GlobalCtx<'_>,
    body_blk: Block,
    ret_rep: &PhysicalRep,
    fail_tys: &[Ty],
    span: Span,
) -> R<Block> {
    if fail_tys.is_empty() {
        return Ok(body_blk);
    }
    let hid = g.fresh_handler_id();
    let mut arms = Vec::with_capacity(fail_tys.len());
    let mut seen_ops = HashSet::new();

    for raw_err_ty in fail_tys {
        let err_ty = raw_err_ty.deep_unrefine();
        let canon = CanonTy::from_ty(&err_ty);
        if !seen_ops.insert(canon) {
            continue;
        }
        let op = g.effect_op_id(BUILTIN_FAIL_TRAIT, std::slice::from_ref(&err_ty), "fail");
        let err_param = g.fresh_core_local();
        let err_rep = g.physical_rep_of_ty(&err_ty, &[])?;
        let raw_local = Expr::new(ExprKind::Local(err_param), err_rep.clone(), span);

        let msg_expr = if err_rep == PhysicalRep::Str {
            raw_local
        } else if err_rep == PhysicalRep::Unit {
            Expr::new(
                ExprKind::Lit(Lit::Str("None に対する '?' が失敗しました".into())),
                PhysicalRep::Str,
                span,
            )
        } else if let Some(disp_tid) = g.hir.display_trait
            && g.satisfies_trait_bound(&err_ty, disp_tid, &[])?
            && let Some(sig) = g.resolve_method_call(&err_ty, "to_string", Some(&Ty::Str), span)?
        {
            let arg0 = g.coerce_expr_rep(raw_local, &sig.param_reps[0], span);
            Expr::new(
                ExprKind::CallDirect {
                    callee: sig.core_id,
                    args: vec![arg0],
                },
                PhysicalRep::Str,
                span,
            )
        } else {
            Expr::new(
                ExprKind::ToString(Box::new(raw_local)),
                PhysicalRep::Str,
                span,
            )
        };

        let panic_expr = Expr::new(
            ExprKind::Panic(Box::new(msg_expr)),
            PhysicalRep::Never,
            span,
        );
        arms.push(HandlerArm {
            op,
            captures: Vec::new(),
            params: vec![Param {
                id: err_param,
                name: "$root_fail".into(),
                rep: err_rep,
            }],
            ret: PhysicalRep::Never,
            body: expr_to_block(panic_expr, PhysicalRep::Never),
            span,
        });
    }

    if arms.is_empty() {
        return Ok(body_blk);
    }

    let coerced_body = cast_block_rep(body_blk, ret_rep, span);
    let handle_expr = Expr::new(
        ExprKind::Handle {
            handler_id: hid,
            arms,
            body: coerced_body,
        },
        ret_rep.clone(),
        span,
    );
    Ok(expr_to_block(handle_expr, ret_rep.clone()))
}

impl<'g, 'a> FnChecker<'g, 'a> {
    /// `expr?` / `expr ? { e -> ... }` / `opt ? { -> ... }` を検査し、`SwitchTag` + `Perform("Fail<E>::fail")` へ変換する。
    pub(crate) fn check_propagate(
        &mut self,
        inner: &HirExpr,
        err_map: Option<&HirPropagateMap>,
        span: Span,
    ) -> R<CheckedExpr> {
        let c_inner = self.check_expr(inner, None)?;
        let Ty::Enum(eid, targs) = c_inner.ty.unrefine().clone() else {
            return self.g.err(
                "'?' 演算子は Result<T, E> または Option<T> にのみ使えます",
                span,
            );
        };

        if eid == self.g.hir.option_enum {
            let ok_ty = targs[0].clone();
            let mono_in = self.g.ensure_mono_enum(eid, &targs)?;
            let ok_rep = mono_in.variants[1].fields[0].2.clone();
            let val_local = self.g.fresh_core_local();

            let none_body = if let Some(m) = err_map {
                if m.binder.is_some() {
                    return self.g.err(
                        "Option に対する '? { ... }' では束縛変数を書かず '? { -> エラー値 }' としてください",
                        m.span,
                    );
                }
                let (map_blk, map_ty, _) = self.check_block(&m.body, None, m.span)?;
                let base_err = map_ty.deep_unrefine();
                self.require_fail_with_error_ty(&base_err, m.span)?;
                let target_err_rep = self.g.physical_rep_of_ty(&base_err, &[])?;
                let coerced_blk = self.g.coerce_block_rep(map_blk, &target_err_rep, m.span);
                let map_expr = Expr::new(ExprKind::Block(coerced_blk), target_err_rep, m.span);
                let op = self.g.effect_op_id(
                    BUILTIN_FAIL_TRAIT,
                    std::slice::from_ref(&base_err),
                    "fail",
                );
                let perf = Expr::new(
                    ExprKind::Perform {
                        op,
                        args: vec![map_expr],
                    },
                    PhysicalRep::Never,
                    m.span,
                );
                expr_to_block(perf, PhysicalRep::Never)
            } else {
                self.require_fail_with_error_ty(&Ty::Unit, span)?;
                let op = self.g.effect_op_id(
                    BUILTIN_FAIL_TRAIT,
                    std::slice::from_ref(&Ty::Unit),
                    "fail",
                );
                let perf = Expr::new(
                    ExprKind::Perform {
                        op,
                        args: vec![Expr::new(ExprKind::Lit(Lit::Unit), PhysicalRep::Unit, span)],
                    },
                    PhysicalRep::Never,
                    span,
                );
                expr_to_block(perf, PhysicalRep::Never)
            };

            let sw = Expr::new(
                ExprKind::SwitchTag {
                    scrutinee: Box::new(c_inner.core),
                    enum_id: mono_in.core_id,
                    arms: vec![
                        TagArm {
                            variant_index: 0,
                            bindings: Vec::new(),
                            body: none_body,
                        },
                        TagArm {
                            variant_index: 1,
                            bindings: vec![(Some(val_local), ok_rep.clone())],
                            body: expr_to_block(
                                Expr::new(ExprKind::Local(val_local), ok_rep.clone(), span),
                                ok_rep.clone(),
                            ),
                        },
                    ],
                    default: None,
                },
                ok_rep,
                span,
            );
            let sym = self.g.fresh_opaque();
            collect_type_facts(&ok_ty, &sym, &mut self.facts);
            return Ok(CheckedExpr {
                core: sw,
                ty: ok_ty,
                sym,
            });
        }

        if eid == self.g.hir.result_enum {
            let ok_ty = targs[0].clone();
            let err_ty = targs[1].clone();
            let mono_in = self.g.ensure_mono_enum(eid, &targs)?;
            let ok_rep = mono_in.variants[0].fields[0].2.clone();
            let in_err_rep = mono_in.variants[1].fields[0].2.clone();
            let ok_local = self.g.fresh_core_local();
            let err_local = self.g.fresh_core_local();

            let err_body = if let Some(m) = err_map {
                let Some((bid, bname)) = &m.binder else {
                    return self.g.err(
                        "Result に対する '? { ... }' では '? { e -> エラー値 }'（または '? { _ -> ... }'）としてください",
                        m.span,
                    );
                };
                let saved_facts_len = self.facts.len();
                let sv = self.g.fresh_sym_var();
                let st = if *err_ty.unrefine() == Ty::Float {
                    SymTerm::FloatVar(sv)
                } else {
                    SymTerm::Var(sv)
                };
                collect_type_facts(&err_ty, &st, &mut self.facts);
                self.locals.insert(
                    *bid,
                    LocalEntry {
                        core_id: err_local,
                        name: bname.clone(),
                        mutable: false,
                        ty: err_ty.clone(),
                        rep: in_err_rep.clone(),
                        sym: st,
                    },
                );
                let blk_res = self.check_block(&m.body, None, m.span);
                self.locals.remove(bid);
                self.facts.truncate(saved_facts_len);
                let (map_blk, map_ty, _) = blk_res?;
                let base_err = map_ty.deep_unrefine();
                self.require_fail_with_error_ty(&base_err, m.span)?;
                let target_err_rep = self.g.physical_rep_of_ty(&base_err, &[])?;
                let coerced_blk = self.g.coerce_block_rep(map_blk, &target_err_rep, m.span);
                let map_expr = Expr::new(ExprKind::Block(coerced_blk), target_err_rep, m.span);
                let op = self.g.effect_op_id(
                    BUILTIN_FAIL_TRAIT,
                    std::slice::from_ref(&base_err),
                    "fail",
                );
                let perf = Expr::new(
                    ExprKind::Perform {
                        op,
                        args: vec![map_expr],
                    },
                    PhysicalRep::Never,
                    m.span,
                );
                expr_to_block(perf, PhysicalRep::Never)
            } else {
                let base_err = err_ty.deep_unrefine();
                self.require_fail_with_error_ty(&base_err, span)?;
                let target_err_rep = self.g.physical_rep_of_ty(&base_err, &[])?;
                let casted_err = self.g.coerce_expr_rep(
                    Expr::new(ExprKind::Local(err_local), in_err_rep.clone(), span),
                    &target_err_rep,
                    span,
                );
                let op = self.g.effect_op_id(
                    BUILTIN_FAIL_TRAIT,
                    std::slice::from_ref(&base_err),
                    "fail",
                );
                let perf = Expr::new(
                    ExprKind::Perform {
                        op,
                        args: vec![casted_err],
                    },
                    PhysicalRep::Never,
                    span,
                );
                expr_to_block(perf, PhysicalRep::Never)
            };

            let sw = Expr::new(
                ExprKind::SwitchTag {
                    scrutinee: Box::new(c_inner.core),
                    enum_id: mono_in.core_id,
                    arms: vec![
                        TagArm {
                            variant_index: 0,
                            bindings: vec![(Some(ok_local), ok_rep.clone())],
                            body: expr_to_block(
                                Expr::new(ExprKind::Local(ok_local), ok_rep.clone(), span),
                                ok_rep.clone(),
                            ),
                        },
                        TagArm {
                            variant_index: 1,
                            bindings: vec![(Some(err_local), in_err_rep)],
                            body: err_body,
                        },
                    ],
                    default: None,
                },
                ok_rep,
                span,
            );
            let sym = self.g.fresh_opaque();
            collect_type_facts(&ok_ty, &sym, &mut self.facts);
            return Ok(CheckedExpr {
                core: sw,
                ty: ok_ty,
                sym,
            });
        }

        self.g.err(
            "'?' 演算子は Result<T, E> または Option<T> にのみ使えます",
            span,
        )
    }

    /// `try { body }` を検査し、`Fail<E>` を捕捉して `Result<T, E>` を返す `Handle` 式へ変換する。
    pub(crate) fn check_try_block(
        &mut self,
        body: &HirBlock,
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let exp_ok_err = match expected.map(Ty::unrefine) {
            Some(Ty::Enum(eid, args)) if *eid == self.g.hir.result_enum && args.len() == 2 => {
                Some((args[0].clone(), args[1].clone()))
            }
            _ => None,
        };
        let exp_ok_pair = match &exp_ok_err {
            Some((ok_ty, _)) => Some((ok_ty, self.g.physical_rep_of_ty(ok_ty, &self.facts)?)),
            None => None,
        };

        let saved_allow = self.allow_any_fail;
        let saved_recorded = std::mem::take(&mut self.recorded_fails);
        self.allow_any_fail = true;

        let blk_res = self.check_block(body, exp_ok_pair.as_ref().map(|(t, r)| (*t, r)), body.span);
        let caught_fails = std::mem::replace(&mut self.recorded_fails, saved_recorded);
        self.allow_any_fail = saved_allow;

        let (mut body_blk, body_ty, _) = blk_res?;

        if caught_fails.len() > 1 {
            return self.g.err(
                "try ブロック内で複数の異なるエラー型が送出されています。'? { e -> ... }' でエラー型を統一してください",
                span,
            );
        }
        let err_ty = if let Some(caught) = caught_fails.into_iter().next() {
            if let Some((_, ref exp_err)) = exp_ok_err {
                self.g
                    .verify_base_compatible(caught.unrefine(), exp_err.unrefine(), span)?;
                exp_err.clone()
            } else {
                caught
            }
        } else if let Some((_, ref exp_err)) = exp_ok_err {
            exp_err.clone()
        } else {
            Ty::Str
        };

        let ok_ty = if body_ty == Ty::Never {
            exp_ok_err.map(|(o, _)| o).unwrap_or(Ty::Unit)
        } else {
            body_ty
        };

        let res_enum = self.g.hir.result_enum;
        let res_targs = vec![ok_ty.clone(), err_ty.clone()];
        let mono_res = self.g.ensure_mono_enum(res_enum, &res_targs)?;
        let res_rep = PhysicalRep::Enum(mono_res.core_id);
        let ok_field_rep = mono_res.variants[0].fields[0].2.clone();
        let err_field_rep = mono_res.variants[1].fields[0].2.clone();
        let base_err_ty = err_ty.deep_unrefine();
        let boundary_err_rep = self.g.physical_rep_of_ty(&base_err_ty, &[])?;

        body_blk = self.g.coerce_block_rep(body_blk, &ok_field_rep, body.span);
        let body_val = Expr::new(ExprKind::Block(body_blk), ok_field_rep, body.span);
        let ok_wrapped = Expr::new(
            ExprKind::EnumLit {
                enum_id: mono_res.core_id,
                variant_index: 0,
                fields: vec![body_val],
            },
            res_rep.clone(),
            span,
        );

        let hid = self.g.fresh_handler_id();
        let err_param = self.g.fresh_core_local();
        let coerced_err = self.g.coerce_expr_rep(
            Expr::new(ExprKind::Local(err_param), boundary_err_rep.clone(), span),
            &err_field_rep,
            span,
        );
        let err_val = Expr::new(
            ExprKind::EnumLit {
                enum_id: mono_res.core_id,
                variant_index: 1,
                fields: vec![coerced_err],
            },
            res_rep.clone(),
            span,
        );
        let exit_expr = Expr::new(
            ExprKind::Exit {
                handler_id: hid,
                value: Box::new(err_val),
            },
            PhysicalRep::Never,
            span,
        );
        let op = self.g.effect_op_id(
            BUILTIN_FAIL_TRAIT,
            std::slice::from_ref(&base_err_ty),
            "fail",
        );
        let arm = HandlerArm {
            op,
            captures: Vec::new(),
            params: vec![Param {
                id: err_param,
                name: "$try_e".into(),
                rep: boundary_err_rep,
            }],
            ret: PhysicalRep::Never,
            body: expr_to_block(exit_expr, PhysicalRep::Never),
            span,
        };

        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::Handle {
                    handler_id: hid,
                    arms: vec![arm],
                    body: expr_to_block(ok_wrapped, res_rep.clone()),
                },
                res_rep,
                span,
            ),
            ty: Ty::Enum(res_enum, res_targs),
            sym: self.g.fresh_opaque(),
        })
    }
}
