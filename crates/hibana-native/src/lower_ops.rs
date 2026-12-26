//! Core IR 算術・文字列化・効果ハンドラ・並行プリミティブの LIR ロワリング補助。

use crate::layout::{reg_class, vec_elem_stride};
use crate::lir::{Cond, GlobalSlot, LirAluOp, LirF64Op, LirInst, MemWidth, RegClass, VReg};
use crate::lower::{LowerFnCtx, PendingThunk};
use hibana_core::{
    Block, CmpOp, Expr, FloatBinOp, HandlerArm, HandlerId, IntBinOp, IntRep, OverflowMode,
    PhysicalRep,
};
use hibana_span::{Error, R};

impl<'m, 'p> LowerFnCtx<'m, 'p> {
    pub(crate) fn lower_str_cmp(&mut self, op: CmpOp, lhs: &Expr, rhs: &Expr) -> R<VReg> {
        let lv = self.lower_expr(lhs)?;
        let rv = self.lower_expr(rhs)?;
        match op {
            CmpOp::Eq => Ok(self.b.call_gpr(self.m.syms.rt_str_eq, vec![lv, rv])),
            CmpOp::Ne => {
                let e = self.b.call_gpr(self.m.syms.rt_str_eq, vec![lv, rv]);
                Ok(self.b.alu(LirAluOp::BitXor, e, self.b.iconst(1)))
            }
            CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => {
                let c = self.b.call_gpr(self.m.syms.rt_str_cmp, vec![lv, rv]);
                let cond = match op {
                    CmpOp::Lt => Cond::Lt,
                    CmpOp::Le => Cond::Le,
                    CmpOp::Gt => Cond::Gt,
                    CmpOp::Ge => Cond::Ge,
                    _ => unreachable!(),
                };
                Ok(self.b.icmp(cond, c, self.b.iconst(0)))
            }
        }
    }

    pub(crate) fn lower_deep_eq(&mut self, eq: bool, lhs: &Expr, rhs: &Expr) -> R<VReg> {
        let lv = self.lower_expr(lhs)?;
        let rv = self.lower_expr(rhs)?;
        let raw_eq = match &lhs.rep {
            PhysicalRep::Unit | PhysicalRep::Never => self.b.iconst(1),
            PhysicalRep::Bool | PhysicalRep::Int(_) | PhysicalRep::Ref(_) => {
                self.b.icmp(Cond::Eq, lv, rv)
            }
            PhysicalRep::Float64 => self.b.fcmp(CmpOp::Eq, lv, rv),
            PhysicalRep::Str => self.b.call_gpr(self.m.syms.rt_str_eq, vec![lv, rv]),
            other => {
                let desc = self.m.pool.intern_desc(self.m.program, other);
                let dv = self.b.iconst(i64::from(desc));
                let lb = self.as_bits_gpr(lv, &lhs.rep);
                let rb = self.as_bits_gpr(rv, &rhs.rep);
                self.b
                    .call_gpr(self.m.syms.rt_deep_eq_any, vec![dv, lb, rb])
            }
        };
        if eq {
            Ok(raw_eq)
        } else {
            Ok(self.b.alu(LirAluOp::BitXor, raw_eq, self.b.iconst(1)))
        }
    }

    pub(crate) fn lower_to_string(&mut self, inner: &Expr) -> R<VReg> {
        let iv = self.lower_expr(inner)?;
        match &inner.rep {
            PhysicalRep::Str => Ok(iv),
            PhysicalRep::Int(_) => Ok(self.b.call_gpr(self.m.syms.rt_i64_to_str, vec![iv])),
            PhysicalRep::Float64 => {
                let bits = self.as_bits_gpr(iv, &inner.rep);
                Ok(self.b.call_gpr(self.m.syms.rt_f64_to_str, vec![bits]))
            }
            PhysicalRep::Bool => {
                let res = self.b.gpr();
                let bt = self.b.new_block();
                let bf = self.b.new_block();
                let dn = self.b.new_block();
                self.b.br_if(iv, true, bt);
                self.b.jmp(bf);
                self.b.switch_to(bt);
                self.b.mov(res, self.b.rodata_addr(self.m.pool.str_true));
                self.b.jmp(dn);
                self.b.switch_to(bf);
                self.b.mov(res, self.b.rodata_addr(self.m.pool.str_false));
                self.b.jmp(dn);
                self.b.switch_to(dn);
                Ok(res)
            }
            PhysicalRep::Unit => Ok(self.b.rodata_addr(self.m.pool.str_unit)),
            other => {
                let desc = self.m.pool.intern_desc(self.m.program, other);
                let dv = self.b.iconst(i64::from(desc));
                let bits = self.as_bits_gpr(iv, other);
                Ok(self.b.call_gpr(self.m.syms.rt_show_any, vec![dv, bits]))
            }
        }
    }

