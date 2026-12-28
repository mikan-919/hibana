//! Core IR 呼び出しグラフ上の色なし非同期到達性解析（`async function` / `await` 自動挿入計画）。
//!
//! - 非同期プリミティブ（`AsyncSleep`, `AsyncYield`, `ParallelAll`, `ParallelJoin`, 非同期 `CallExtern`）に
//!   到達しない純粋な同期関数・ハンドラ・クロージャは通常の同期 JS `function` / `=>` のまま出力する。
//! - 到達しうる関数・ハンドラアーム・クロージャのみ最小不動点で `async` 化し、必要な呼び出し点にのみ `await` を付ける。

use hibana_core::{
    Block, EffectOpId, Expr, ExprKind, FnId, HTTP_SEND_OP, PhysicalRep, Program, Stmt,
};
use std::collections::{HashMap, HashSet};

pub(crate) struct AsyncPlan {
    pub(crate) async_fns: HashSet<FnId>,
    pub(crate) async_ops: HashSet<EffectOpId>,
    pub(crate) async_clos_with_ctx: bool,
    pub(crate) async_clos_no_ctx: bool,
    /// 非空の外部モジュール指定子 -> `$ext_mod{idx}` インデックス（宣言順）。
    pub(crate) extern_modules: Vec<String>,
    pub(crate) extern_mod_idx: HashMap<String, usize>,
}

