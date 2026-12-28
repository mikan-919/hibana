//! Core IR 関数・文・クロージャ／ハンドラサンクの WASM バイトコード生成。

use crate::ModuleCtx;
use crate::encode::{BlockType, FuncSig, ValType, WasmFnBuilder};
use crate::layout::{G_UNWIND_ACTIVE, val_type};
use hibana_core::{Block, Expr, FnId, Function, LocalId, Param, PhysicalRep, Stmt};
use std::collections::HashMap;

/// クロージャまたは `with` ハンドラアームから動的生成される関数テーブル用サンク。
pub struct PendingThunk {
    pub func_idx: u32,
    pub captures: Vec<(LocalId, PhysicalRep)>,
    pub params: Vec<Param>,
    pub ret: PhysicalRep,
    pub takes_ctx: bool,
    /// ハンドラアームは常に `(params..., outer_ctx: i32, env_ptr: i32)` の末尾 2 引数を受け取る。
    /// クロージャも統一規約で `(params..., ctx_in: i32, env_ptr: i32)` を受け取る。
    pub body: Block,
}

pub struct FnEmitCtx<'m, 'p> {
    pub m: &'m mut ModuleCtx<'p>,
    pub fb: WasmFnBuilder,
    pub locals: HashMap<LocalId, u32>,
    pub ctx_local: Option<u32>,
    pub ret_vt: ValType,
    pub ctrl_depth: u32,
    pub loops: Vec<(u32, u32)>,
    pub handle_catches: Vec<u32>,
}

impl<'m, 'p> FnEmitCtx<'m, 'p> {
    pub fn compile_user_fn(m: &'m mut ModuleCtx<'p>, func: &Function) -> Vec<u8> {
        let param_count = func.params.len() as u32 + u32::from(func.takes_ctx);
        let ret_vt = val_type(&func.ret);
        let mut locals = HashMap::with_capacity(func.params.len() + 8);
        for (i, p) in func.params.iter().enumerate() {
            locals.insert(p.id, i as u32);
        }
        let ctx_local = func.takes_ctx.then_some(func.params.len() as u32);

        let mut cx = FnEmitCtx {
            m,
            fb: WasmFnBuilder::new(param_count),
            locals,
            ctx_local,
            ret_vt,
            ctrl_depth: 0,
            loops: Vec::new(),
            handle_catches: Vec::new(),
        };
        cx.predeclare_block_locals(&func.body);
        cx.emit_block(&func.body);
        debug_assert_eq!(cx.ctrl_depth, 0);
        cx.fb.finish_body()
    }

    pub fn compile_thunk(m: &'m mut ModuleCtx<'p>, thunk: &PendingThunk) -> Vec<u8> {
        // シグネチャ: (param_0..param_{k-1}, ctx_in: i32, env_ptr: i32) -> ret_vt
        let k = thunk.params.len() as u32;
        let ctx_in_local = k;
        let env_ptr_local = k + 1;
        let ret_vt = val_type(&thunk.ret);

        let mut locals = HashMap::with_capacity(thunk.params.len() + thunk.captures.len() + 8);
        for (i, p) in thunk.params.iter().enumerate() {
            locals.insert(p.id, i as u32);
        }

        let mut fb = WasmFnBuilder::new(k + 2);
        let mut cap_slots = Vec::with_capacity(thunk.captures.len());
        for (cid, crep) in &thunk.captures {
            let cvt = val_type(crep);
            let slot = fb.alloc_local(cvt);
            locals.insert(*cid, slot);
            cap_slots.push((slot, cvt));
        }

        // env_ptr からキャプチャ値を展開（各スロット 8 バイト固定）
        for (i, (slot, cvt)) in cap_slots.into_iter().enumerate() {
            let off = (i * 8) as u32;
            fb.local_get(env_ptr_local);
            match cvt {
                ValType::I32 => {
                    fb.i32_load(off);
                }
                ValType::I64 => {
                    fb.i64_load(off);
                }
                ValType::F64 => {
                    fb.f64_load(off);
                }
            }
            fb.local_set(slot);
        }

        let ctx_local = thunk.takes_ctx.then_some(ctx_in_local);
        let mut cx = FnEmitCtx {
            m,
            fb,
            locals,
            ctx_local,
            ret_vt,
            ctrl_depth: 0,
            loops: Vec::new(),
            handle_catches: Vec::new(),
        };
        cx.predeclare_block_locals(&thunk.body);
        cx.emit_block(&thunk.body);
        debug_assert_eq!(cx.ctrl_depth, 0);
        cx.fb.finish_body()
    }

