//! `while` / `for` ループに対する健全な帰納的 `Vec<T>` 長さ不変条件・添字単調性推論。

use crate::decl::GlobalCtx;
use crate::smt::SymTerm;
use crate::ty::Ty;
use hibana_core::CmpOp;
use hibana_hir::{
    BinaryOp, BuiltinCall, HirBlock, HirExpr, HirExprKind, HirLocalId, HirStmt, UnaryOp,
};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountDir {
    Up,
    Down,
}

#[derive(Debug, Clone)]
struct CountedLoop {
    idx_id: HirLocalId,
    dir: CountDir,
    bound: SymTerm,
    inclusive: bool,
}

/// ループ本体検査時（各反復の先頭）に成り立つ帰納的不変条件を推論する。
/// - `push` / `set_at` のみで更新される `Vec` 局所変数 `v`: `len(v_pre) <= len(v_iter)`
/// - 単調 `+1` / `-1` カウンタループの添字 `i`: `i_pre <= i_iter`（上昇）または `i_iter <= i_pre`（下降）
pub(crate) fn infer_intra_loop_invariants(
    cond: &HirExpr,
    body: &HirBlock,
    mutated: &HashSet<HirLocalId>,
    pre_tys: &HashMap<HirLocalId, Ty>,
    pre_syms: &HashMap<HirLocalId, SymTerm>,
    iter_syms: &HashMap<HirLocalId, SymTerm>,
) -> Vec<SymTerm> {
    let mut out = Vec::new();
    for &vid in mutated {
        let Some(ty) = pre_tys.get(&vid) else {
            continue;
        };
        if !matches!(ty.unrefine(), Ty::Vec(_)) {
            continue;
        }
        if is_monotonic_non_shrinking_vec(vid, body)
            && !expr_mentions_local(cond, vid)
            && let (Some(pre_s), Some(iter_s)) = (pre_syms.get(&vid), iter_syms.get(&vid))
        {
            out.push(SymTerm::cmp(
                CmpOp::Le,
                SymTerm::Len(Rc::new(pre_s.clone())),
                SymTerm::Len(Rc::new(iter_s.clone())),
            ));
        }
    }

    if let Some((idx_id, dir, _, _)) = parse_loop_cond_shape(cond, mutated)
        && matches!(pre_tys.get(&idx_id).map(Ty::unrefine), Some(Ty::Int))
        && is_monotonic_step_only_local(idx_id, dir, body)
        && let (Some(pre_i), Some(iter_i)) = (pre_syms.get(&idx_id), iter_syms.get(&idx_id))
    {
        match dir {
            CountDir::Up => out.push(SymTerm::cmp(CmpOp::Le, pre_i.clone(), iter_i.clone())),
            CountDir::Down => out.push(SymTerm::cmp(CmpOp::Le, iter_i.clone(), pre_i.clone())),
        }
    }
    out
}

