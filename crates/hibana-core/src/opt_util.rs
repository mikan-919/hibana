//! 1-Walk Quick Optimizer 用のノードコスト計算・局所変数 α 改名・未使用定数束縛除去ユーティリティ。

use crate::{Block, Expr, ExprKind, Function, LocalId, Stmt, TagArm};
use std::collections::{HashMap, HashSet};

pub(crate) fn block_cost(block: &Block) -> usize {
    let mut c = 0usize;
    for s in &block.stmts {
        c += match s {
            Stmt::Let { init: e, .. } | Stmt::Assign { value: e, .. } | Stmt::Expr(e) => {
                1 + expr_cost(e)
            }
            Stmt::While { cond, body, .. } => 2 + expr_cost(cond) + block_cost(body),
            Stmt::Return { value, .. } => 1 + value.as_ref().map_or(0, expr_cost),
            Stmt::Break { .. } | Stmt::Continue { .. } => 1,
        };
    }
    if let Some(t) = &block.tail {
        c += expr_cost(t);
    }
    c
}

fn expr_cost(expr: &Expr) -> usize {
    1 + match &expr.kind {
        ExprKind::Lit(_) | ExprKind::Local(_) | ExprKind::AsyncYield => 0,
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
        | ExprKind::RefNew(x)
        | ExprKind::RefGet(x)
        | ExprKind::VecLen(x)
        | ExprKind::StrLen(x)
        | ExprKind::FieldGet { base: x, .. }
        | ExprKind::AsyncSleep(x)
        | ExprKind::ParallelAll { jobs: x, .. }
        | ExprKind::Exit { value: x, .. }
        | ExprKind::Panic(x) => expr_cost(x),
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
        | ExprKind::RefSet { cell: a, value: b }
        | ExprKind::VecGet {
            vec: a, index: b, ..
        }
        | ExprKind::VecPush { vec: a, elem: b } => expr_cost(a) + expr_cost(b),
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
        }
        | ExprKind::ParallelJoin {
            left: a,
            right: b,
            combine: c,
        } => expr_cost(a) + expr_cost(b) + expr_cost(c),
        ExprKind::VecLit { elems: xs, .. }
        | ExprKind::StructLit { fields: xs, .. }
        | ExprKind::EnumLit { fields: xs, .. }
        | ExprKind::CallDirect { args: xs, .. }
        | ExprKind::CallExtern { args: xs, .. }
        | ExprKind::Perform { args: xs, .. }
        | ExprKind::NativeSys { args: xs, .. } => xs.iter().map(expr_cost).sum(),
        ExprKind::CallIndirect { callee, args } => {
            expr_cost(callee) + args.iter().map(expr_cost).sum::<usize>()
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => expr_cost(cond) + block_cost(then_branch) + else_branch.as_ref().map_or(0, block_cost),
        ExprKind::SwitchTag {
            scrutinee,
            arms,
            default,
            ..
        } => {
            expr_cost(scrutinee)
                + arms.iter().map(|a| block_cost(&a.body)).sum::<usize>()
                + default.as_ref().map_or(0, block_cost)
        }
        ExprKind::Block(b) => block_cost(b),
        ExprKind::Closure { captures, body, .. } => {
            captures
                .iter()
                .map(|(_, _, _, e)| expr_cost(e))
                .sum::<usize>()
                + block_cost(body)
        }
        ExprKind::Handle { arms, body, .. } => {
            arms.iter()
                .map(|a| {
                    a.captures
                        .iter()
                        .map(|(_, _, _, e)| expr_cost(e))
                        .sum::<usize>()
                        + block_cost(&a.body)
                })
                .sum::<usize>()
                + block_cost(body)
        }
    }
}

pub(crate) fn max_local_in_fn(func: &Function) -> u32 {
    let mut m = 0u32;
    for p in &func.params {
        m = m.max(p.id.0);
    }
    max_local_in_block(&func.body, &mut m);
    m
}

