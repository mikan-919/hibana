//! WASM 式の数値キャスト・算術・スロット読み書き補助メソッド群。

use crate::emit_fn::{FnEmitCtx, PendingThunk, thunk_fn_sig};
use crate::encode::{BlockType, ValType};
use crate::layout::{G_UNWIND_ACTIVE, G_UNWIND_F64, G_UNWIND_HID, G_UNWIND_I64, val_type};
use hibana_core::{Expr, ExprKind, FloatBinOp, IntBinOp, IntRep, OverflowMode, PhysicalRep};

impl<'m, 'p> FnEmitCtx<'m, 'p> {
    pub(crate) fn emit_store_slot8(&mut self, base_local: u32, offset: u32, val_expr: &Expr) {
        self.fb.local_get(base_local);
        let vt = val_type(&val_expr.rep);
        match vt {
            ValType::I32 => {
                self.emit_expr(val_expr);
                if val_expr.rep == PhysicalRep::Int(IntRep::Int32) {
                    self.fb.op(0xAC); // sign-extend Int32
                } else {
                    self.fb.op(0xAD); // zero-extend UInt8/Bool/Ptr
                }
                self.fb.i64_store(offset);
            }
            ValType::I64 => {
                self.emit_expr(val_expr);
                self.fb.i64_store(offset);
            }
            ValType::F64 => {
                self.emit_expr(val_expr);
                self.fb.f64_store(offset);
            }
        }
    }

    pub(crate) fn emit_load_slot8(&mut self, offset: u32, vt: ValType) {
        match vt {
            ValType::I32 => {
                self.fb.i32_load(offset);
            }
            ValType::I64 => {
                self.fb.i64_load(offset);
            }
            ValType::F64 => {
                self.fb.f64_load(offset);
            }
        }
    }

    pub(crate) fn emit_expr_as_bits_i64(&mut self, expr: &Expr) {
        self.emit_expr(expr);
        match val_type(&expr.rep) {
            ValType::I32 => {
                if expr.rep == PhysicalRep::Int(IntRep::Int32) {
                    self.fb.op(0xAC);
                } else {
                    self.fb.op(0xAD);
                }
            }
            ValType::I64 => {}
            ValType::F64 => {
                self.fb.op(0xBD); // i64.reinterpret_f64
            }
        }
    }

    pub(crate) fn emit_expr_as_i64(&mut self, expr: &Expr) {
        self.emit_expr(expr);
        if val_type(&expr.rep) == ValType::I32 {
            if expr.rep == PhysicalRep::Int(IntRep::UInt8) {
                self.fb.op(0xAD);
            } else {
                self.fb.op(0xAC);
            }
        }
    }

    pub(crate) fn emit_expr_as_checked_index(&mut self, index: &Expr, line: i32) {
        self.emit_expr(index);
        if val_type(&index.rep) == ValType::I64 {
            let chk32 = self.m.rt.chk32;
            self.fb.i32_const(line).call(chk32);
        }
    }

    pub(crate) fn emit_int_cast(
        &mut self,
        from: IntRep,
        to: IntRep,
        mode: OverflowMode,
        line: i32,
    ) {
        let from_64 = matches!(from, IntRep::Int53 | IntRep::Int64);
        let to_64 = matches!(to, IntRep::Int53 | IntRep::Int64);
        let checked = mode == OverflowMode::Checked64;

        match (from_64, to_64) {
            (false, true) => {
                if from == IntRep::UInt8 {
                    self.fb.op(0xAD);
                } else {
                    self.fb.op(0xAC);
                }
            }
            (true, false) => {
                if checked {
                    let chk32 = self.m.rt.chk32;
                    self.fb.i32_const(line).call(chk32);
                    if to == IntRep::UInt8 {
                        let chku8 = self.m.rt.chku8;
                        self.fb.i32_const(line).call(chku8);
                    }
                } else {
                    self.fb.op(0xA7);
                }
            }
            (false, false) => {
                if checked && to == IntRep::UInt8 {
                    let chku8 = self.m.rt.chku8;
                    self.fb.i32_const(line).call(chku8);
                }
            }
            (true, true) => {
                if checked && to == IntRep::Int53 {
                    let chk53 = self.m.rt.chk53;
                    self.fb.i32_const(line).call(chk53);
                }
            }
        }
    }