/// ループ正常終了後に成り立つ `Vec<T>` 長さ事後条件を推論する（`FnChecker` と `verify` 共通）。
pub(crate) fn infer_post_loop_vec_len_facts(
    _g: &GlobalCtx<'_>,
    cond: &HirExpr,
    body: &HirBlock,
    mutated: &HashSet<HirLocalId>,
    pre_tys: &HashMap<HirLocalId, Ty>,
    pre_syms: &HashMap<HirLocalId, SymTerm>,
    post_syms: &HashMap<HirLocalId, SymTerm>,
) -> Vec<SymTerm> {
    let mut out = Vec::new();
    let counted = detect_counted_loop(cond, body, mutated, pre_tys, pre_syms);

    for &vid in mutated {
        let Some(ty) = pre_tys.get(&vid) else {
            continue;
        };
        if !matches!(ty.unrefine(), Ty::Vec(_)) {
            continue;
        }
        let (Some(pre_s), Some(post_s)) = (pre_syms.get(&vid), post_syms.get(&vid)) else {
            continue;
        };
        let pre_len = SymTerm::Len(Rc::new(pre_s.clone()));
        let post_len = SymTerm::Len(Rc::new(post_s.clone()));

        if is_monotonic_non_shrinking_vec(vid, body) && !expr_mentions_local(cond, vid) {
            out.push(SymTerm::cmp(CmpOp::Le, pre_len.clone(), post_len.clone()));
        }

        if let Some(ref cl) = counted
            && cl.idx_id != vid
            && !expr_mentions_local(cond, vid)
            && let Some(Some((d_lo, d_hi))) = vec_delta_in_block(vid, body)
            && let Some(init_i) = pre_syms.get(&cl.idx_id)
        {
            let (no_iter, has_iter, iters) = match cl.dir {
                CountDir::Up => {
                    let excl = if cl.inclusive {
                        SymTerm::add(cl.bound.clone(), SymTerm::Int(1))
                    } else {
                        cl.bound.clone()
                    };
                    (
                        SymTerm::cmp(CmpOp::Le, excl.clone(), init_i.clone()),
                        SymTerm::cmp(CmpOp::Lt, init_i.clone(), excl.clone()),
                        SymTerm::sub(excl, init_i.clone()),
                    )
                }
                CountDir::Down => {
                    let excl = if cl.inclusive {
                        SymTerm::sub(cl.bound.clone(), SymTerm::Int(1))
                    } else {
                        cl.bound.clone()
                    };
                    (
                        SymTerm::cmp(CmpOp::Le, init_i.clone(), excl.clone()),
                        SymTerm::cmp(CmpOp::Lt, excl.clone(), init_i.clone()),
                        SymTerm::sub(init_i.clone(), excl),
                    )
                }
            };

            let zero_branch = SymTerm::and(
                no_iter,
                SymTerm::cmp(CmpOp::Eq, post_len.clone(), pre_len.clone()),
            );
            let pos_fact = if d_lo == d_hi {
                let delta = SymTerm::mul(SymTerm::Int(d_lo), iters);
                SymTerm::cmp(CmpOp::Eq, post_len, SymTerm::add(pre_len, delta))
            } else {
                let lo_delta = SymTerm::mul(SymTerm::Int(d_lo), iters.clone());
                let hi_delta = SymTerm::mul(SymTerm::Int(d_hi), iters);
                SymTerm::and(
                    SymTerm::cmp(
                        CmpOp::Le,
                        SymTerm::add(pre_len.clone(), lo_delta),
                        post_len.clone(),
                    ),
                    SymTerm::cmp(CmpOp::Le, post_len, SymTerm::add(pre_len, hi_delta)),
                )
            };
            let pos_branch = SymTerm::and(has_iter, pos_fact);
            out.push(SymTerm::or(zero_branch, pos_branch));
        }
    }
    out
}

fn detect_counted_loop(
    cond: &HirExpr,
    body: &HirBlock,
    mutated: &HashSet<HirLocalId>,
    pre_tys: &HashMap<HirLocalId, Ty>,
    pre_syms: &HashMap<HirLocalId, SymTerm>,
) -> Option<CountedLoop> {
    if block_has_break_or_continue(body) {
        return None;
    }
    let (idx_id, dir, bound_expr, inclusive) = parse_loop_cond_shape(cond, mutated)?;
    if !matches!(pre_tys.get(&idx_id).map(Ty::unrefine), Some(Ty::Int)) {
        return None;
    }
    let bound = eval_invariant_int_term(bound_expr, mutated, pre_syms)?;
    let expected_step = match dir {
        CountDir::Up => 1,
        CountDir::Down => -1,
    };
    if idx_step_in_block(idx_id, body)? != Some(expected_step) {
        return None;
    }
    Some(CountedLoop {
        idx_id,
        dir,
        bound,
        inclusive,
    })
}

