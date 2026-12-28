//! 1-Walk Quick Optimizer のインライン候補抽出と閉路・純粋性検査。

use crate::opt::InlineCandidate;
use crate::opt_util::block_cost;
use crate::{Block, Expr, ExprKind, FnId, Function, LocalId, Stmt};
use std::collections::{HashMap, HashSet};

const MAX_CANDIDATE_COST: usize = 40;

pub(crate) fn collect_inline_candidates(functions: &[Function]) -> HashMap<FnId, InlineCandidate> {
    let fn_map: HashMap<FnId, &Function> = functions.iter().map(|f| (f.id, f)).collect();
    let mut preliminary: HashMap<FnId, (&Function, usize, Vec<FnId>)> = HashMap::new();

    for f in functions {
        if f.takes_ctx {
            continue;
        }
        let cost = block_cost(&f.body);
        if cost == 0 || cost > MAX_CANDIDATE_COST {
            continue;
        }
        let mut assigned = HashSet::new();
        let mut callees = Vec::new();
        if !is_inline_safe_block(&f.body, &mut assigned, &mut callees) {
            continue;
        }
        if f.params.iter().any(|p| assigned.contains(&p.id)) {
            continue;
        }
        preliminary.insert(f.id, (f, cost, callees));
    }

    let mut state: HashMap<FnId, u8> = HashMap::new();
    let mut out = HashMap::new();
    for (&fid, &(f, cost, _)) in &preliminary {
        if is_acyclic(fid, &fn_map, &preliminary, &mut state) {
            out.insert(
                fid,
                InlineCandidate {
                    params: f.params.clone(),
                    ret: f.ret.clone(),
                    body: f.body.clone(),
                    cost,
                },
            );
        }
    }
    out
}

fn is_acyclic(
    fid: FnId,
    fn_map: &HashMap<FnId, &Function>,
    prelim: &HashMap<FnId, (&Function, usize, Vec<FnId>)>,
    state: &mut HashMap<FnId, u8>,
) -> bool {
    match state.get(&fid).copied() {
        Some(1) => return false,
        Some(2) => return true,
        _ => {}
    }
    let Some((_, _, callees)) = prelim.get(&fid) else {
        return false;
    };
    state.insert(fid, 1);
    for &c in callees {
        if !fn_map.contains_key(&c) || !is_acyclic(c, fn_map, prelim, state) {
            state.insert(fid, 0);
            return false;
        }
    }
    state.insert(fid, 2);
    true
}

fn is_inline_safe_block(
    block: &Block,
    assigned: &mut HashSet<LocalId>,
    callees: &mut Vec<FnId>,
) -> bool {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { init, .. } => {
                if !is_inline_safe_expr(init, assigned, callees) {
                    return false;
                }
            }
            Stmt::Assign { target, value, .. } => {
                assigned.insert(*target);
                if !is_inline_safe_expr(value, assigned, callees) {
                    return false;
                }
            }
            Stmt::Expr(e) => {
                if !is_inline_safe_expr(e, assigned, callees) {
                    return false;
                }
            }
            Stmt::While { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Return { .. } => return false,
        }
    }
    block
        .tail
        .as_deref()
        .is_none_or(|t| is_inline_safe_expr(t, assigned, callees))
}

