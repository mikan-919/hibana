//! `hibana_core::Program` から `LirFunc` 群へのロワリング（関数・文・クロージャ／`with` サンク生成）。

use crate::layout::{ROOT_CONSOLE_CTX_OFF, RodataPool, reg_class};
use crate::lir::{BlockId, GlobalSlot, LirFunc, LirInst, MemWidth, RegClass, SymId, VReg};
use crate::lir_build::LirBuilder;
use crate::os_entry::RuntimeSyms;
use hibana_core::{Block, Expr, FnId, Function, LocalId, Param, PhysicalRep, Program, Stmt};
use hibana_span::{Error, R, Span};
use std::collections::{HashMap, VecDeque};

/// 動的生成されるクロージャ／ハンドラアームサンク。
pub struct PendingThunk {
    pub sym: SymId,
    pub name: String,
    pub captures: Vec<(LocalId, PhysicalRep)>,
    pub params: Vec<Param>,
    pub ret: PhysicalRep,
    pub takes_ctx: bool,
    pub body: Block,
}

/// モジュール全体のロワリング文脈。
pub struct LowerModuleCtx<'p> {
    pub program: &'p Program,
    pub pool: RodataPool,
    pub syms: RuntimeSyms,
    pub fn_syms: HashMap<FnId, SymId>,
    pub next_sym_id: u32,
    pub pending_thunks: VecDeque<PendingThunk>,
}

impl<'p> LowerModuleCtx<'p> {
    pub fn new(program: &'p Program) -> Self {
        let syms = RuntimeSyms::new();
        let mut next_sym_id = syms.first_user_sym;
        let mut fn_syms = HashMap::with_capacity(program.functions.len());
        for f in &program.functions {
            fn_syms.insert(f.id, SymId(next_sym_id));
            next_sym_id += 1;
        }
        Self {
            program,
            pool: RodataPool::new(),
            syms,
            fn_syms,
            next_sym_id,
            pending_thunks: VecDeque::new(),
        }
    }

    pub fn alloc_thunk_sym(&mut self) -> SymId {
        let s = SymId(self.next_sym_id);
        self.next_sym_id += 1;
        s
    }
}

/// `_start` から呼ばれる `entry_wrapper` を構築する。
pub fn build_entry_wrapper(m: &mut LowerModuleCtx<'_>, entry_fn: FnId) -> R<LirFunc> {
    let f = m
        .program
        .func(entry_fn)
        .ok_or_else(|| Error::new("エントリ関数 main が Core IR に見つかりません"))?;
    let entry_sym = m.fn_syms[&entry_fn];

    let b = LirBuilder::new(m.syms.entry_wrapper, "__entry_wrapper", Some(RegClass::Gpr));
    let mut args = Vec::new();
    if f.takes_ctx {
        let root_ctx = if m.program.entry_provides_console {
            b.rodata_addr(ROOT_CONSOLE_CTX_OFF)
        } else {
            b.iconst(0)
        };
        args.push(root_ctx);
    }

    match reg_class(&f.ret) {
        RegClass::Gpr => {
            let _ = b.call_gpr(entry_sym, args);
        }
        RegClass::Xmm => {
            let _ = b.call_xmm(entry_sym, args);
        }
    }
    b.ret(Some(b.iconst(0)));
    Ok(b.finish())
}

/// 関数 1 本のロワリング状態。
pub struct LowerFnCtx<'m, 'p> {
    pub m: &'m mut LowerModuleCtx<'p>,
    pub b: LirBuilder,
    pub locals: HashMap<LocalId, VReg>,
    pub ctx_vreg: Option<VReg>,
    pub ret_cls: RegClass,
    pub loops: Vec<(BlockId, BlockId)>,
    pub handle_catches: Vec<BlockId>,
    pub ovf_blocks: HashMap<u32, BlockId>,
}

impl<'m, 'p> LowerFnCtx<'m, 'p> {
    pub fn lower_user_fn(m: &'m mut LowerModuleCtx<'p>, func: &Function) -> R<LirFunc> {
        let sym = m.fn_syms[&func.id];
        let ret_cls = reg_class(&func.ret);
        let b = LirBuilder::new(sym, &func.name, Some(ret_cls));
        let mut locals = HashMap::with_capacity(func.params.len() + 16);
        for p in &func.params {
            let pv = b.param(reg_class(&p.rep));
            locals.insert(p.id, pv);
        }
        let ctx_vreg = func.takes_ctx.then(|| b.param(RegClass::Gpr));

        let mut cx = Self {
            m,
            b,
            locals,
            ctx_vreg,
            ret_cls,
            loops: Vec::new(),
            handle_catches: Vec::new(),
            ovf_blocks: HashMap::new(),
        };
        cx.predeclare_block_locals(&func.body);
        let res = cx.lower_block(&func.body)?;
        if !cx.b.is_terminated() {
            cx.b.ret(Some(res));
        }
        cx.emit_deferred_ovf_traps();
        Ok(cx.b.finish())
    }