    pub(crate) fn lower_parallel_all(&mut self, jobs: &Expr, elem_rep: &PhysicalRep) -> R<VReg> {
        let jvec = self.lower_expr(jobs)?;
        let len = self.b.load(jvec, 0, MemWidth::U64);
        let jdata = self.b.load(jvec, 16, MemWidth::U64);
        let stride = i64::from(vec_elem_stride(elem_rep));
        let out_bytes = self.b.mul_imm(len, stride);
        let out_data = self.b.call_gpr(self.m.syms.rt_alloc, vec![out_bytes]);
        let hdr = self
            .b
            .call_gpr(self.m.syms.rt_alloc, vec![self.b.iconst(24)]);
        self.b.store(hdr, 0, len, MemWidth::U64);
        self.b.store(hdr, 8, len, MemWidth::U64);
        self.b.store(hdr, 16, out_data, MemWidth::U64);

        let i = self.b.iconst(0);
        let cond_b = self.b.new_block();
        let body_b = self.b.new_block();
        let done_b = self.b.new_block();
        self.b.jmp(cond_b);

        self.b.switch_to(cond_b);
        self.b.br_cmp(Cond::Below, i, len, body_b);
        self.b.jmp(done_b);

        self.b.switch_to(body_b);
        let clos = self
            .b
            .load(self.b.add(jdata, self.b.mul_imm(i, 8)), 0, MemWidth::U64);
        let code_p = self.b.load(clos, 0, MemWidth::U64);
        let env_p = self.b.load(clos, 8, MemWidth::U64);
        let ctx_p = self.current_ctx_or_root();
        let ev = self.b.new_vreg(reg_class(elem_rep));
        self.b.emit(LirInst::CallIndirect {
            dst: Some(ev),
            callee: code_p,
            args: vec![ctx_p, env_p],
        });
        self.emit_check_unwind();
        if stride == 1 {
            self.b.store(self.b.add(out_data, i), 0, ev, MemWidth::U8);
        } else {
            let slot = self.b.add(out_data, self.b.mul_imm(i, 8));
            self.store_slot8(slot, 0, ev, elem_rep);
        }
        self.b.mov(i, self.b.add_imm(i, 1));
        self.b.jmp(cond_b);

        self.b.switch_to(done_b);
        Ok(hdr)
    }

    pub(crate) fn lower_parallel_join(
        &mut self,
        left: &Expr,
        right: &Expr,
        combine: &Expr,
        res_cls: RegClass,
    ) -> R<VReg> {
        let lc = self.lower_expr(left)?;
        let rc = self.lower_expr(right)?;
        let cc = self.lower_expr(combine)?;
        let l_ret = fn_ret_rep(&left.rep)?;
        let r_ret = fn_ret_rep(&right.rep)?;

        let lv = self.call_closure_val(lc, vec![], reg_class(&l_ret), true);
        let rv = self.call_closure_val(rc, vec![], reg_class(&r_ret), true);
        let comb_takes_ctx = matches!(
            &combine.rep,
            PhysicalRep::Fn {
                takes_ctx: true,
                ..
            }
        );
        Ok(self.call_closure_val(cc, vec![lv, rv], res_cls, comb_takes_ctx))
    }