    pub(crate) fn emit_i64_to_int_rep(&mut self, to: IntRep, mode: OverflowMode, line: i32) {
        let checked = mode == OverflowMode::Checked64;
        match to {
            IntRep::Int64 => {}
            IntRep::Int53 => {
                if checked {
                    let chk53 = self.m.rt.chk53;
                    self.fb.i32_const(line).call(chk53);
                }
            }
            IntRep::Int32 => {
                if checked {
                    let chk32 = self.m.rt.chk32;
                    self.fb.i32_const(line).call(chk32);
                } else {
                    self.fb.op(0xA7);
                }
            }
            IntRep::UInt8 => {
                if checked {
                    let chk32 = self.m.rt.chk32;
                    let chku8 = self.m.rt.chku8;
                    self.fb
                        .i32_const(line)
                        .call(chk32)
                        .i32_const(line)
                        .call(chku8);
                } else {
                    self.fb.op(0xA7);
                }
            }
        }
    }

    pub(crate) fn emit_int_neg(
        &mut self,
        inner: &Expr,
        rep: IntRep,
        mode: OverflowMode,
        line: i32,
    ) {
        let checked = mode == OverflowMode::Checked64;
        match rep {
            IntRep::Int64 => {
                self.emit_expr(inner);
                if checked {
                    let neg64 = self.m.rt.neg64_chk;
                    self.fb.i32_const(line).call(neg64);
                } else {
                    let tmp = self.fb.alloc_local(ValType::I64);
                    self.fb.local_set(tmp).i64_const(0).local_get(tmp).op(0x7D);
                }
            }
            IntRep::Int53 => {
                self.emit_expr(inner);
                let tmp = self.fb.alloc_local(ValType::I64);
                self.fb.local_set(tmp).i64_const(0).local_get(tmp).op(0x7D);
                if checked {
                    let chk53 = self.m.rt.chk53;
                    self.fb.i32_const(line).call(chk53);
                }
            }
            IntRep::Int32 | IntRep::UInt8 => {
                if checked {
                    self.emit_expr_as_i64(inner);
                    let tmp = self.fb.alloc_local(ValType::I64);
                    self.fb.local_set(tmp).i64_const(0).local_get(tmp).op(0x7D);
                    self.emit_i64_to_int_rep(rep, mode, line);
                } else {
                    self.emit_expr(inner);
                    let tmp = self.fb.alloc_local(ValType::I32);
                    self.fb.local_set(tmp).i32_const(0).local_get(tmp).op(0x6B);
                }
            }
        }
    }

    pub(crate) fn emit_int_bin(
        &mut self,
        op: IntBinOp,
        lhs: &Expr,
        rhs: &Expr,
        rep: IntRep,
        mode: OverflowMode,
        line: i32,
    ) {
        let checked = mode == OverflowMode::Checked64;
        if matches!(rep, IntRep::UInt8 | IntRep::Int32)
            && !checked
            && matches!(op, IntBinOp::Add | IntBinOp::Sub | IntBinOp::Mul)
        {
            self.emit_expr(lhs);
            self.emit_expr(rhs);
            let opc = match op {
                IntBinOp::Add => 0x6A,
                IntBinOp::Sub => 0x6B,
                IntBinOp::Mul => 0x6C,
                _ => unreachable!(),
            };
            self.fb.op(opc);
            return;
        }
        if matches!(rep, IntRep::Int53 | IntRep::Int64)
            && !checked
            && matches!(op, IntBinOp::Add | IntBinOp::Sub | IntBinOp::Mul)
        {
            self.emit_expr(lhs);
            self.emit_expr(rhs);
            let opc = match op {
                IntBinOp::Add => 0x7C,
                IntBinOp::Sub => 0x7D,
                IntBinOp::Mul => 0x7E,
                _ => unreachable!(),
            };
            self.fb.op(opc);
            return;
        }

        self.emit_expr_as_i64(lhs);
        self.emit_expr_as_i64(rhs);
        match op {
            IntBinOp::Add => {
                let h = self.m.rt.add64_chk;
                self.fb.i32_const(line).call(h);
            }
            IntBinOp::Sub => {
                let h = self.m.rt.sub64_chk;
                self.fb.i32_const(line).call(h);
            }
            IntBinOp::Mul => {
                let h = self.m.rt.mul64_chk;
                self.fb.i32_const(line).call(h);
            }
            IntBinOp::Div => {
                let h = self.m.rt.div64;
                self.fb
                    .i32_const(i32::from(checked))
                    .i32_const(line)
                    .call(h);
            }
            IntBinOp::Rem => {
                let h = self.m.rt.rem64;
                self.fb
                    .i32_const(i32::from(checked))
                    .i32_const(line)
                    .call(h);
            }
        }
        self.emit_i64_to_int_rep(rep, mode, line);
    }