fn parse_loop_cond_shape<'a>(
    cond: &'a HirExpr,
    mutated: &HashSet<HirLocalId>,
) -> Option<(HirLocalId, CountDir, &'a HirExpr, bool)> {
    let HirExprKind::Binary { op, lhs, rhs } = &cond.kind else {
        return None;
    };
    if let HirExprKind::Local(id) = &lhs.kind
        && mutated.contains(id)
        && !expr_mentions_any(rhs, mutated)
    {
        return match op {
            BinaryOp::Lt => Some((*id, CountDir::Up, rhs, false)),
            BinaryOp::Le => Some((*id, CountDir::Up, rhs, true)),
            BinaryOp::Gt => Some((*id, CountDir::Down, rhs, false)),
            BinaryOp::Ge => Some((*id, CountDir::Down, rhs, true)),
            _ => None,
        };
    }
    if let HirExprKind::Local(id) = &rhs.kind
        && mutated.contains(id)
        && !expr_mentions_any(lhs, mutated)
    {
        return match op {
            BinaryOp::Gt => Some((*id, CountDir::Up, lhs, false)),
            BinaryOp::Ge => Some((*id, CountDir::Up, lhs, true)),
            BinaryOp::Lt => Some((*id, CountDir::Down, lhs, false)),
            BinaryOp::Le => Some((*id, CountDir::Down, lhs, true)),
            _ => None,
        };
    }
    None
}

fn eval_invariant_int_term(
    expr: &HirExpr,
    mutated: &HashSet<HirLocalId>,
    pre_syms: &HashMap<HirLocalId, SymTerm>,
) -> Option<SymTerm> {
    if expr_mentions_any(expr, mutated) {
        return None;
    }
    match &expr.kind {
        HirExprKind::Int(n) => Some(SymTerm::Int(i128::from(*n))),
        HirExprKind::Local(id) => pre_syms.get(id).cloned(),
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            expr: x,
        } => Some(SymTerm::neg(eval_invariant_int_term(x, mutated, pre_syms)?)),
        HirExprKind::Binary { op, lhs, rhs } => {
            let a = eval_invariant_int_term(lhs, mutated, pre_syms)?;
            let b = eval_invariant_int_term(rhs, mutated, pre_syms)?;
            match op {
                BinaryOp::Add => Some(SymTerm::add(a, b)),
                BinaryOp::Sub => Some(SymTerm::sub(a, b)),
                BinaryOp::Mul => Some(SymTerm::mul(a, b)),
                _ => None,
            }
        }
        HirExprKind::CallBuiltin {
            builtin: BuiltinCall::Len,
            args,
        } if args.len() == 1 => {
            let base = eval_invariant_obj_term(&args[0], mutated, pre_syms)?;
            Some(SymTerm::Len(Rc::new(base)))
        }
        HirExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } if method == "len" && args.is_empty() => {
            let base = eval_invariant_obj_term(receiver, mutated, pre_syms)?;
            Some(SymTerm::Len(Rc::new(base)))
        }
        HirExprKind::Field { base, field } => {
            let b = eval_invariant_obj_term(base, mutated, pre_syms)?;
            Some(SymTerm::Field(Rc::new(b), field.clone()))
        }
        _ => None,
    }
}

fn eval_invariant_obj_term(
    expr: &HirExpr,
    mutated: &HashSet<HirLocalId>,
    pre_syms: &HashMap<HirLocalId, SymTerm>,
) -> Option<SymTerm> {
    if expr_mentions_any(expr, mutated) {
        return None;
    }
    match &expr.kind {
        HirExprKind::Local(id) => pre_syms.get(id).cloned(),
        HirExprKind::Str(s) => Some(SymTerm::Str(s.as_str().into())),
        HirExprKind::Field { base, field } => {
            let b = eval_invariant_obj_term(base, mutated, pre_syms)?;
            Some(SymTerm::Field(Rc::new(b), field.clone()))
        }
        _ => None,
    }
}