    pub fn lower_thunk(m: &'m mut LowerModuleCtx<'p>, thunk: &PendingThunk) -> R<LirFunc> {
        let ret_cls = reg_class(&thunk.ret);
        let b = LirBuilder::new(thunk.sym, &thunk.name, Some(ret_cls));
        let mut locals = HashMap::with_capacity(thunk.params.len() + thunk.captures.len() + 16);
        for p in &thunk.params {
            let pv = b.param(reg_class(&p.rep));
            locals.insert(p.id, pv);
        }
        let ctx_in = b.param(RegClass::Gpr);
        let env_ptr = b.param(RegClass::Gpr);

        for (i, (cid, crep)) in thunk.captures.iter().enumerate() {
            let disp = (i * 8) as i32;
            let width = match reg_class(crep) {
                RegClass::Xmm => MemWidth::F64,
                RegClass::Gpr => MemWidth::U64,
            };
            let cv = b.load(env_ptr, disp, width);
            locals.insert(*cid, cv);
        }

        let ctx_vreg = thunk.takes_ctx.then_some(ctx_in);
        let mut cx = Self {
            m,
            b,
            locals,
            ctx_vreg,
            ret_cls,
            loops: Vec::new(),
            handle_catches: Vec::new(),
            ovf_blocks: HashMap::new(),
        };
        cx.predeclare_block_locals(&thunk.body);
        let res = cx.lower_block(&thunk.body)?;
        if !cx.b.is_terminated() {
            cx.b.ret(Some(res));
        }
        cx.emit_deferred_ovf_traps();
        Ok(cx.b.finish())
    }

    pub(crate) fn line_of(&self, span: Span) -> u32 {
        span.start.line
    }

    pub(crate) fn dummy_vreg(&self, cls: RegClass) -> VReg {
        match cls {
            RegClass::Gpr => self.b.iconst(0),
            RegClass::Xmm => self.b.fconst(0.0),
        }
    }

    pub(crate) fn current_ctx_or_root(&self) -> VReg {
        if let Some(c) = self.ctx_vreg {
            c
        } else {
            self.b.rodata_addr(ROOT_CONSOLE_CTX_OFF)
        }
    }

    pub(crate) fn ovf_trap_block(&mut self, line: u32) -> BlockId {
        if let Some(&blk) = self.ovf_blocks.get(&line) {
            return blk;
        }
        let blk = self.b.new_block();
        self.ovf_blocks.insert(line, blk);
        blk
    }

    fn emit_deferred_ovf_traps(&self) {
        let mut items: Vec<(u32, BlockId)> =
            self.ovf_blocks.iter().map(|(&l, &b)| (l, b)).collect();
        items.sort_unstable_by_key(|&(l, _)| l);
        for (line, blk) in items {
            self.b.switch_to(blk);
            let msg = self.b.rodata_addr(self.m.pool.msg_overflow);
            let lv = self.b.iconst(i64::from(line));
            self.b.call_void(self.m.syms.rt_fail, vec![msg, lv]);
            self.b.emit(LirInst::TrapUnreachable);
        }
    }

    pub(crate) fn emit_trap_msg(&self, msg_off: u32, line: u32) {
        let msg = self.b.rodata_addr(msg_off);
        let lv = self.b.iconst(i64::from(line));
        self.b.call_void(self.m.syms.rt_fail, vec![msg, lv]);
        self.b.emit(LirInst::TrapUnreachable);
    }

    pub(crate) fn emit_check_unwind(&self) {
        if self.b.is_terminated() {
            return;
        }
        let act = self.b.gload(GlobalSlot::UnwindActive);
        let cont_blk = self.b.new_block();
        if let Some(&catch_blk) = self.handle_catches.last() {
            self.b.br_if(act, true, catch_blk);
            self.b.jmp(cont_blk);
        } else {
            let ret_blk = self.b.new_block();
            self.b.br_if(act, true, ret_blk);
            self.b.jmp(cont_blk);

            self.b.switch_to(ret_blk);
            self.b.ret(Some(self.dummy_vreg(self.ret_cls)));
        }
        self.b.switch_to(cont_blk);
    }

    pub(crate) fn emit_propagate_unwind(&self) {
        if let Some(&catch_blk) = self.handle_catches.last() {
            self.b.jmp(catch_blk);
        } else {
            self.b.ret(Some(self.dummy_vreg(self.ret_cls)));
        }
    }

    fn predeclare_block_locals(&mut self, blk: &Block) {
        for stmt in &blk.stmts {
            match stmt {
                Stmt::Let { id, rep, init, .. } => {
                    self.locals
                        .entry(*id)
                        .or_insert_with(|| self.b.new_vreg(reg_class(rep)));
                    self.predeclare_expr_locals(init);
                }
                Stmt::Assign { value, .. } => self.predeclare_expr_locals(value),
                Stmt::While { cond, body, .. } => {
                    self.predeclare_expr_locals(cond);
                    self.predeclare_block_locals(body);
                }
                Stmt::Return { value: Some(v), .. } | Stmt::Expr(v) => {
                    self.predeclare_expr_locals(v);
                }
                Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
            }
        }
        if let Some(tail) = &blk.tail {
            self.predeclare_expr_locals(tail);
        }
    }