    pub(crate) fn lower_perform(
        &mut self,
        op_name: &str,
        args: &[Expr],
        res_cls: RegClass,
        line: u32,
    ) -> R<VReg> {
        let mut avs = Vec::with_capacity(args.len() + 2);
        for a in args {
            avs.push(self.lower_expr(a)?);
        }
        let cur_ctx = self.current_ctx_or_root();
        let op_id = self.b.iconst(self.m.pool.intern_op_id(op_name));
        let node = self
            .b
            .call_gpr(self.m.syms.rt_find_ctx, vec![cur_ctx, op_id]);

        let unhand_blk = self.b.new_block();
        let found_blk = self.b.new_block();
        let root_con_blk = self.b.new_block();
        let arm_call_blk = self.b.new_block();
        let done_blk = self.b.new_block();
        let res = self.dummy_vreg(res_cls);

        self.b.br_if(node, true, found_blk);
        self.b.jmp(unhand_blk);

        self.b.switch_to(unhand_blk);
        if self.m.program.entry_provides_console {
            match op_name {
                "Stderr::eprintln" if avs.len() == 1 => {
                    let r = self.b.call_gpr(self.m.syms.rt_eprintln, vec![avs[0]]);
                    self.b.mov(res, r);
                    self.b.jmp(done_blk);
                }
                "Env::args" => {
                    let r = self.b.call_gpr(self.m.syms.rt_env_args, vec![]);
                    self.b.mov(res, r);
                    self.b.jmp(done_blk);
                }
                "Env::var" if avs.len() == 1 => {
                    let r = self.b.call_gpr(self.m.syms.rt_env_var, vec![avs[0]]);
                    self.b.mov(res, r);
                    self.b.jmp(done_blk);
                }
                "Env::exit" if avs.len() == 1 => {
                    let code_u8 = self.b.alu(LirAluOp::BitAnd, avs[0], self.b.iconst(0xFF));
                    self.b.call_void(self.m.syms.os_exit, vec![code_u8]);
                    self.b.emit(LirInst::TrapUnreachable);
                }
                "Fs::exists" if avs.len() == 1 => {
                    let r = self.b.call_gpr(self.m.syms.rt_fs_exists, vec![avs[0]]);
                    self.b.mov(res, r);
                    self.b.jmp(done_blk);
                }
                "Fs::read_bytes" if avs.len() == 1 => {
                    let ln = self.b.iconst(i64::from(line));
                    let r = self
                        .b
                        .call_gpr(self.m.syms.rt_fs_read_bytes, vec![avs[0], ln]);
                    self.b.mov(res, r);
                    self.b.jmp(done_blk);
                }
                "Fs::read_text" if avs.len() == 1 => {
                    let ln = self.b.iconst(i64::from(line));
                    let r = self
                        .b
                        .call_gpr(self.m.syms.rt_fs_read_text, vec![avs[0], ln]);
                    self.b.mov(res, r);
                    self.b.jmp(done_blk);
                }
                "Fs::write_text" if avs.len() == 2 => {
                    let ln = self.b.iconst(i64::from(line));
                    let r = self
                        .b
                        .call_gpr(self.m.syms.rt_fs_write_text, vec![avs[0], avs[1], ln]);
                    self.b.mov(res, r);
                    self.b.jmp(done_blk);
                }
                "Fs::write_bytes" if avs.len() == 2 => {
                    let stride = match &args[1].rep {
                        PhysicalRep::Vec(elem) => i64::from(vec_elem_stride(elem)),
                        _ => 8,
                    };
                    let st_v = self.b.iconst(stride);
                    let ln = self.b.iconst(i64::from(line));
                    let r = self.b.call_gpr(
                        self.m.syms.rt_fs_write_bytes,
                        vec![avs[0], avs[1], st_v, ln],
                    );
                    self.b.mov(res, r);
                    self.b.jmp(done_blk);
                }
                "Http::send" if avs.len() == 1 => {
                    if let Some(nh_fid) = self.m.program.native_http_handler {
                        let nh_sym = self.m.fn_syms[&nh_fid];
                        let mut call_args = vec![avs[0]];
                        if self.m.program.func(nh_fid).is_some_and(|f| f.takes_ctx) {
                            call_args.push(self.b.rodata_addr(crate::layout::ROOT_CONSOLE_CTX_OFF));
                        }
                        let r = self.b.call_gpr(nh_sym, call_args);
                        self.b.mov(res, r);
                        self.b.jmp(done_blk);
                    } else {
                        self.emit_trap_msg(self.m.pool.msg_unhandled_op, line);
                    }
                }
                _ => self.emit_trap_msg(self.m.pool.msg_unhandled_op, line),
            }
        } else {
            self.emit_trap_msg(self.m.pool.msg_unhandled_op, line);
        }

        self.b.switch_to(found_blk);
        let code_p = self.b.load(node, 8, MemWidth::U64);
        self.b.br_if(code_p, false, root_con_blk);
        self.b.jmp(arm_call_blk);

        self.b.switch_to(root_con_blk);
        if let Some(&msg_v) = avs.first() {
            let _ = self.b.call_gpr(self.m.syms.rt_println, vec![msg_v]);
            self.b.jmp(done_blk);
        } else {
            self.emit_trap_msg(self.m.pool.msg_unhandled_op, line);
        }

        self.b.switch_to(arm_call_blk);
        let env_p = self.b.load(node, 16, MemWidth::U64);
        let outer_c = self.b.load(node, 24, MemWidth::U64);
        avs.push(outer_c);
        avs.push(env_p);
        let arm_out = self.b.new_vreg(res_cls);
        self.b.emit(LirInst::CallIndirect {
            dst: Some(arm_out),
            callee: code_p,
            args: avs,
        });
        self.emit_check_unwind();
        self.b.mov(res, arm_out);
        self.b.jmp(done_blk);

        self.b.switch_to(done_blk);
        Ok(res)
    }