    pub fn enter_block(&mut self, bt: BlockType) {
        self.fb.block(bt);
        self.ctrl_depth += 1;
    }

    pub fn enter_loop(&mut self, bt: BlockType) {
        self.fb.loop_(bt);
        self.ctrl_depth += 1;
    }

    pub fn enter_if(&mut self, bt: BlockType) {
        self.fb.if_(bt);
        self.ctrl_depth += 1;
    }

    pub fn leave_end(&mut self) {
        self.fb.end();
        self.ctrl_depth -= 1;
    }

    pub fn current_ctx_or_zero(&mut self) {
        if let Some(c) = self.ctx_local {
            self.fb.local_get(c);
        } else {
            self.fb.i32_const(0);
        }
    }

    pub fn emit_check_unwind(&mut self) {
        self.fb.global_get(G_UNWIND_ACTIVE);
        self.enter_if(BlockType::Empty);
        if let Some(&d_catch) = self.handle_catches.last() {
            let rel = self.ctrl_depth - d_catch;
            self.fb.br(rel);
        } else {
            let vt = self.ret_vt;
            self.fb.zero_const(vt).return_();
        }
        self.leave_end();
    }

    /// 関数またはサンク内の全 `Let` / `SwitchTag` 束縛変数を WASM ローカルとして事前登録する。
    fn predeclare_block_locals(&mut self, block: &Block) {
        for s in &block.stmts {
            match s {
                Stmt::Let { id, rep, init, .. } => {
                    self.ensure_local(*id, rep);
                    self.predeclare_expr_locals(init);
                }
                Stmt::Assign { target, value, .. } => {
                    self.ensure_local(*target, &value.rep);
                    self.predeclare_expr_locals(value);
                }
                Stmt::While { cond, body, .. } => {
                    self.predeclare_expr_locals(cond);
                    self.predeclare_block_locals(body);
                }
                Stmt::Return { value: Some(e), .. } | Stmt::Expr(e) => {
                    self.predeclare_expr_locals(e);
                }
                Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
            }
        }
        if let Some(t) = &block.tail {
            self.predeclare_expr_locals(t);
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
                for a in args {
                    self.predeclare_expr_locals(a);
                }
            }
            ExprKind::SwitchTag {
                scrutinee,
                arms,
                default,
                ..
            } => {
                self.predeclare_expr_locals(scrutinee);
                for arm in arms {
                    for (bopt, brep) in &arm.bindings {
                        if let Some(bid) = bopt {
                            self.ensure_local(*bid, brep);
                        }
                    }
                    self.predeclare_block_locals(&arm.body);
                }
                if let Some(d) = default {
                    self.predeclare_block_locals(d);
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
            ExprKind::Block(b) => self.predeclare_block_locals(b),
            ExprKind::Closure { captures, .. } => {
                for (_, _, _, ce) in captures {
                    self.predeclare_expr_locals(ce);
                }
            }
            ExprKind::Handle { arms, body, .. } => {
                for arm in arms {
                    for (_, _, _, ce) in &arm.captures {
                        self.predeclare_expr_locals(ce);
                    }
                }
                self.predeclare_block_locals(body);
            }
        }
    }

    pub fn ensure_local(&mut self, id: LocalId, rep: &PhysicalRep) -> u32 {
        if let Some(&idx) = self.locals.get(&id) {
            return idx;
        }
        let slot = self.fb.alloc_local(val_type(rep));
        self.locals.insert(id, slot);
        slot
    }

    /// ブロックを評価し、`val_type(&block.rep)` の値 1 個を必ずスタック上に残す。
    pub fn emit_block(&mut self, block: &Block) {
        let target_vt = val_type(&block.rep);
        self.emit_block_as(block, target_vt);
    }

    /// ブロックを評価し、指定した `target_vt` の値 1 個を必ずスタック上に残す。
    pub fn emit_block_as(&mut self, block: &Block, target_vt: ValType) {
        for s in &block.stmts {
            self.emit_stmt(s);
        }
        if let Some(tail) = &block.tail {
            self.emit_expr(tail);
            let tail_vt = val_type(&tail.rep);
            if tail_vt != target_vt {
                self.fb.drop().zero_const(target_vt);
            }
        } else {
            self.fb.zero_const(target_vt);
        }
    }

    pub fn emit_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let { id, rep, init, .. } => {
                let slot = self.ensure_local(*id, rep);
                self.emit_expr(init);
                let ivt = val_type(&init.rep);
                let tvt = val_type(rep);
                if ivt != tvt {
                    self.fb.drop().zero_const(tvt);
                }
                self.fb.local_set(slot);
            }
            Stmt::Assign { target, value, .. } => {
                let slot = self.locals[target];
                self.emit_expr(value);
                self.fb.local_set(slot);
            }
            Stmt::While { cond, body, .. } => {
                let d_break = self.ctrl_depth + 1;
                self.enter_block(BlockType::Empty);
                let d_cont = self.ctrl_depth + 1;
                self.enter_loop(BlockType::Empty);
                // 条件評価中の break/continue は外側のループへ飛ぶ（v0.1 loop_control.hb 意味論）
                self.emit_expr(cond);
                self.fb.op(0x45); // i32.eqz
                let br_out = self.ctrl_depth - d_break;
                self.fb.br_if(br_out);

                self.loops.push((d_break, d_cont));
                for s in &body.stmts {
                    self.emit_stmt(s);
                }
                if let Some(t) = &body.tail {
                    self.emit_expr(t);
                    self.fb.drop();
                }
                self.loops.pop();

                let br_back = self.ctrl_depth - d_cont;
                self.fb.br(br_back);
                self.leave_end();
                self.leave_end();
            }
            Stmt::Break { .. } => {
                if let Some(&(d_break, _)) = self.loops.last() {
                    let rel = self.ctrl_depth - d_break;
                    self.fb.br(rel);
                }
            }
            Stmt::Continue { .. } => {
                if let Some(&(_, d_cont)) = self.loops.last() {
                    let rel = self.ctrl_depth - d_cont;
                    self.fb.br(rel);
                }
            }
            Stmt::Return { value, .. } => {
                let rvt = self.ret_vt;
                if let Some(e) = value {
                    self.emit_expr(e);
                    if val_type(&e.rep) != rvt {
                        self.fb.drop().zero_const(rvt);
                    }
                } else {
                    self.fb.zero_const(rvt);
                }
                self.fb.return_();
            }
            Stmt::Expr(e) => {
                self.emit_expr(e);
                self.fb.drop();
            }
        }
    }
}