fn is_inline_safe_expr(
    expr: &Expr,
    assigned: &mut HashSet<LocalId>,
    callees: &mut Vec<FnId>,
) -> bool {
    match &expr.kind {
        ExprKind::Lit(_) | ExprKind::Local(_) => true,
        ExprKind::IntCast { expr: x, .. }
        | ExprKind::IntToFloat(x)
        | ExprKind::IntNeg { expr: x, .. }
        | ExprKind::IntBitNot(x)
        | ExprKind::IntU8Mask(x)
        | ExprKind::FloatNeg(x)
        | ExprKind::FloatAbs(x)
        | ExprKind::Not(x)
        | ExprKind::ToString(x)
        | ExprKind::StrChars(x)
        | ExprKind::StrCode(x)
        | ExprKind::StrCharFromCode { code: x, .. }
        | ExprKind::StrParseInt { s: x, .. }
        | ExprKind::StrParseFloat { s: x, .. }
        | ExprKind::StrToUtf8Bytes(x)
        | ExprKind::StrFromUtf8Bytes { bytes: x, .. }
        | ExprKind::FloatSqrt(x)
        | ExprKind::FloatFloor(x)
        | ExprKind::FloatCeil(x)
        | ExprKind::FloatRound(x)
        | ExprKind::VecLen(x)
        | ExprKind::StrLen(x)
        | ExprKind::FieldGet { base: x, .. } => is_inline_safe_expr(x, assigned, callees),
        ExprKind::IntBin { lhs: a, rhs: b, .. }
        | ExprKind::IntBitBin { lhs: a, rhs: b, .. }
        | ExprKind::FloatBin { lhs: a, rhs: b, .. }
        | ExprKind::IntPow { lhs: a, rhs: b, .. }
        | ExprKind::FloatPow { lhs: a, rhs: b }
        | ExprKind::IntCmp { lhs: a, rhs: b, .. }
        | ExprKind::FloatCmp { lhs: a, rhs: b, .. }
        | ExprKind::BoolEq { lhs: a, rhs: b, .. }
        | ExprKind::StrCmp { lhs: a, rhs: b, .. }
        | ExprKind::DeepEq { lhs: a, rhs: b, .. }
        | ExprKind::And(a, b)
        | ExprKind::Or(a, b)
        | ExprKind::StrConcat(a, b)
        | ExprKind::StrSplit { s: a, sep: b }
        | ExprKind::StrStartsWith { s: a, prefix: b }
        | ExprKind::StrEndsWith { s: a, suffix: b }
        | ExprKind::StrContains { s: a, needle: b }
        | ExprKind::StrIndexOf {
            s: a, needle: b, ..
        }
        | ExprKind::VecGet {
            vec: a, index: b, ..
        }
        | ExprKind::VecPush { vec: a, elem: b } => {
            is_inline_safe_expr(a, assigned, callees) && is_inline_safe_expr(b, assigned, callees)
        }
        ExprKind::StrSlice {
            s: a,
            start: b,
            end: c,
        }
        | ExprKind::VecSet {
            vec: a,
            index: b,
            elem: c,
            ..
        } => {
            is_inline_safe_expr(a, assigned, callees)
                && is_inline_safe_expr(b, assigned, callees)
                && is_inline_safe_expr(c, assigned, callees)
        }
        ExprKind::VecLit { elems: xs, .. }
        | ExprKind::StructLit { fields: xs, .. }
        | ExprKind::EnumLit { fields: xs, .. } => {
            xs.iter().all(|x| is_inline_safe_expr(x, assigned, callees))
        }
        ExprKind::CallDirect { callee, args } => {
            callees.push(*callee);
            args.iter()
                .all(|x| is_inline_safe_expr(x, assigned, callees))
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            is_inline_safe_expr(cond, assigned, callees)
                && is_inline_safe_block(then_branch, assigned, callees)
                && else_branch
                    .as_ref()
                    .is_none_or(|eb| is_inline_safe_block(eb, assigned, callees))
        }
        ExprKind::SwitchTag {
            scrutinee,
            arms,
            default,
            ..
        } => {
            is_inline_safe_expr(scrutinee, assigned, callees)
                && arms
                    .iter()
                    .all(|a| is_inline_safe_block(&a.body, assigned, callees))
                && default
                    .as_ref()
                    .is_none_or(|d| is_inline_safe_block(d, assigned, callees))
        }
        ExprKind::Block(b) => is_inline_safe_block(b, assigned, callees),
        ExprKind::RefNew(_)
        | ExprKind::RefGet(_)
        | ExprKind::RefSet { .. }
        | ExprKind::CallExtern { .. }
        | ExprKind::NativeSys { .. }
        | ExprKind::AsyncSleep(_)
        | ExprKind::AsyncYield
        | ExprKind::ParallelAll { .. }
        | ExprKind::ParallelJoin { .. }
        | ExprKind::Closure { .. }
        | ExprKind::CallIndirect { .. }
        | ExprKind::Perform { .. }
        | ExprKind::Handle { .. }
        | ExprKind::Exit { .. }
        | ExprKind::Panic(_) => false,
    }
}