    pub(crate) fn lower_handle(
        &mut self,
        handler_id: HandlerId,
        arms: &[HandlerArm],
        body: &Block,
        res_cls: RegClass,
    ) -> R<VReg> {
        let outer_ctx = self.current_ctx_or_root();
        let mut chain = outer_ctx;
        for arm in arms.iter().rev() {
            let env_ptr = self.emit_capture_env(&arm.captures)?;
            let thunk_sym = self.m.alloc_thunk_sym();
            let cap_meta: Vec<_> = arm
                .captures
                .iter()
                .map(|(id, _, rep, _)| (*id, rep.clone()))
                .collect();
            self.m.pending_thunks.push_back(PendingThunk {
                sym: thunk_sym,
                name: format!("__handler_{}_{}", handler_id.0, thunk_sym.0),
                captures: cap_meta,
                params: arm.params.clone(),
                ret: arm.ret.clone(),
                takes_ctx: true,
                body: arm.body.clone(),
            });
            let op_id = self.b.iconst(self.m.pool.intern_op_id(&arm.op.0));
            let code_addr = self.b.sym_addr(thunk_sym);
            let node = self
                .b
                .call_gpr(self.m.syms.rt_alloc, vec![self.b.iconst(40)]);
            self.b.store(node, 0, op_id, MemWidth::U64);
            self.b.store(node, 8, code_addr, MemWidth::U64);
            self.b.store(node, 16, env_ptr, MemWidth::U64);
            self.b.store(node, 24, outer_ctx, MemWidth::U64);
            self.b.store(node, 32, chain, MemWidth::U64);
            chain = node;
        }

        let res = self.dummy_vreg(res_cls);
        let catch_blk = self.b.new_block();
        let matched_blk = self.b.new_block();
        let rethrow_blk = self.b.new_block();
        let done_blk = self.b.new_block();

        let saved_ctx = self.ctx_vreg;
        self.ctx_vreg = Some(chain);
        self.handle_catches.push(catch_blk);
        let body_val = self.lower_block(body)?;
        self.handle_catches.pop();
        self.ctx_vreg = saved_ctx;

        if !self.b.is_terminated() {
            self.b.mov(res, body_val);
            self.b.jmp(done_blk);
        }

        self.b.switch_to(catch_blk);
        let uhid = self.b.gload(GlobalSlot::UnwindHid);
        self.b.br_cmp(
            Cond::Eq,
            uhid,
            self.b.iconst(i64::from(handler_id.0)),
            matched_blk,
        );
        self.b.jmp(rethrow_blk);

        self.b.switch_to(matched_blk);
        self.b.gstore(GlobalSlot::UnwindActive, self.b.iconst(0));
        let raw_v = self.b.gload(GlobalSlot::UnwindVal);
        self.b.mov(res, self.unbox_bits_gpr(raw_v, res_cls));
        self.b.jmp(done_blk);

        self.b.switch_to(rethrow_blk);
        self.emit_propagate_unwind();

        self.b.switch_to(done_blk);
        Ok(res)
    }