pub fn user_fn_sig(func: &Function) -> FuncSig {
    let mut params: Vec<ValType> = func.params.iter().map(|p| val_type(&p.rep)).collect();
    if func.takes_ctx {
        params.push(ValType::I32);
    }
    FuncSig {
        params,
        results: vec![val_type(&func.ret)],
    }
}

pub fn thunk_fn_sig(param_reps: &[PhysicalRep], ret_rep: &PhysicalRep) -> FuncSig {
    let mut params: Vec<ValType> = param_reps.iter().map(val_type).collect();
    params.push(ValType::I32); // ctx_in
    params.push(ValType::I32); // env_ptr
    FuncSig {
        params,
        results: vec![val_type(ret_rep)],
    }
}

pub fn build_main_export_wrapper(
    entry_id: FnId,
    entry_wasm_idx: u32,
    takes_ctx: bool,
    provides_console: bool,
    ret_vt: ValType,
    reset_idx: u32,
) -> Vec<u8> {
    let _ = entry_id;
    let mut fb = WasmFnBuilder::new(0);
    fb.call(reset_idx);
    if takes_ctx {
        let ctx_ptr = if provides_console {
            crate::layout::ROOT_CONSOLE_CTX_PTR as i32
        } else {
            0
        };
        fb.i32_const(ctx_ptr);
    }
    fb.call(entry_wasm_idx);
    let _ = ret_vt;
    fb.drop();
    fb.finish_body()
}