impl AsyncPlan {
    pub(crate) fn analyze(program: &Program) -> Self {
        let mut extern_modules = Vec::new();
        let mut extern_mod_idx = HashMap::new();
        for ext in &program.externs {
            if !ext.module.is_empty() && !extern_mod_idx.contains_key(&ext.module) {
                let idx = extern_modules.len();
                extern_modules.push(ext.module.clone());
                extern_mod_idx.insert(ext.module.clone(), idx);
            }
        }

        let mut async_ops = HashSet::new();
        async_ops.insert(EffectOpId::new(HTTP_SEND_OP));
        let mut plan = Self {
            async_fns: HashSet::new(),
            async_ops,
            async_clos_with_ctx: false,
            async_clos_no_ctx: false,
            extern_modules,
            extern_mod_idx,
        };

        loop {
            let mut changed = false;
            for func in &program.functions {
                if !plan.async_fns.contains(&func.id) && plan.block_awaits(program, &func.body) {
                    plan.async_fns.insert(func.id);
                    changed = true;
                }
                if scan_nested_closures_and_arms_in_block(program, &func.body, &mut plan) {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        plan
    }

    pub(crate) fn is_fn_async(&self, id: FnId) -> bool {
        self.async_fns.contains(&id)
    }

    pub(crate) fn is_op_async(&self, op: &EffectOpId) -> bool {
        self.async_ops.contains(op)
    }

    pub(crate) fn is_indirect_call_async(&self, callee_rep: &PhysicalRep) -> bool {
        match callee_rep {
            PhysicalRep::Fn {
                takes_ctx: true, ..
            } => self.async_clos_with_ctx || self.async_clos_no_ctx,
            PhysicalRep::Fn {
                takes_ctx: false, ..
            } => self.async_clos_no_ctx,
            _ => self.async_clos_with_ctx || self.async_clos_no_ctx,
        }
    }

    /// このブロックの実行フレーム内で直接 `await` が発生しうるか（内側のクロージャ定義やハンドラアーム本体は除く）。
    pub(crate) fn block_awaits(&self, program: &Program, block: &Block) -> bool {
        for s in &block.stmts {
            if self.stmt_awaits(program, s) {
                return true;
            }
        }
        block
            .tail
            .as_ref()
            .is_some_and(|t| self.expr_awaits(program, t))
    }

    fn stmt_awaits(&self, program: &Program, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Let { init: e, .. } | Stmt::Assign { value: e, .. } | Stmt::Expr(e) => {
                self.expr_awaits(program, e)
            }
            Stmt::While { cond, body, .. } => {
                self.expr_awaits(program, cond) || self.block_awaits(program, body)
            }
            Stmt::Return { value: Some(e), .. } => self.expr_awaits(program, e),
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => false,
        }
    }

    fn expr_awaits(&self, program: &Program, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::AsyncSleep(_) | ExprKind::AsyncYield => true,
            ExprKind::ParallelAll { jobs, .. } => {
                self.expr_awaits(program, jobs)
                    || self.async_clos_with_ctx
                    || self.async_clos_no_ctx
            }
            ExprKind::ParallelJoin {
                left,
                right,
                combine,
            } => {
                self.expr_awaits(program, left)
                    || self.expr_awaits(program, right)
                    || self.expr_awaits(program, combine)
                    || self.async_clos_with_ctx
                    || self.async_clos_no_ctx
            }
            ExprKind::CallExtern { extern_id, args } => {
                program.extern_fn(*extern_id).is_some_and(|e| e.is_async)
                    || args.iter().any(|a| self.expr_awaits(program, a))
            }
            ExprKind::CallDirect { callee, args } => {
                self.is_fn_async(*callee) || args.iter().any(|a| self.expr_awaits(program, a))
            }
            ExprKind::CallIndirect { callee, args } => {
                self.is_indirect_call_async(&callee.rep)
                    || self.expr_awaits(program, callee)
                    || args.iter().any(|a| self.expr_awaits(program, a))
            }
            ExprKind::Perform { op, args } => {
                self.is_op_async(op) || args.iter().any(|a| self.expr_awaits(program, a))
            }
            ExprKind::Closure { captures, .. } => captures
                .iter()
                .any(|(_, _, _, ce)| self.expr_awaits(program, ce)),
            ExprKind::Handle { arms, body, .. } => {
                arms.iter().any(|arm| {
                    arm.captures
                        .iter()
                        .any(|(_, _, _, ce)| self.expr_awaits(program, ce))
                }) || self.block_awaits(program, body)
            }
            ExprKind::Lit(_) | ExprKind::Local(_) => false,
            ExprKind::IntCast { expr: x, .. }
            | ExprKind::IntNeg { expr: x, .. }
            | ExprKind::FloatNeg(x)
            | ExprKind::Not(x)
            | ExprKind::ToString(x)
            | ExprKind::StrChars(x)
            | ExprKind::StrCode(x)
            | ExprKind::StrCharFromCode { code: x, .. }
            | ExprKind::StrParseInt { s: x, .. }
            | ExprKind::StrParseFloat { s: x, .. }
            | ExprKind::StrToUtf8Bytes(x)
            | ExprKind::StrFromUtf8Bytes { bytes: x, .. }
            | ExprKind::IntToFloat(x)
            | ExprKind::IntBitNot(x)
            | ExprKind::IntU8Mask(x)
            | ExprKind::FloatAbs(x)
            | ExprKind::FloatSqrt(x)
            | ExprKind::FloatFloor(x)
            | ExprKind::FloatCeil(x)
            | ExprKind::FloatRound(x)
            | ExprKind::RefNew(x)
            | ExprKind::RefGet(x)
            | ExprKind::VecLen(x)
            | ExprKind::StrLen(x)
            | ExprKind::FieldGet { base: x, .. }
            | ExprKind::Exit { value: x, .. }
            | ExprKind::Panic(x) => self.expr_awaits(program, x),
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
                self.expr_awaits(program, a) || self.expr_awaits(program, b)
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
                self.expr_awaits(program, a)
                    || self.expr_awaits(program, b)
                    || self.expr_awaits(program, c)
            }
            ExprKind::VecLit { elems: xs, .. }
            | ExprKind::StructLit { fields: xs, .. }
            | ExprKind::EnumLit { fields: xs, .. }
            | ExprKind::NativeSys { args: xs, .. } => {
                xs.iter().any(|x| self.expr_awaits(program, x))
            }
            ExprKind::SwitchTag {
                scrutinee,
                arms,
                default,
                ..
            } => {
                self.expr_awaits(program, scrutinee)
                    || arms.iter().any(|a| self.block_awaits(program, &a.body))
                    || default
                        .as_ref()
                        .is_some_and(|d| self.block_awaits(program, d))
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr_awaits(program, cond)
                    || self.block_awaits(program, then_branch)
                    || else_branch
                        .as_ref()
                        .is_some_and(|e| self.block_awaits(program, e))
            }
            ExprKind::Block(b) => self.block_awaits(program, b),
        }
    }
}

