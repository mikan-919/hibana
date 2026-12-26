//! Rattle (`passes/quick-specialize`) 流の燃料制限付き 1-Walk Quick Optimizer。
//!
//! 1 回の構文木ウォークで以下を同時に遂行する:
//! - 小規模・非再帰な純粋関数のインライン展開（関数ごとの Fuel 上限付き）
//! - 定数伝播と定数畳み込み（整数・浮動小数点・真偽値・文字列連結）
//! - 到達不能な `if` / `SwitchTag` 分岐の即時除去
//! - 自明な `IntCast`（同一 `IntRep` かつ `ProvenInBounds`、または範囲内定数）の消去

use crate::opt_cand::collect_inline_candidates;
use crate::opt_util::{block_cost, max_local_in_fn, prune_dead_lit_lets};
use crate::{Block, ExprKind, FnId, Function, Lit, LocalId, Param, PhysicalRep, Program, Stmt};
use std::collections::{HashMap, HashSet};

const HEAD_START: usize = 64;
const FUEL_MULT: usize = 4;
const MAX_INLINE_ROOM: usize = 500;

/// 1-Walk Quick 最適化の適用統計。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OptStats {
    pub inlined_calls: usize,
    pub folded_exprs: usize,
    pub eliminated_branches: usize,
    pub eliminated_casts: usize,
}

#[derive(Clone)]
pub(crate) struct InlineCandidate {
    pub(crate) params: Vec<Param>,
    pub(crate) ret: PhysicalRep,
    pub(crate) body: Block,
    pub(crate) cost: usize,
}

/// プログラム全体に 1-Walk Quick 最適化を適用する。
pub fn optimize_program(program: &Program) -> Program {
    optimize_program_with_stats(program).0
}

/// プログラム全体に 1-Walk Quick 最適化を適用し、統計情報も返す。
pub fn optimize_program_with_stats(program: &Program) -> (Program, OptStats) {
    let candidates = collect_inline_candidates(&program.functions);
    let mut stats = OptStats::default();
    let mut out_fns = Vec::with_capacity(program.functions.len());

    for func in &program.functions {
        let own_cost = block_cost(&func.body);
        let fuel = ((own_cost + HEAD_START) * FUEL_MULT)
            .saturating_sub(own_cost)
            .min(MAX_INLINE_ROOM);
        let next_local = max_local_in_fn(func).saturating_add(1);
        let mut active = HashSet::new();
        active.insert(func.id);
        let mut walker = QuickWalker {
            candidates: &candidates,
            fuel,
            next_local,
            const_env: HashMap::new(),
            active_callees: active,
            stats: &mut stats,
        };
        let new_body = walker.walk_block(&func.body);
        out_fns.push(Function {
            id: func.id,
            name: func.name.clone(),
            params: func.params.clone(),
            ret: func.ret.clone(),
            takes_ctx: func.takes_ctx,
            body: new_body,
            span: func.span,
        });
    }

    let optimized = Program {
        structs: program.structs.clone(),
        enums: program.enums.clone(),
        externs: program.externs.clone(),
        functions: out_fns,
        entry: program.entry,
        tests: program.tests.clone(),
        entry_provides_console: program.entry_provides_console,
        native_http_handler: program.native_http_handler,
    };
    (optimized, stats)
}

pub(crate) struct QuickWalker<'a> {
    pub(crate) candidates: &'a HashMap<FnId, InlineCandidate>,
    pub(crate) fuel: usize,
    pub(crate) next_local: u32,
    pub(crate) const_env: HashMap<LocalId, Lit>,
    pub(crate) active_callees: HashSet<FnId>,
    pub(crate) stats: &'a mut OptStats,
}

impl<'a> QuickWalker<'a> {
    pub(crate) fn fresh_local(&mut self) -> LocalId {
        let id = LocalId(self.next_local);
        self.next_local += 1;
        id
    }

    pub(crate) fn walk_block(&mut self, block: &Block) -> Block {
        let mut pushed = Vec::new();
        let mut stmts = Vec::with_capacity(block.stmts.len());
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let {
                    id,
                    name,
                    mutable,
                    rep,
                    init,
                    span,
                } => {
                    let init_opt = self.walk_expr(init);
                    if !*mutable && let ExprKind::Lit(lit) = &init_opt.kind {
                        self.const_env.insert(*id, lit.clone());
                        pushed.push(*id);
                    }
                    stmts.push(Stmt::Let {
                        id: *id,
                        name: name.clone(),
                        mutable: *mutable,
                        rep: rep.clone(),
                        init: init_opt,
                        span: *span,
                    });
                }
                Stmt::Assign {
                    target,
                    value,
                    span,
                } => {
                    self.const_env.remove(target);
                    let v = self.walk_expr(value);
                    stmts.push(Stmt::Assign {
                        target: *target,
                        value: v,
                        span: *span,
                    });
                }
                Stmt::While { cond, body, span } => {
                    let c = self.walk_expr(cond);
                    let b = self.walk_block(body);
                    stmts.push(Stmt::While {
                        cond: c,
                        body: b,
                        span: *span,
                    });
                }
                Stmt::Break { span } => stmts.push(Stmt::Break { span: *span }),
                Stmt::Continue { span } => stmts.push(Stmt::Continue { span: *span }),
                Stmt::Return { value, span } => {
                    let v = value.as_ref().map(|e| self.walk_expr(e));
                    stmts.push(Stmt::Return {
                        value: v,
                        span: *span,
                    });
                }
                Stmt::Expr(e) => {
                    let eo = self.walk_expr(e);
                    if !matches!(eo.kind, ExprKind::Lit(_)) {
                        stmts.push(Stmt::Expr(eo));
                    }
                }
            }
        }
        let tail = block.tail.as_ref().map(|t| Box::new(self.walk_expr(t)));
        for id in pushed {
            self.const_env.remove(&id);
        }
        prune_dead_lit_lets(&mut stmts, tail.as_deref());
        Block {
            stmts,
            tail,
            rep: block.rep.clone(),
        }
    }
}