/// ブロック内の全非 `return` 実行経路での `idx_id` のステップ増分を返す。
/// - `None`: 解析不能または経路間で増分が不一致
/// - `Some(None)`: 当該ブロックの全経路が `return` で関数脱出
/// - `Some(Some(k))`: 全非脱出経路でちょうど `+k` 変化
fn idx_step_in_block(idx_id: HirLocalId, b: &HirBlock) -> Option<Option<i128>> {
    let mut acc: i128 = 0;
    for s in &b.stmts {
        match s {
            HirStmt::Return { .. } => return Some(None),
            HirStmt::Break { .. } | HirStmt::Continue { .. } | HirStmt::While { .. } => {
                if stmt_assigns_local(s, idx_id) {
                    return None;
                }
            }
            HirStmt::Assign { target, value, .. } if *target == idx_id => {
                if expr_assigns_any_via_block(value, idx_id) {
                    return None;
                }
                let step = parse_self_linear_step(idx_id, value)?;
                acc = acc.checked_add(step)?;
            }
            HirStmt::Let { init: e, .. }
            | HirStmt::LetPat { init: e, .. }
            | HirStmt::Assign { value: e, .. }
            | HirStmt::Expr(e) => match idx_step_in_expr(idx_id, e)? {
                None => return Some(None),
                Some(d) => acc = acc.checked_add(d)?,
            },
        }
    }
    if let Some(t) = &b.tail {
        match idx_step_in_expr(idx_id, t)? {
            None => return Some(None),
            Some(d) => acc = acc.checked_add(d)?,
        }
    }
    Some(Some(acc))
}

fn idx_step_in_expr(idx_id: HirLocalId, e: &HirExpr) -> Option<Option<i128>> {
    match &e.kind {
        HirExprKind::Block(b) => idx_step_in_block(idx_id, b),
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            if expr_assigns_any_via_block(cond, idx_id) {
                return None;
            }
            let t = idx_step_in_block(idx_id, then_branch)?;
            let el = match else_branch {
                Some(eb) => idx_step_in_expr(idx_id, eb)?,
                None => Some(0),
            };
            match (t, el) {
                (None, x) | (x, None) => Some(x),
                (Some(a), Some(b)) if a == b => Some(Some(a)),
                _ => None,
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            if expr_assigns_any_via_block(scrutinee, idx_id) {
                return None;
            }
            let mut joined: Option<i128> = None;
            let mut any_live = false;
            for arm in arms {
                if let Some(d) = idx_step_in_expr(idx_id, &arm.body)? {
                    any_live = true;
                    match joined {
                        None => joined = Some(d),
                        Some(prev) if prev == d => {}
                        _ => return None,
                    }
                }
            }
            Some(if any_live { joined } else { None })
        }
        _ => {
            if expr_assigns_any_via_block(e, idx_id) {
                None
            } else {
                Some(Some(0))
            }
        }
    }
}

fn parse_self_linear_step(idx_id: HirLocalId, rhs: &HirExpr) -> Option<i128> {
    let HirExprKind::Binary { op, lhs, rhs } = &rhs.kind else {
        return None;
    };
    match (op, &lhs.kind, &rhs.kind) {
        (BinaryOp::Add, HirExprKind::Local(id), HirExprKind::Int(k)) if *id == idx_id => {
            Some(i128::from(*k))
        }
        (BinaryOp::Add, HirExprKind::Int(k), HirExprKind::Local(id)) if *id == idx_id => {
            Some(i128::from(*k))
        }
        (BinaryOp::Sub, HirExprKind::Local(id), HirExprKind::Int(k)) if *id == idx_id => {
            Some(-i128::from(*k))
        }
        _ => None,
    }
}

fn is_monotonic_step_only_local(idx_id: HirLocalId, dir: CountDir, b: &HirBlock) -> bool {
    fn check_stmt(idx_id: HirLocalId, dir: CountDir, s: &HirStmt) -> bool {
        match s {
            HirStmt::Assign { target, value, .. } if *target == idx_id => {
                if expr_assigns_any_via_block(value, idx_id) {
                    return false;
                }
                match (dir, parse_self_linear_step(idx_id, value)) {
                    (CountDir::Up, Some(k)) => k >= 0,
                    (CountDir::Down, Some(k)) => k <= 0,
                    _ => false,
                }
            }
            HirStmt::While { cond, body, .. } => {
                !expr_assigns_any_via_block(cond, idx_id)
                    && is_monotonic_step_only_local(idx_id, dir, body)
            }
            HirStmt::Let { init: e, .. }
            | HirStmt::LetPat { init: e, .. }
            | HirStmt::Assign { value: e, .. }
            | HirStmt::Return { value: Some(e), .. }
            | HirStmt::Expr(e) => check_expr(idx_id, dir, e),
            HirStmt::Break { .. }
            | HirStmt::Continue { .. }
            | HirStmt::Return { value: None, .. } => true,
        }
    }
    fn check_expr(idx_id: HirLocalId, dir: CountDir, e: &HirExpr) -> bool {
        match &e.kind {
            HirExprKind::Block(b) => is_monotonic_step_only_local(idx_id, dir, b),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                check_expr(idx_id, dir, cond)
                    && is_monotonic_step_only_local(idx_id, dir, then_branch)
                    && else_branch
                        .as_deref()
                        .is_none_or(|eb| check_expr(idx_id, dir, eb))
            }
            HirExprKind::Match { scrutinee, arms } => {
                check_expr(idx_id, dir, scrutinee)
                    && arms.iter().all(|a| check_expr(idx_id, dir, &a.body))
            }
            _ => !expr_assigns_any_via_block(e, idx_id),
        }
    }
    b.stmts.iter().all(|s| check_stmt(idx_id, dir, s))
        && b.tail.as_deref().is_none_or(|t| check_expr(idx_id, dir, t))
}