fn scan_nested_closures_and_arms_in_block(
    program: &Program,
    block: &Block,
    plan: &mut AsyncPlan,
) -> bool {
    let mut changed = false;
    for s in &block.stmts {
        match s {
            Stmt::Let { init: e, .. } | Stmt::Assign { value: e, .. } | Stmt::Expr(e) => {
                if scan_nested_in_expr(program, e, plan) {
                    changed = true;
                }
            }
            Stmt::While { cond, body, .. } => {
                if scan_nested_in_expr(program, cond, plan) {
                    changed = true;
                }
                if scan_nested_closures_and_arms_in_block(program, body, plan) {
                    changed = true;
                }
            }
            Stmt::Return { value: Some(e), .. } => {
                if scan_nested_in_expr(program, e, plan) {
                    changed = true;
                }
            }
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }
    if let Some(t) = &block.tail
        && scan_nested_in_expr(program, t, plan)
    {
        changed = true;
    }
    changed
}

fn scan_nested_in_expr(program: &Program, expr: &Expr, plan: &mut AsyncPlan) -> bool {
    let mut changed = false;
    match &expr.kind {
        ExprKind::Closure {
            captures,
            takes_ctx,
            body,
            ..
        } => {
            for (_, _, _, ce) in captures {
                if scan_nested_in_expr(program, ce, plan) {
                    changed = true;
                }
            }
            if plan.block_awaits(program, body) {
                if *takes_ctx && !plan.async_clos_with_ctx {
                    plan.async_clos_with_ctx = true;
                    changed = true;
                } else if !*takes_ctx && !plan.async_clos_no_ctx {
                    plan.async_clos_no_ctx = true;
                    changed = true;
                }
            }
            if scan_nested_closures_and_arms_in_block(program, body, plan) {
                changed = true;
            }
        }
        ExprKind::Handle { arms, body, .. } => {
            for arm in arms {
                for (_, _, _, ce) in &arm.captures {
                    if scan_nested_in_expr(program, ce, plan) {
                        changed = true;
                    }
                }
                if !plan.async_ops.contains(&arm.op) && plan.block_awaits(program, &arm.body) {
                    plan.async_ops.insert(arm.op.clone());
                    changed = true;
                }
                if scan_nested_closures_and_arms_in_block(program, &arm.body, plan) {
                    changed = true;
                }
            }
            if scan_nested_closures_and_arms_in_block(program, body, plan) {
                changed = true;
            }
        }
        ExprKind::Lit(_) | ExprKind::Local(_) | ExprKind::AsyncYield => {}
        ExprKind::IntCast { expr: x, .. }
        | ExprKind::IntNeg { expr: x, .. }
        | ExprKind::IntBitNot(x)
        | ExprKind::IntU8Mask(x)
        | ExprKind::FloatNeg(x)
        | ExprKind::Not(x)
        | ExprKind::ToString(x)
        | ExprKind::StrChars(x)
        | ExprKind::StrCode(x)
        | ExprKind::StrCharFromCode { code: x, .. }
        | ExprKind::StrParseInt { s: x, .. }
        | ExprKind::StrParseFloat { s: x, .. }
        | ExprKind::StrToUtf8Bytes(x)
        | ExprKind::StrFromUtf8Bytes { bytes: x, .. }
        | ExprKind::IntToFloat(x)
        | ExprKind::FloatAbs(x)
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
        | ExprKind::Panic(x) => {
            if scan_nested_in_expr(program, x, plan) {
                changed = true;
            }
        }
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
            if scan_nested_in_expr(program, a, plan) {
                changed = true;
            }
            if scan_nested_in_expr(program, b, plan) {
                changed = true;
            }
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
            for x in [a, b, c] {
                if scan_nested_in_expr(program, x, plan) {
                    changed = true;
                }
            }
        }
        ExprKind::VecLit { elems: xs, .. }
        | ExprKind::StructLit { fields: xs, .. }
        | ExprKind::EnumLit { fields: xs, .. }
        | ExprKind::CallDirect { args: xs, .. }
        | ExprKind::CallExtern { args: xs, .. }
        | ExprKind::Perform { args: xs, .. }
        | ExprKind::NativeSys { args: xs, .. } => {
            for x in xs {
                if scan_nested_in_expr(program, x, plan) {
                    changed = true;
                }
            }
        }
        ExprKind::CallIndirect { callee, args } => {
            if scan_nested_in_expr(program, callee, plan) {
                changed = true;
            }
            for x in args {
                if scan_nested_in_expr(program, x, plan) {
                    changed = true;
                }
            }
        }
        ExprKind::SwitchTag {
            scrutinee,
            arms,
            default,
            ..
        } => {
            if scan_nested_in_expr(program, scrutinee, plan) {
                changed = true;
            }
            for a in arms {
                if scan_nested_closures_and_arms_in_block(program, &a.body, plan) {
                    changed = true;
                }
            }
            if let Some(d) = default
                && scan_nested_closures_and_arms_in_block(program, d, plan)
            {
                changed = true;
            }
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            if scan_nested_in_expr(program, cond, plan) {
                changed = true;
            }
            if scan_nested_closures_and_arms_in_block(program, then_branch, plan) {
                changed = true;
            }
            if let Some(e) = else_branch
                && scan_nested_closures_and_arms_in_block(program, e, plan)
            {
                changed = true;
            }
        }
        ExprKind::Block(b) => {
            if scan_nested_closures_and_arms_in_block(program, b, plan) {
                changed = true;
            }
        }
    }
    changed
}