    fn predeclare_expr_locals(&mut self, expr: &Expr) {
        use hibana_core::ExprKind;
        match &expr.kind {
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
            | ExprKind::Panic(x) => self.predeclare_expr_locals(x),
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
                self.predeclare_expr_locals(a);
                self.predeclare_expr_locals(b);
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
                self.predeclare_expr_locals(a);
                self.predeclare_expr_locals(b);
                self.predeclare_expr_locals(c);
            }
            ExprKind::VecLit { elems: xs, .. }
            | ExprKind::StructLit { fields: xs, .. }
            | ExprKind::EnumLit { fields: xs, .. }
            | ExprKind::CallDirect { args: xs, .. }
            | ExprKind::CallExtern { args: xs, .. }
            | ExprKind::Perform { args: xs, .. }
            | ExprKind::NativeSys { args: xs, .. } => {
                for x in xs {
                    self.predeclare_expr_locals(x);
                }
            }
            ExprKind::CallIndirect { callee, args } => {
                self.predeclare_expr_locals(callee);
                for x in args {
                    self.predeclare_expr_locals(x);
                }
            }
            ExprKind::Closure { captures, .. } => {
                for (_, _, _, e) in captures {
                    self.predeclare_expr_locals(e);
                }
            }
            ExprKind::Handle { arms, body, .. } => {
                for arm in arms {
                    for (_, _, _, e) in &arm.captures {
                        self.predeclare_expr_locals(e);
                    }
                }
                self.predeclare_block_locals(body);
            }
            ExprKind::SwitchTag {
                scrutinee,
                arms,
                default,
                ..
            } => {
                self.predeclare_expr_locals(scrutinee);
                for arm in arms {
                    for (lid_opt, brep) in &arm.bindings {
                        if let Some(lid) = lid_opt {
                            self.locals
                                .entry(*lid)
                                .or_insert_with(|| self.b.new_vreg(reg_class(brep)));
                        }
                    }
                    self.predeclare_block_locals(&arm.body);
                }
                if let Some(def) = default {
                    self.predeclare_block_locals(def);
                }
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.predeclare_expr_locals(cond);
                self.predeclare_block_locals(then_branch);
                if let Some(eb) = else_branch {
                    self.predeclare_block_locals(eb);
                }
            }
            ExprKind::Block(blk) => self.predeclare_block_locals(blk),
        }
    }

    pub fn lower_block(&mut self, blk: &Block) -> R<VReg> {
        for stmt in &blk.stmts {
            if self.b.is_terminated() {
                break;
            }
            self.lower_stmt(stmt)?;
        }
        if let Some(tail) = &blk.tail {
            if self.b.is_terminated() {
                Ok(self.dummy_vreg(reg_class(&blk.rep)))
            } else {
                self.lower_expr(tail)
            }
        } else {
            Ok(self.dummy_vreg(reg_class(&blk.rep)))
        }
    }

    fn lower_stmt(&mut self, stmt: &Stmt) -> R<()> {
        match stmt {
            Stmt::Let { id, init, .. } => {
                let val = self.lower_expr(init)?;
                self.b.mov(self.locals[id], val);
                Ok(())
            }
            Stmt::Assign { target, value, .. } => {
                let val = self.lower_expr(value)?;
                self.b.mov(self.locals[target], val);
                Ok(())
            }
            Stmt::While { cond, body, .. } => {
                let cond_blk = self.b.new_block();
                let body_blk = self.b.new_block();
                let exit_blk = self.b.new_block();
                self.b.jmp(cond_blk);

                self.b.switch_to(cond_blk);
                let cv = self.lower_expr(cond)?;
                self.b.br_if(cv, true, body_blk);
                self.b.jmp(exit_blk);

                self.b.switch_to(body_blk);
                self.loops.push((cond_blk, exit_blk));
                let _ = self.lower_block(body)?;
                self.loops.pop();
                if !self.b.is_terminated() {
                    self.b.jmp(cond_blk);
                }

                self.b.switch_to(exit_blk);
                Ok(())
            }
            Stmt::Break { .. } => {
                if let Some(&(_, break_blk)) = self.loops.last() {
                    self.b.jmp(break_blk);
                }
                Ok(())
            }
            Stmt::Continue { .. } => {
                if let Some(&(cont_blk, _)) = self.loops.last() {
                    self.b.jmp(cont_blk);
                }
                Ok(())
            }
            Stmt::Return { value, .. } => {
                let rv = if let Some(v) = value {
                    self.lower_expr(v)?
                } else {
                    self.dummy_vreg(self.ret_cls)
                };
                if !self.b.is_terminated() {
                    self.b.ret(Some(rv));
                }
                Ok(())
            }
            Stmt::Expr(e) => {
                let _ = self.lower_expr(e)?;
                Ok(())
            }
        }
    }
}