    pub(crate) fn emit_float_bin(&mut self, op: FloatBinOp, lhs: &Expr, rhs: &Expr, line: i32) {
        let fchk = self.m.rt.fchk;
        match op {
            FloatBinOp::Add => {
                self.emit_expr(lhs);
                self.emit_expr(rhs);
                self.fb.op(0xA0).i32_const(line).call(fchk);
            }
            FloatBinOp::Sub => {
                self.emit_expr(lhs);
                self.emit_expr(rhs);
                self.fb.op(0xA1).i32_const(line).call(fchk);
            }
            FloatBinOp::Mul => {
                self.emit_expr(lhs);
                self.emit_expr(rhs);
                self.fb.op(0xA2).i32_const(line).call(fchk);
            }
            FloatBinOp::Div => {
                self.emit_expr(lhs);
                self.emit_expr(rhs);
                let fdiv = self.m.rt.fdiv;
                self.fb.i32_const(line).call(fdiv);
            }
            FloatBinOp::Rem => {
                let al = self.fb.alloc_local(ValType::F64);
                let bl = self.fb.alloc_local(ValType::F64);
                self.emit_expr(lhs);
                self.fb.local_set(al);
                self.emit_expr(rhs);
                self.fb.local_tee(bl).f64_const(0.0).op(0x61);
                self.enter_if(BlockType::Empty);
                let msg = self.m.pool.msg_div_zero as i32;
                let fail = self.m.rt.fail;
                self.fb.i32_const(msg).i32_const(line).call(fail);
                self.leave_end();
                let frem = self.m.rt.imp_frem.expect("imp_frem registered");
                self.fb
                    .local_get(al)
                    .local_get(bl)
                    .call(frem)
                    .i32_const(line)
                    .call(fchk);
            }
        }
    }