fn max_local_in_block(block: &Block, m: &mut u32) {
    for s in &block.stmts {
        match s {
            Stmt::Let { id, init, .. } => {
                *m = (*m).max(id.0);
                max_local_in_expr(init, m);
            }
            Stmt::Assign { target, value, .. } => {
                *m = (*m).max(target.0);
                max_local_in_expr(value, m);
            }
            Stmt::While { cond, body, .. } => {
                max_local_in_expr(cond, m);
                max_local_in_block(body, m);
            }
            Stmt::Return { value: Some(e), .. } | Stmt::Expr(e) => max_local_in_expr(e, m),
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }
    if let Some(t) = &block.tail {
        max_local_in_expr(t, m);
    }
}

fn max_local_in_expr(expr: &Expr, m: &mut u32) {
    match &expr.kind {
        ExprKind::Local(id) => *m = (*m).max(id.0),
        ExprKind::Lit(_) | ExprKind::AsyncYield => {}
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
        | ExprKind::RefNew(x)
        | ExprKind::RefGet(x)
        | ExprKind::VecLen(x)
        | ExprKind::StrLen(x)
        | ExprKind::FieldGet { base: x, .. }
        | ExprKind::AsyncSleep(x)
        | ExprKind::ParallelAll { jobs: x, .. }
        | ExprKind::Exit { value: x, .. }
        | ExprKind::Panic(x) => max_local_in_expr(x, m),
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
        | ExprKind::RefSet { cell: a, value: b }
        | ExprKind::VecGet {
            vec: a, index: b, ..
        }
        | ExprKind::VecPush { vec: a, elem: b } => {
            max_local_in_expr(a, m);
            max_local_in_expr(b, m);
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
        }
        | ExprKind::ParallelJoin {
            left: a,
            right: b,
            combine: c,
        } => {
            max_local_in_expr(a, m);
            max_local_in_expr(b, m);
            max_local_in_expr(c, m);
        }
        ExprKind::VecLit { elems: xs, .. }
        | ExprKind::StructLit { fields: xs, .. }
        | ExprKind::EnumLit { fields: xs, .. }
        | ExprKind::CallDirect { args: xs, .. }
        | ExprKind::CallExtern { args: xs, .. }
        | ExprKind::Perform { args: xs, .. }
        | ExprKind::NativeSys { args: xs, .. } => {
            for x in xs {
                max_local_in_expr(x, m);
            }
        }
        ExprKind::CallIndirect { callee, args } => {
            max_local_in_expr(callee, m);
            for a in args {
                max_local_in_expr(a, m);
            }
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            max_local_in_expr(cond, m);
            max_local_in_block(then_branch, m);
            if let Some(e) = else_branch {
                max_local_in_block(e, m);
            }
        }
        ExprKind::SwitchTag {
            scrutinee,
            arms,
            default,
            ..
        } => {
            max_local_in_expr(scrutinee, m);
            for a in arms {
                for (b, _) in &a.bindings {
                    if let Some(id) = b {
                        *m = (*m).max(id.0);
                    }
                }
                max_local_in_block(&a.body, m);
            }
            if let Some(d) = default {
                max_local_in_block(d, m);
            }
        }
        ExprKind::Block(b) => max_local_in_block(b, m),
        ExprKind::Closure {
            captures,
            params,
            body,
            ..
        } => {
            for (id, _, _, e) in captures {
                *m = (*m).max(id.0);
                max_local_in_expr(e, m);
            }
            for p in params {
                *m = (*m).max(p.id.0);
            }
            max_local_in_block(body, m);
        }
        ExprKind::Handle { arms, body, .. } => {
            for arm in arms {
                for (id, _, _, e) in &arm.captures {
                    *m = (*m).max(id.0);
                    max_local_in_expr(e, m);
                }
                for p in &arm.params {
                    *m = (*m).max(p.id.0);
                }
                max_local_in_block(&arm.body, m);
            }
            max_local_in_block(body, m);
        }
    }
}

pub(crate) fn rename_block_locals(
    block: &Block,
    map: &mut HashMap<LocalId, LocalId>,
    alloc: &mut dyn FnMut() -> LocalId,
) -> Block {
    let mut stmts = Vec::with_capacity(block.stmts.len());
    for s in &block.stmts {
        match s {
            Stmt::Let {
                id,
                name,
                mutable,
                rep,
                init,
                span,
            } => {
                let init_r = rename_expr_locals(init, map, alloc);
                let new_id = alloc();
                map.insert(*id, new_id);
                stmts.push(Stmt::Let {
                    id: new_id,
                    name: name.clone(),
                    mutable: *mutable,
                    rep: rep.clone(),
                    init: init_r,
                    span: *span,
                });
            }
            Stmt::Assign {
                target,
                value,
                span,
            } => {
                let v = rename_expr_locals(value, map, alloc);
                let t = map.get(target).copied().unwrap_or(*target);
                stmts.push(Stmt::Assign {
                    target: t,
                    value: v,
                    span: *span,
                });
            }
            Stmt::Expr(e) => stmts.push(Stmt::Expr(rename_expr_locals(e, map, alloc))),
            _ => unreachable!("inlineable block only contains Let/Assign/Expr"),
        }
    }
    let tail = block
        .tail
        .as_ref()
        .map(|t| Box::new(rename_expr_locals(t, map, alloc)));
    Block {
        stmts,
        tail,
        rep: block.rep.clone(),
    }
}

fn rename_expr_locals(
    expr: &Expr,
    map: &mut HashMap<LocalId, LocalId>,
    alloc: &mut dyn FnMut() -> LocalId,
) -> Expr {
    let k = match &expr.kind {
        ExprKind::Lit(l) => ExprKind::Lit(l.clone()),
        ExprKind::Local(id) => ExprKind::Local(map.get(id).copied().unwrap_or(*id)),
        ExprKind::IntCast {
            expr: x,
            from,
            to,
            mode,
        } => ExprKind::IntCast {
            expr: Box::new(rename_expr_locals(x, map, alloc)),
            from: *from,
            to: *to,
            mode: *mode,
        },
        ExprKind::IntNeg { expr: x, mode } => ExprKind::IntNeg {
            expr: Box::new(rename_expr_locals(x, map, alloc)),
            mode: *mode,
        },
        ExprKind::FloatNeg(x) => ExprKind::FloatNeg(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::Not(x) => ExprKind::Not(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::IntBitNot(x) => ExprKind::IntBitNot(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::IntU8Mask(x) => ExprKind::IntU8Mask(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::IntBitBin { op, lhs, rhs } => ExprKind::IntBitBin {
            op: *op,
            lhs: Box::new(rename_expr_locals(lhs, map, alloc)),
            rhs: Box::new(rename_expr_locals(rhs, map, alloc)),
        },
        ExprKind::IntBin {
            op,
            lhs,
            rhs,
            operand_rep,
            mode,
        } => ExprKind::IntBin {
            op: *op,
            lhs: Box::new(rename_expr_locals(lhs, map, alloc)),
            rhs: Box::new(rename_expr_locals(rhs, map, alloc)),
            operand_rep: *operand_rep,
            mode: *mode,
        },
        ExprKind::FloatBin { op, lhs, rhs } => ExprKind::FloatBin {
            op: *op,
            lhs: Box::new(rename_expr_locals(lhs, map, alloc)),
            rhs: Box::new(rename_expr_locals(rhs, map, alloc)),
        },
        ExprKind::IntPow {
            lhs,
            rhs,
            operand_rep,
            mode,
        } => ExprKind::IntPow {
            lhs: Box::new(rename_expr_locals(lhs, map, alloc)),
            rhs: Box::new(rename_expr_locals(rhs, map, alloc)),
            operand_rep: *operand_rep,
            mode: *mode,
        },
        ExprKind::FloatPow { lhs, rhs } => ExprKind::FloatPow {
            lhs: Box::new(rename_expr_locals(lhs, map, alloc)),
            rhs: Box::new(rename_expr_locals(rhs, map, alloc)),
        },
        ExprKind::IntCmp {
            op,
            lhs,
            rhs,
            operand_rep,
        } => ExprKind::IntCmp {
            op: *op,
            lhs: Box::new(rename_expr_locals(lhs, map, alloc)),
            rhs: Box::new(rename_expr_locals(rhs, map, alloc)),
            operand_rep: *operand_rep,
        },
        ExprKind::FloatCmp { op, lhs, rhs } => ExprKind::FloatCmp {
            op: *op,
            lhs: Box::new(rename_expr_locals(lhs, map, alloc)),
            rhs: Box::new(rename_expr_locals(rhs, map, alloc)),
        },
        ExprKind::BoolEq { eq, lhs, rhs } => ExprKind::BoolEq {
            eq: *eq,
            lhs: Box::new(rename_expr_locals(lhs, map, alloc)),
            rhs: Box::new(rename_expr_locals(rhs, map, alloc)),
        },
        ExprKind::StrCmp { op, lhs, rhs } => ExprKind::StrCmp {
            op: *op,
            lhs: Box::new(rename_expr_locals(lhs, map, alloc)),
            rhs: Box::new(rename_expr_locals(rhs, map, alloc)),
        },
        ExprKind::DeepEq { eq, lhs, rhs } => ExprKind::DeepEq {
            eq: *eq,
            lhs: Box::new(rename_expr_locals(lhs, map, alloc)),
            rhs: Box::new(rename_expr_locals(rhs, map, alloc)),
        },
        ExprKind::And(a, b) => ExprKind::And(
            Box::new(rename_expr_locals(a, map, alloc)),
            Box::new(rename_expr_locals(b, map, alloc)),
        ),
        ExprKind::Or(a, b) => ExprKind::Or(
            Box::new(rename_expr_locals(a, map, alloc)),
            Box::new(rename_expr_locals(b, map, alloc)),
        ),
        ExprKind::StrConcat(a, b) => ExprKind::StrConcat(
            Box::new(rename_expr_locals(a, map, alloc)),
            Box::new(rename_expr_locals(b, map, alloc)),
        ),
        ExprKind::ToString(x) => ExprKind::ToString(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::StrSplit { s, sep } => ExprKind::StrSplit {
            s: Box::new(rename_expr_locals(s, map, alloc)),
            sep: Box::new(rename_expr_locals(sep, map, alloc)),
        },
        ExprKind::StrSlice { s, start, end } => ExprKind::StrSlice {
            s: Box::new(rename_expr_locals(s, map, alloc)),
            start: Box::new(rename_expr_locals(start, map, alloc)),
            end: Box::new(rename_expr_locals(end, map, alloc)),
        },
        ExprKind::StrStartsWith { s, prefix } => ExprKind::StrStartsWith {
            s: Box::new(rename_expr_locals(s, map, alloc)),
            prefix: Box::new(rename_expr_locals(prefix, map, alloc)),
        },
        ExprKind::StrEndsWith { s, suffix } => ExprKind::StrEndsWith {
            s: Box::new(rename_expr_locals(s, map, alloc)),
            suffix: Box::new(rename_expr_locals(suffix, map, alloc)),
        },
        ExprKind::StrContains { s, needle } => ExprKind::StrContains {
            s: Box::new(rename_expr_locals(s, map, alloc)),
            needle: Box::new(rename_expr_locals(needle, map, alloc)),
        },
        ExprKind::StrIndexOf {
            s,
            needle,
            option_enum_id,
        } => ExprKind::StrIndexOf {
            s: Box::new(rename_expr_locals(s, map, alloc)),
            needle: Box::new(rename_expr_locals(needle, map, alloc)),
            option_enum_id: *option_enum_id,
        },
        ExprKind::StrChars(x) => ExprKind::StrChars(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::StrCode(x) => ExprKind::StrCode(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::StrCharFromCode {
            code,
            result_enum_id,
        } => ExprKind::StrCharFromCode {
            code: Box::new(rename_expr_locals(code, map, alloc)),
            result_enum_id: *result_enum_id,
        },
        ExprKind::StrParseInt { s, result_enum_id } => ExprKind::StrParseInt {
            s: Box::new(rename_expr_locals(s, map, alloc)),
            result_enum_id: *result_enum_id,
        },
        ExprKind::StrParseFloat { s, result_enum_id } => ExprKind::StrParseFloat {
            s: Box::new(rename_expr_locals(s, map, alloc)),
            result_enum_id: *result_enum_id,
        },
        ExprKind::StrToUtf8Bytes(x) => {
            ExprKind::StrToUtf8Bytes(Box::new(rename_expr_locals(x, map, alloc)))
        }
        ExprKind::StrFromUtf8Bytes {
            bytes,
            result_enum_id,
        } => ExprKind::StrFromUtf8Bytes {
            bytes: Box::new(rename_expr_locals(bytes, map, alloc)),
            result_enum_id: *result_enum_id,
        },
        ExprKind::IntToFloat(x) => {
            ExprKind::IntToFloat(Box::new(rename_expr_locals(x, map, alloc)))
        }
        ExprKind::FloatAbs(x) => ExprKind::FloatAbs(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::FloatSqrt(x) => ExprKind::FloatSqrt(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::FloatFloor(x) => {
            ExprKind::FloatFloor(Box::new(rename_expr_locals(x, map, alloc)))
        }
        ExprKind::FloatCeil(x) => ExprKind::FloatCeil(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::FloatRound(x) => {
            ExprKind::FloatRound(Box::new(rename_expr_locals(x, map, alloc)))
        }
        ExprKind::VecLit { elem_rep, elems } => ExprKind::VecLit {
            elem_rep: elem_rep.clone(),
            elems: elems
                .iter()
                .map(|e| rename_expr_locals(e, map, alloc))
                .collect(),
        },
        ExprKind::VecLen(x) => ExprKind::VecLen(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::StrLen(x) => ExprKind::StrLen(Box::new(rename_expr_locals(x, map, alloc))),
        ExprKind::VecGet {
            vec,
            index,
            proven_in_bounds,
        } => ExprKind::VecGet {
            vec: Box::new(rename_expr_locals(vec, map, alloc)),
            index: Box::new(rename_expr_locals(index, map, alloc)),
            proven_in_bounds: *proven_in_bounds,
        },
        ExprKind::VecPush { vec, elem } => ExprKind::VecPush {
            vec: Box::new(rename_expr_locals(vec, map, alloc)),
            elem: Box::new(rename_expr_locals(elem, map, alloc)),
        },
        ExprKind::VecSet {
            vec,
            index,
            elem,
            proven_in_bounds,
        } => ExprKind::VecSet {
            vec: Box::new(rename_expr_locals(vec, map, alloc)),
            index: Box::new(rename_expr_locals(index, map, alloc)),
            elem: Box::new(rename_expr_locals(elem, map, alloc)),
            proven_in_bounds: *proven_in_bounds,
        },
        ExprKind::StructLit { struct_id, fields } => ExprKind::StructLit {
            struct_id: *struct_id,
            fields: fields
                .iter()
                .map(|e| rename_expr_locals(e, map, alloc))
                .collect(),
        },
        ExprKind::FieldGet {
            base,
            struct_id,
            field_index,
        } => ExprKind::FieldGet {
            base: Box::new(rename_expr_locals(base, map, alloc)),
            struct_id: *struct_id,
            field_index: *field_index,
        },
        ExprKind::EnumLit {
            enum_id,
            variant_index,
            fields,
        } => ExprKind::EnumLit {
            enum_id: *enum_id,
            variant_index: *variant_index,
            fields: fields
                .iter()
                .map(|e| rename_expr_locals(e, map, alloc))
                .collect(),
        },
        ExprKind::CallDirect { callee, args } => ExprKind::CallDirect {
            callee: *callee,
            args: args
                .iter()
                .map(|e| rename_expr_locals(e, map, alloc))
                .collect(),
        },
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => ExprKind::If {
            cond: Box::new(rename_expr_locals(cond, map, alloc)),
            then_branch: rename_block_locals(then_branch, map, alloc),
            else_branch: else_branch
                .as_ref()
                .map(|eb| rename_block_locals(eb, map, alloc)),
        },
        ExprKind::SwitchTag {
            scrutinee,
            enum_id,
            arms,
            default,
        } => {
            let sc = Box::new(rename_expr_locals(scrutinee, map, alloc));
            let new_arms = arms
                .iter()
                .map(|a| {
                    let mut bindings = Vec::with_capacity(a.bindings.len());
                    for (bopt, brep) in &a.bindings {
                        let nb = bopt.map(|bid| {
                            let fresh = alloc();
                            map.insert(bid, fresh);
                            fresh
                        });
                        bindings.push((nb, brep.clone()));
                    }
                    TagArm {
                        variant_index: a.variant_index,
                        bindings,
                        body: rename_block_locals(&a.body, map, alloc),
                    }
                })
                .collect();
            ExprKind::SwitchTag {
                scrutinee: sc,
                enum_id: *enum_id,
                arms: new_arms,
                default: default.as_ref().map(|d| rename_block_locals(d, map, alloc)),
            }
        }
        ExprKind::Block(b) => ExprKind::Block(rename_block_locals(b, map, alloc)),
        _ => unreachable!("non-inlineable node in rename_expr_locals"),
    };
    Expr::new(k, expr.rep.clone(), expr.span)
}

pub(crate) fn prune_dead_lit_lets(stmts: &mut Vec<Stmt>, tail: Option<&Expr>) {
    let mut used = HashSet::new();
    if let Some(t) = tail {
        collect_used_locals_expr(t, &mut used);
    }
    let mut keep = vec![true; stmts.len()];
    for i in (0..stmts.len()).rev() {
        match &stmts[i] {
            Stmt::Let {
                id, mutable, init, ..
            } => {
                if !*mutable && matches!(init.kind, ExprKind::Lit(_)) && !used.contains(id) {
                    keep[i] = false;
                } else {
                    collect_used_locals_expr(init, &mut used);
                }
            }
            Stmt::Assign { target, value, .. } => {
                used.insert(*target);
                collect_used_locals_expr(value, &mut used);
            }
            Stmt::While { cond, body, .. } => {
                collect_used_locals_expr(cond, &mut used);
                collect_used_locals_block(body, &mut used);
            }
            Stmt::Return { value: Some(e), .. } | Stmt::Expr(e) => {
                collect_used_locals_expr(e, &mut used);
            }
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }
    let mut idx = 0usize;
    stmts.retain(|_| {
        let k = keep[idx];
        idx += 1;
        k
    });
}

fn collect_used_locals_block(block: &Block, used: &mut HashSet<LocalId>) {
    for s in &block.stmts {
        match s {
            Stmt::Let { init: e, .. } | Stmt::Expr(e) => collect_used_locals_expr(e, used),
            Stmt::Assign { target, value, .. } => {
                used.insert(*target);
                collect_used_locals_expr(value, used);
            }
            Stmt::While { cond, body, .. } => {
                collect_used_locals_expr(cond, used);
                collect_used_locals_block(body, used);
            }
            Stmt::Return { value: Some(e), .. } => collect_used_locals_expr(e, used),
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }
    if let Some(t) = &block.tail {
        collect_used_locals_expr(t, used);
    }
}

fn collect_used_locals_expr(expr: &Expr, used: &mut HashSet<LocalId>) {
    match &expr.kind {
        ExprKind::Local(id) => {
            used.insert(*id);
        }
        ExprKind::Lit(_) | ExprKind::AsyncYield => {}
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
        | ExprKind::RefNew(x)
        | ExprKind::RefGet(x)
        | ExprKind::VecLen(x)
        | ExprKind::StrLen(x)
        | ExprKind::FieldGet { base: x, .. }
        | ExprKind::AsyncSleep(x)
        | ExprKind::ParallelAll { jobs: x, .. }
        | ExprKind::Exit { value: x, .. }
        | ExprKind::Panic(x) => collect_used_locals_expr(x, used),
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
        | ExprKind::RefSet { cell: a, value: b }
        | ExprKind::VecGet {
            vec: a, index: b, ..
        }
        | ExprKind::VecPush { vec: a, elem: b } => {
            collect_used_locals_expr(a, used);
            collect_used_locals_expr(b, used);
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
        }
        | ExprKind::ParallelJoin {
            left: a,
            right: b,
            combine: c,
        } => {
            collect_used_locals_expr(a, used);
            collect_used_locals_expr(b, used);
            collect_used_locals_expr(c, used);
        }
        ExprKind::VecLit { elems: xs, .. }
        | ExprKind::StructLit { fields: xs, .. }
        | ExprKind::EnumLit { fields: xs, .. }
        | ExprKind::CallDirect { args: xs, .. }
        | ExprKind::CallExtern { args: xs, .. }
        | ExprKind::Perform { args: xs, .. }
        | ExprKind::NativeSys { args: xs, .. } => {
            for x in xs {
                collect_used_locals_expr(x, used);
            }
        }
        ExprKind::CallIndirect { callee, args } => {
            collect_used_locals_expr(callee, used);
            for a in args {
                collect_used_locals_expr(a, used);
            }
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_used_locals_expr(cond, used);
            collect_used_locals_block(then_branch, used);
            if let Some(eb) = else_branch {
                collect_used_locals_block(eb, used);
            }
        }
        ExprKind::SwitchTag {
            scrutinee,
            arms,
            default,
            ..
        } => {
            collect_used_locals_expr(scrutinee, used);
            for a in arms {
                collect_used_locals_block(&a.body, used);
            }
            if let Some(d) = default {
                collect_used_locals_block(d, used);
            }
        }
        ExprKind::Block(b) => collect_used_locals_block(b, used),
        ExprKind::Closure { captures, .. } => {
            for (_, _, _, ce) in captures {
                collect_used_locals_expr(ce, used);
            }
        }
        ExprKind::Handle { arms, body, .. } => {
            for arm in arms {
                for (_, _, _, ce) in &arm.captures {
                    collect_used_locals_expr(ce, used);
                }
            }
            collect_used_locals_block(body, used);
        }
    }
}