    pub(crate) fn lower_int_bin(
        &mut self,
        op: IntBinOp,
        lhs: &Expr,
        rhs: &Expr,
        mode: OverflowMode,
        target_rep: Option<IntRep>,
        line: u32,
    ) -> R<VReg> {
        let lv = self.lower_expr(lhs)?;
        let rv = self.lower_expr(rhs)?;
        let checked = mode == OverflowMode::Checked64;

        match op {
            IntBinOp::Add | IntBinOp::Sub | IntBinOp::Mul => {
                let lop = match op {
                    IntBinOp::Add => LirAluOp::Add,
                    IntBinOp::Sub => LirAluOp::Sub,
                    IntBinOp::Mul => LirAluOp::Imul,
                    _ => unreachable!(),
                };
                let ovf = checked.then(|| self.ovf_trap_block(line));
                let out = self.b.alu_ovf(lop, lv, rv, ovf);
                if checked && let Some(ir) = target_rep {
                    self.emit_checked_int_narrow(out, ir, line);
                }
                Ok(out)
            }
            IntBinOp::Div | IntBinOp::Rem => {
                let is_rem = op == IntBinOp::Rem;
                let div_zero = self.b.new_block();
                let chk_min = self.b.new_block();
                let chk_neg1 = self.b.new_block();
                let min_neg1_blk = self.b.new_block();
                let do_idiv = self.b.new_block();
                let done_blk = self.b.new_block();

                self.b.br_if(rv, false, div_zero);
                self.b.jmp(chk_min);

                self.b.switch_to(div_zero);
                self.emit_trap_msg(self.m.pool.msg_div_zero, line);

                self.b.switch_to(chk_min);
                self.b
                    .br_cmp(Cond::Eq, lv, self.b.iconst(i64::MIN), chk_neg1);
                self.b.jmp(do_idiv);

                self.b.switch_to(chk_neg1);
                self.b.br_cmp(Cond::Eq, rv, self.b.iconst(-1), min_neg1_blk);
                self.b.jmp(do_idiv);

                let res = self.b.gpr();
                self.b.switch_to(min_neg1_blk);
                if checked {
                    let ovf = self.ovf_trap_block(line);
                    self.b.jmp(ovf);
                } else {
                    self.b
                        .mov(res, self.b.iconst(if is_rem { 0 } else { i64::MIN }));
                    self.b.jmp(done_blk);
                }

                self.b.switch_to(do_idiv);
                let q_or_r = if is_rem {
                    self.b.srem(lv, rv)
                } else {
                    self.b.sdiv(lv, rv)
                };
                self.b.mov(res, q_or_r);
                self.b.jmp(done_blk);

                self.b.switch_to(done_blk);
                if checked && let Some(ir) = target_rep {
                    self.emit_checked_int_narrow(res, ir, line);
                }
                Ok(res)
            }
        }
    }

    pub(crate) fn lower_float_bin(
        &mut self,
        op: FloatBinOp,
        lhs: &Expr,
        rhs: &Expr,
        line: u32,
    ) -> R<VReg> {
        let lv = self.lower_expr(lhs)?;
        let rv = self.lower_expr(rhs)?;
        if op == FloatBinOp::Rem {
            let ln = self.b.iconst(i64::from(line));
            return Ok(self.b.call_xmm(self.m.syms.rt_f64_rem, vec![lv, rv, ln]));
        }
        if op == FloatBinOp::Div {
            let fzero = self.b.fconst(0.0);
            let is_z = self.b.fcmp(CmpOp::Eq, rv, fzero);
            let divz_blk = self.b.new_block();
            let do_div = self.b.new_block();
            self.b.br_if(is_z, true, divz_blk);
            self.b.jmp(do_div);

            self.b.switch_to(divz_blk);
            self.emit_trap_msg(self.m.pool.msg_div_zero, line);

            self.b.switch_to(do_div);
        }
        let lop = match op {
            FloatBinOp::Add => LirF64Op::Add,
            FloatBinOp::Sub => LirF64Op::Sub,
            FloatBinOp::Mul => LirF64Op::Mul,
            FloatBinOp::Div => LirF64Op::Div,
            FloatBinOp::Rem => unreachable!(),
        };
        let res = self.b.falu(lop, lv, rv);
        let fin = self.b.gpr();
        self.b.emit(LirInst::FloatIsFinite { dst: fin, src: res });
        let ok_blk = self.b.new_block();
        let trap_blk = self.b.new_block();
        self.b.br_if(fin, true, ok_blk);
        self.b.jmp(trap_blk);

        self.b.switch_to(trap_blk);
        self.emit_trap_msg(self.m.pool.msg_non_finite, line);

        self.b.switch_to(ok_blk);
        Ok(res)
    }