    pub(crate) fn emit_closure_or_effect(&mut self, expr: &Expr, out_vt: ValType, line: i32) {
        match &expr.kind {
            ExprKind::Closure {
                captures,
                params,
                ret,
                takes_ctx,
                body,
            } => {
                let alloc = self.m.rt.alloc;
                let env_ptr = self.fb.alloc_local(ValType::I32);
                if captures.is_empty() {
                    self.fb.i32_const(0).local_set(env_ptr);
                } else {
                    self.fb
                        .i32_const((captures.len() * 8) as i32)
                        .call(alloc)
                        .local_set(env_ptr);
                    for (i, (_, _, _, ce)) in captures.iter().enumerate() {
                        self.emit_store_slot8(env_ptr, (i * 8) as u32, ce);
                    }
                }
                let param_reps: Vec<PhysicalRep> = params.iter().map(|p| p.rep.clone()).collect();
                let sig = thunk_fn_sig(&param_reps, ret);
                let thunk_fn_idx = self.m.alloc_defined_fn(sig);
                let table_idx = self.m.register_table_fn(thunk_fn_idx);
                self.m.pending_thunks.push_back(PendingThunk {
                    func_idx: thunk_fn_idx,
                    captures: captures
                        .iter()
                        .map(|(id, _, r, _)| (*id, r.clone()))
                        .collect(),
                    params: params.clone(),
                    ret: ret.clone(),
                    takes_ctx: *takes_ctx,
                    body: body.clone(),
                });

                let clos_ptr = self.fb.alloc_local(ValType::I32);
                self.fb.i32_const(8).call(alloc).local_set(clos_ptr);
                self.fb
                    .local_get(clos_ptr)
                    .i32_const(table_idx as i32)
                    .i32_store(0);
                self.fb.local_get(clos_ptr).local_get(env_ptr).i32_store(4);
                self.fb.local_get(clos_ptr);
            }
            ExprKind::CallIndirect { callee, args } => {
                let clos = self.fb.alloc_local(ValType::I32);
                self.emit_expr(callee);
                self.fb.local_set(clos);
                let mut preps = Vec::with_capacity(args.len());
                for a in args {
                    preps.push(a.rep.clone());
                    self.emit_expr(a);
                }
                self.current_ctx_or_zero();
                let sig_idx = self.m.intern_sig(thunk_fn_sig(&preps, &expr.rep));
                self.fb
                    .local_get(clos)
                    .i32_load(4)
                    .local_get(clos)
                    .i32_load(0)
                    .call_indirect(sig_idx);
                self.emit_check_unwind();
            }
            ExprKind::Perform { op, args } => {
                let op_id = self.m.pool.intern_op_id(&op.0);
                let find_ctx = self.m.rt.find_ctx;
                let node = self.fb.alloc_local(ValType::I32);
                self.current_ctx_or_zero();
                self.fb
                    .i32_const(op_id)
                    .i32_const(line)
                    .call(find_ctx)
                    .local_set(node);

                let mut preps = Vec::with_capacity(args.len());
                for a in args {
                    preps.push(a.rep.clone());
                    self.emit_expr(a);
                }
                let sig_idx = self.m.intern_sig(thunk_fn_sig(&preps, &expr.rep));
                self.fb
                    .local_get(node)
                    .i32_load(12)
                    .local_get(node)
                    .i32_load(8)
                    .local_get(node)
                    .i32_load(4)
                    .call_indirect(sig_idx);
                self.emit_check_unwind();
            }
            ExprKind::Handle {
                handler_id,
                arms,
                body,
            } => {
                let alloc = self.m.rt.alloc;
                let outer_ctx = self.fb.alloc_local(ValType::I32);
                let inner_ctx = self.fb.alloc_local(ValType::I32);
                let res_local = self.fb.alloc_local(out_vt);

                self.current_ctx_or_zero();
                self.fb.local_tee(outer_ctx).local_set(inner_ctx);

                for arm in arms {
                    let env_ptr = self.fb.alloc_local(ValType::I32);
                    if arm.captures.is_empty() {
                        self.fb.i32_const(0).local_set(env_ptr);
                    } else {
                        self.fb
                            .i32_const((arm.captures.len() * 8) as i32)
                            .call(alloc)
                            .local_set(env_ptr);
                        for (i, (_, _, _, ce)) in arm.captures.iter().enumerate() {
                            self.emit_store_slot8(env_ptr, (i * 8) as u32, ce);
                        }
                    }
                    let preps: Vec<PhysicalRep> =
                        arm.params.iter().map(|p| p.rep.clone()).collect();
                    let sig = thunk_fn_sig(&preps, &arm.ret);
                    let thunk_fn_idx = self.m.alloc_defined_fn(sig);
                    let table_idx = self.m.register_table_fn(thunk_fn_idx);
                    self.m.pending_thunks.push_back(PendingThunk {
                        func_idx: thunk_fn_idx,
                        captures: arm
                            .captures
                            .iter()
                            .map(|(id, _, r, _)| (*id, r.clone()))
                            .collect(),
                        params: arm.params.clone(),
                        ret: arm.ret.clone(),
                        takes_ctx: true,
                        body: arm.body.clone(),
                    });

                    let op_id = self.m.pool.intern_op_id(&arm.op.0);
                    let node = self.fb.alloc_local(ValType::I32);
                    self.fb.i32_const(24).call(alloc).local_set(node);
                    self.fb.local_get(node).i32_const(op_id).i32_store(0);
                    self.fb
                        .local_get(node)
                        .i32_const(table_idx as i32)
                        .i32_store(4);
                    self.fb.local_get(node).local_get(env_ptr).i32_store(8);
                    self.fb.local_get(node).local_get(outer_ctx).i32_store(12);
                    self.fb.local_get(node).local_get(inner_ctx).i32_store(16);
                    self.fb.local_get(node).local_set(inner_ctx);
                }

                let saved_ctx = self.ctx_local;
                self.ctx_local = Some(inner_ctx);

                let d_catch = self.ctrl_depth + 1;
                self.enter_block(BlockType::Empty);
                self.handle_catches.push(d_catch);
                self.emit_block_as(body, out_vt);
                self.fb.local_set(res_local);
                self.handle_catches.pop();
                self.leave_end();

                self.ctx_local = saved_ctx;

                self.fb.global_get(G_UNWIND_ACTIVE);
                self.enter_if(BlockType::Empty);
                {
                    self.fb
                        .global_get(G_UNWIND_HID)
                        .i32_const(handler_id.0 as i32)
                        .op(0x46);
                    self.enter_if(BlockType::Empty);
                    {
                        self.fb.i32_const(0).global_set(G_UNWIND_ACTIVE);
                        match out_vt {
                            ValType::I32 => {
                                self.fb.global_get(G_UNWIND_I64).op(0xA7);
                            }
                            ValType::I64 => {
                                self.fb.global_get(G_UNWIND_I64);
                            }
                            ValType::F64 => {
                                self.fb.global_get(G_UNWIND_F64);
                            }
                        }
                        self.fb.local_set(res_local);
                    }
                    self.fb.else_();
                    {
                        if let Some(&outer_catch) = self.handle_catches.last() {
                            let rel = self.ctrl_depth - outer_catch;
                            self.fb.br(rel);
                        } else {
                            let rvt = self.ret_vt;
                            self.fb.zero_const(rvt).return_();
                        }
                    }
                    self.leave_end();
                }
                self.leave_end();

                self.fb.local_get(res_local);
            }
            ExprKind::Exit { handler_id, value } => {
                self.emit_expr(value);
                match val_type(&value.rep) {
                    ValType::I32 => {
                        if value.rep == PhysicalRep::Int(IntRep::Int32) {
                            self.fb.op(0xAC);
                        } else {
                            self.fb.op(0xAD);
                        }
                        self.fb.global_set(G_UNWIND_I64);
                    }
                    ValType::I64 => {
                        self.fb.global_set(G_UNWIND_I64);
                    }
                    ValType::F64 => {
                        self.fb.global_set(G_UNWIND_F64);
                    }
                }
                self.fb
                    .i32_const(handler_id.0 as i32)
                    .global_set(G_UNWIND_HID);
                self.fb.i32_const(1).global_set(G_UNWIND_ACTIVE);
                if let Some(&d_catch) = self.handle_catches.last() {
                    let rel = self.ctrl_depth - d_catch;
                    self.fb.br(rel);
                } else {
                    let rvt = self.ret_vt;
                    self.fb.zero_const(rvt).return_();
                }
                self.fb.zero_const(out_vt);
            }
            ExprKind::Panic(inner) => {
                let fail = self.m.rt.fail;
                if inner.rep == PhysicalRep::Str {
                    self.emit_expr(inner);
                } else {
                    let desc = self.m.pool.intern_desc(self.m.program, &inner.rep) as i32;
                    let show = self.m.rt.show_any;
                    self.emit_expr_as_bits_i64(inner);
                    self.fb.i32_const(desc).call(show);
                }
                self.fb.i32_const(line).call(fail).zero_const(out_vt);
            }
            _ => unreachable!(),
        }
    }
}