/// ブロック内の全非 `return` 実行経路での `Vec` 局所変数 `vid` の要素追加数区間 `[lo, hi]` を返す。
fn vec_delta_in_block(vid: HirLocalId, b: &HirBlock) -> Option<Option<(i128, i128)>> {
    let mut lo: i128 = 0;
    let mut hi: i128 = 0;
    for s in &b.stmts {
        match s {
            HirStmt::Return { .. } => return Some(None),
            HirStmt::Break { .. } | HirStmt::Continue { .. } => return None,
            HirStmt::While { .. } => {
                if stmt_assigns_local(s, vid) {
                    return None;
                }
            }
            HirStmt::Assign { target, value, .. } if *target == vid => {
                if expr_assigns_any_via_block(value, vid) {
                    return None;
                }
                let d = single_vec_assign_delta(vid, value)?;
                lo = lo.checked_add(d)?;
                hi = hi.checked_add(d)?;
            }
            HirStmt::Let { init: e, .. }
            | HirStmt::LetPat { init: e, .. }
            | HirStmt::Assign { value: e, .. }
            | HirStmt::Expr(e) => match vec_delta_in_expr(vid, e)? {
                None => return Some(None),
                Some((dlo, dhi)) => {
                    lo = lo.checked_add(dlo)?;
                    hi = hi.checked_add(dhi)?;
                }
            },
        }
    }
    if let Some(t) = &b.tail {
        match vec_delta_in_expr(vid, t)? {
            None => return Some(None),
            Some((dlo, dhi)) => {
                lo = lo.checked_add(dlo)?;
                hi = hi.checked_add(dhi)?;
            }
        }
    }
    Some(Some((lo, hi)))
}

fn vec_delta_in_expr(vid: HirLocalId, e: &HirExpr) -> Option<Option<(i128, i128)>> {
    match &e.kind {
        HirExprKind::Block(b) => vec_delta_in_block(vid, b),
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            if expr_assigns_any_via_block(cond, vid) {
                return None;
            }
            let t = vec_delta_in_block(vid, then_branch)?;
            let el = match else_branch {
                Some(eb) => vec_delta_in_expr(vid, eb)?,
                None => Some((0, 0)),
            };
            match (t, el) {
                (None, x) | (x, None) => Some(x),
                (Some((l1, h1)), Some((l2, h2))) => Some(Some((l1.min(l2), h1.max(h2)))),
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            if expr_assigns_any_via_block(scrutinee, vid) {
                return None;
            }
            let mut joined: Option<(i128, i128)> = None;
            for arm in arms {
                if let Some((l, h)) = vec_delta_in_expr(vid, &arm.body)? {
                    joined = Some(match joined {
                        None => (l, h),
                        Some((pl, ph)) => (pl.min(l), ph.max(h)),
                    });
                }
            }
            Some(joined)
        }
        _ => {
            if expr_assigns_any_via_block(e, vid) {
                None
            } else {
                Some(Some((0, 0)))
            }
        }
    }
}