    pub(crate) fn emit_checked_int_narrow(&mut self, v: VReg, to: IntRep, line: u32) {
        let (lo, hi) = match to {
            IntRep::Int64 => return,
            IntRep::Int53 => (-9_007_199_254_740_991i64, 9_007_199_254_740_991i64),
            IntRep::Int32 => (i64::from(i32::MIN), i64::from(i32::MAX)),
            IntRep::UInt8 => (0, 255),
        };
        let ovf = self.ovf_trap_block(line);
        let ok = self.b.new_block();
        self.b.br_cmp(Cond::Lt, v, self.b.iconst(lo), ovf);
        self.b.br_cmp(Cond::Gt, v, self.b.iconst(hi), ovf);
        self.b.jmp(ok);
        self.b.switch_to(ok);
    }

    pub(crate) fn as_bits_gpr(&self, v: VReg, rep: &PhysicalRep) -> VReg {
        match reg_class(rep) {
            RegClass::Gpr => v,
            RegClass::Xmm => {
                let d = self.b.gpr();
                self.b.emit(LirInst::BitcastXmmToGpr { dst: d, src: v });
                d
            }
        }
    }

    pub(crate) fn unbox_bits_gpr(&self, bits: VReg, cls: RegClass) -> VReg {
        match cls {
            RegClass::Gpr => bits,
            RegClass::Xmm => {
                let d = self.b.xmm();
                self.b.emit(LirInst::BitcastGprToXmm { dst: d, src: bits });
                d
            }
        }
    }

    pub(crate) fn store_slot8(&self, base: VReg, disp: i32, val: VReg, rep: &PhysicalRep) {
        let w = match reg_class(rep) {
            RegClass::Xmm => MemWidth::F64,
            RegClass::Gpr => MemWidth::U64,
        };
        self.b.store(base, disp, val, w);
    }

    pub(crate) fn load_slot8(&self, base: VReg, disp: i32, rep: &PhysicalRep) -> VReg {
        let w = match reg_class(rep) {
            RegClass::Xmm => MemWidth::F64,
            RegClass::Gpr => MemWidth::U64,
        };
        self.b.load(base, disp, w)
    }

    pub(crate) fn emit_capture_env(
        &mut self,
        captures: &[(hibana_core::LocalId, String, PhysicalRep, Expr)],
    ) -> R<VReg> {
        if captures.is_empty() {
            return Ok(self.b.iconst(0));
        }
        let mut cvals = Vec::with_capacity(captures.len());
        for (_, _, crep, cexpr) in captures {
            cvals.push((self.lower_expr(cexpr)?, crep.clone()));
        }
        let sz = self.b.iconst((cvals.len() * 8) as i64);
        let env = self.b.call_gpr(self.m.syms.rt_alloc, vec![sz]);
        for (i, (v, rep)) in cvals.into_iter().enumerate() {
            self.store_slot8(env, (i * 8) as i32, v, &rep);
        }
        Ok(env)
    }

    pub(crate) fn call_closure_val(
        &self,
        clos: VReg,
        mut args: Vec<VReg>,
        ret_cls: RegClass,
        takes_ctx: bool,
    ) -> VReg {
        let code_p = self.b.load(clos, 0, MemWidth::U64);
        let env_p = self.b.load(clos, 8, MemWidth::U64);
        let ctx_p = self.current_ctx_or_root();
        args.push(ctx_p);
        args.push(env_p);
        let dst = self.b.new_vreg(ret_cls);
        self.b.emit(LirInst::CallIndirect {
            dst: Some(dst),
            callee: code_p,
            args,
        });
        if takes_ctx {
            self.emit_check_unwind();
        }
        dst
    }
}

fn fn_ret_rep(rep: &PhysicalRep) -> R<PhysicalRep> {
    match rep {
        PhysicalRep::Fn { ret, .. } => Ok((**ret).clone()),
        _ => Err(Error::new("ParallelJoin の引数に関数表現が必要です")),
    }
}