fn single_vec_assign_delta(vid: HirLocalId, rhs: &HirExpr) -> Option<i128> {
    match &rhs.kind {
        HirExprKind::Local(id) if *id == vid => Some(0),
        HirExprKind::CallBuiltin {
            builtin: BuiltinCall::Push,
            args,
        } if args.len() == 2 && matches!(&args[0].kind, HirExprKind::Local(id) if *id == vid) => {
            Some(1)
        }
        HirExprKind::CallBuiltin {
            builtin: BuiltinCall::SetAt,
            args,
        } if args.len() == 3 && matches!(&args[0].kind, HirExprKind::Local(id) if *id == vid) => {
            Some(0)
        }
        HirExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } if matches!(&receiver.kind, HirExprKind::Local(id) if *id == vid) => {
            match (method.as_str(), args.len()) {
                ("push", 1) => Some(1),
                ("set_at", 2) => Some(0),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_monotonic_non_shrinking_vec(vid: HirLocalId, b: &HirBlock) -> bool {
    fn check_stmt(vid: HirLocalId, s: &HirStmt) -> bool {
        match s {
            HirStmt::Assign { target, value, .. } if *target == vid => {
                !expr_assigns_any_via_block(value, vid)
                    && single_vec_assign_delta(vid, value).is_some_and(|d| d >= 0)
            }
            HirStmt::While { cond, body, .. } => {
                !expr_assigns_any_via_block(cond, vid) && is_monotonic_non_shrinking_vec(vid, body)
            }
            HirStmt::Let { init: e, .. }
            | HirStmt::LetPat { init: e, .. }
            | HirStmt::Assign { value: e, .. }
            | HirStmt::Return { value: Some(e), .. }
            | HirStmt::Expr(e) => check_expr(vid, e),
            HirStmt::Break { .. }
            | HirStmt::Continue { .. }
            | HirStmt::Return { value: None, .. } => true,
        }
    }
    fn check_expr(vid: HirLocalId, e: &HirExpr) -> bool {
        match &e.kind {
            HirExprKind::Block(b) => is_monotonic_non_shrinking_vec(vid, b),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                check_expr(vid, cond)
                    && is_monotonic_non_shrinking_vec(vid, then_branch)
                    && else_branch.as_deref().is_none_or(|eb| check_expr(vid, eb))
            }
            HirExprKind::Match { scrutinee, arms } => {
                check_expr(vid, scrutinee) && arms.iter().all(|a| check_expr(vid, &a.body))
            }
            _ => !expr_assigns_any_via_block(e, vid),
        }
    }
    b.stmts.iter().all(|s| check_stmt(vid, s))
        && b.tail.as_deref().is_none_or(|t| check_expr(vid, t))
}

fn block_has_break_or_continue(b: &HirBlock) -> bool {
    fn in_expr(e: &HirExpr) -> bool {
        match &e.kind {
            HirExprKind::Block(b) | HirExprKind::TryBlock(b) => block_has_break_or_continue(b),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                in_expr(cond)
                    || block_has_break_or_continue(then_branch)
                    || else_branch.as_deref().is_some_and(in_expr)
            }
            HirExprKind::Match { scrutinee, arms } => {
                in_expr(scrutinee) || arms.iter().any(|a| in_expr(&a.body))
            }
            _ => false,
        }
    }
    for s in &b.stmts {
        match s {
            HirStmt::Break { .. } | HirStmt::Continue { .. } => return true,
            HirStmt::While { .. } => {}
            HirStmt::Let { init: e, .. }
            | HirStmt::LetPat { init: e, .. }
            | HirStmt::Assign { value: e, .. }
            | HirStmt::Return { value: Some(e), .. }
            | HirStmt::Expr(e) => {
                if in_expr(e) {
                    return true;
                }
            }
            HirStmt::Return { value: None, .. } => {}
        }
    }
    b.tail.as_deref().is_some_and(in_expr)
}

fn stmt_assigns_local(s: &HirStmt, id: HirLocalId) -> bool {
    let mut set = HashSet::new();
    match s {
        HirStmt::Assign { target, value, .. } => {
            if *target == id {
                return true;
            }
            crate::effects::collect_mutated_locals_expr(value, &mut set);
        }
        HirStmt::While { cond, body, .. } => {
            crate::effects::collect_mutated_locals_expr(cond, &mut set);
            set.extend(crate::effects::collect_mutated_locals_block(body));
        }
        HirStmt::Let { init: e, .. }
        | HirStmt::LetPat { init: e, .. }
        | HirStmt::Return { value: Some(e), .. }
        | HirStmt::Expr(e) => {
            crate::effects::collect_mutated_locals_expr(e, &mut set);
        }
        _ => {}
    }
    set.contains(&id)
}

fn expr_assigns_any_via_block(e: &HirExpr, id: HirLocalId) -> bool {
    let mut set = HashSet::new();
    crate::effects::collect_mutated_locals_expr(e, &mut set);
    set.contains(&id)
}

fn expr_mentions_local(e: &HirExpr, target: HirLocalId) -> bool {
    let mut singleton = HashSet::new();
    singleton.insert(target);
    expr_mentions_any(e, &singleton)
}

fn expr_mentions_any(e: &HirExpr, targets: &HashSet<HirLocalId>) -> bool {
    match &e.kind {
        HirExprKind::Local(id) => targets.contains(id),
        HirExprKind::Unary { expr: x, .. }
        | HirExprKind::Field { base: x, .. }
        | HirExprKind::Exit(x) => expr_mentions_any(x, targets),
        HirExprKind::Propagate { expr: x, err_map } => {
            expr_mentions_any(x, targets)
                || err_map
                    .as_ref()
                    .is_some_and(|m| block_mentions_any(&m.body, targets))
        }
        HirExprKind::TryBlock(b) | HirExprKind::Block(b) | HirExprKind::Lambda { body: b, .. } => {
            block_mentions_any(b, targets)
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => expr_mentions_any(lhs, targets) || expr_mentions_any(rhs, targets),
        HirExprKind::Array(xs)
        | HirExprKind::EnumLit { fields: xs, .. }
        | HirExprKind::CallFn { args: xs, .. }
        | HirExprKind::CallBuiltin { args: xs, .. }
        | HirExprKind::CallEffect { args: xs, .. } => {
            xs.iter().any(|x| expr_mentions_any(x, targets))
        }
        HirExprKind::MethodCall { receiver, args, .. } => {
            expr_mentions_any(receiver, targets)
                || args.iter().any(|a| expr_mentions_any(a, targets))
        }
        HirExprKind::StructLit { fields, .. } => {
            fields.iter().any(|(_, f)| expr_mentions_any(f, targets))
        }
        HirExprKind::CallIndirect { callee, args } => {
            expr_mentions_any(callee, targets) || args.iter().any(|a| expr_mentions_any(a, targets))
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_mentions_any(cond, targets)
                || block_mentions_any(then_branch, targets)
                || else_branch
                    .as_deref()
                    .is_some_and(|eb| expr_mentions_any(eb, targets))
        }
        HirExprKind::Match { scrutinee, arms } => {
            expr_mentions_any(scrutinee, targets)
                || arms.iter().any(|a| expr_mentions_any(&a.body, targets))
        }
        HirExprKind::With { provisions, body } => {
            provisions
                .iter()
                .any(|p| p.arms.iter().any(|a| block_mentions_any(&a.body, targets)))
                || block_mentions_any(body, targets)
        }
        _ => false,
    }
}

fn block_mentions_any(b: &HirBlock, targets: &HashSet<HirLocalId>) -> bool {
    for s in &b.stmts {
        match s {
            HirStmt::Let { init: e, .. }
            | HirStmt::LetPat { init: e, .. }
            | HirStmt::Return { value: Some(e), .. }
            | HirStmt::Expr(e)
                if expr_mentions_any(e, targets) =>
            {
                return true;
            }
            HirStmt::Assign { target, value, .. }
                if targets.contains(target) || expr_mentions_any(value, targets) =>
            {
                return true;
            }
            HirStmt::While { cond, body, .. }
                if expr_mentions_any(cond, targets) || block_mentions_any(body, targets) =>
            {
                return true;
            }
            _ => {}
        }
    }
    b.tail
        .as_deref()
        .is_some_and(|t| expr_mentions_any(t, targets))
}
