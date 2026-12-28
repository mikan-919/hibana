//! Core IR 式の LIR ロワリング（制御構文・コレクション・ADT・クロージャ・`with` 効果ハンドラ）。

use crate::layout::{reg_class, vec_elem_stride};
use crate::lir::{Cond, GlobalSlot, LirAluOp, LirInst, MemWidth, RegClass, VReg};
use crate::lower::{LowerFnCtx, PendingThunk};
use hibana_core::{CmpOp, Expr, ExprKind, Lit, OverflowMode, PhysicalRep};
use hibana_span::{Error, R};

impl<'m, 'p> LowerFnCtx<'m, 'p> {
    pub fn lower_expr(&mut self, expr: &Expr) -> R<VReg> {
        let line = self.line_of(expr.span);
        let res_cls = reg_class(&expr.rep);
        if self.b.is_terminated() {
            return Ok(self.dummy_vreg(res_cls));
        }

        match &expr.kind {
            ExprKind::Lit(lit) => Ok(match lit {
                Lit::Unit => self.b.iconst(0),
                Lit::Bool(b) => self.b.iconst(i64::from(*b)),
                Lit::Int(n) => self.b.iconst(*n),
                Lit::Float(x) => self.b.fconst(*x),
                Lit::Str(s) => {
                    let off = self.m.pool.intern_str(s);
                    self.b.rodata_addr(off)
                }
            }),
            ExprKind::Local(id) => Ok(self.locals[id]),
            ExprKind::IntCast {
                expr: inner,
                to,
                mode,
                ..
            } => {
                let v = self.lower_expr(inner)?;
                if *mode == OverflowMode::Checked64 {
                    self.emit_checked_int_narrow(v, *to, line);
                }
                Ok(v)
            }
            ExprKind::IntNeg { expr: inner, mode } => {
                let v = self.lower_expr(inner)?;
                let ovf = (*mode == OverflowMode::Checked64).then(|| self.ovf_trap_block(line));
                let dst = self.b.gpr();
                self.b.emit(LirInst::IntNeg {
                    dst,
                    src: v,
                    trap_ovf: ovf,
                });
                if *mode == OverflowMode::Checked64
                    && let Some(ir) = expr.rep.as_int()
                {
                    self.emit_checked_int_narrow(dst, ir, line);
                }
                Ok(dst)
            }
            ExprKind::FloatNeg(inner) => {
                let v = self.lower_expr(inner)?;
                let dst = self.b.xmm();
                self.b.emit(LirInst::FloatNeg { dst, src: v });
                Ok(dst)
            }
            ExprKind::Not(inner) => {
                let v = self.lower_expr(inner)?;
                Ok(self.b.alu(LirAluOp::BitXor, v, self.b.iconst(1)))
            }
            ExprKind::IntBitNot(inner) => {
                let v = self.lower_expr(inner)?;
                Ok(self.b.alu(LirAluOp::BitXor, v, self.b.iconst(-1)))
            }
            ExprKind::IntU8Mask(inner) => {
                let v = self.lower_expr(inner)?;
                Ok(self.b.alu(LirAluOp::BitAnd, v, self.b.iconst(0xFF)))
            }
            ExprKind::IntBitBin { op, lhs, rhs } => {
                let lv = self.lower_expr(lhs)?;
                let rv = self.lower_expr(rhs)?;
                let alu = match op {
                    hibana_core::IntBitOp::And => LirAluOp::BitAnd,
                    hibana_core::IntBitOp::Or => LirAluOp::BitOr,
                    hibana_core::IntBitOp::Xor => LirAluOp::BitXor,
                    hibana_core::IntBitOp::Shl => LirAluOp::Shl,
                    hibana_core::IntBitOp::ShrU => LirAluOp::ShrU,
                    hibana_core::IntBitOp::Sar => LirAluOp::Sar,
                    hibana_core::IntBitOp::WrappingAdd => LirAluOp::Add,
                    hibana_core::IntBitOp::WrappingSub => LirAluOp::Sub,
                    hibana_core::IntBitOp::WrappingMul => LirAluOp::Imul,
                };
                Ok(self.b.alu(alu, lv, rv))
            }
            ExprKind::NativeSys { op, args, .. } => self.lower_native_sys(*op, args, line),
            ExprKind::IntBin {
                op, lhs, rhs, mode, ..
            } => self.lower_int_bin(*op, lhs, rhs, *mode, expr.rep.as_int(), line),
            ExprKind::FloatBin { op, lhs, rhs } => self.lower_float_bin(*op, lhs, rhs, line),
            ExprKind::IntPow { lhs, rhs, mode, .. } => {
                let lv = self.lower_expr(lhs)?;
                let rv = self.lower_expr(rhs)?;
                let chk = self.b.iconst(i64::from(*mode == OverflowMode::Checked64));
                let ln = self.b.iconst(i64::from(line));
                let out = self
                    .b
                    .call_gpr(self.m.syms.rt_int_pow, vec![lv, rv, chk, ln]);
                if *mode == OverflowMode::Checked64
                    && let Some(ir) = expr.rep.as_int()
                {
                    self.emit_checked_int_narrow(out, ir, line);
                }
                Ok(out)
            }
            ExprKind::FloatPow { lhs, rhs } => {
                let lv = self.lower_expr(lhs)?;
                let rv = self.lower_expr(rhs)?;
                let ln = self.b.iconst(i64::from(line));
                Ok(self.b.call_xmm(self.m.syms.rt_f64_pow, vec![lv, rv, ln]))
            }
            ExprKind::IntCmp { op, lhs, rhs, .. } => {
                let lv = self.lower_expr(lhs)?;
                let rv = self.lower_expr(rhs)?;
                let cond = match op {
                    CmpOp::Eq => Cond::Eq,
                    CmpOp::Ne => Cond::Ne,
                    CmpOp::Lt => Cond::Lt,
                    CmpOp::Le => Cond::Le,
                    CmpOp::Gt => Cond::Gt,
                    CmpOp::Ge => Cond::Ge,
                };
                Ok(self.b.icmp(cond, lv, rv))
            }
            ExprKind::FloatCmp { op, lhs, rhs } => {
                let lv = self.lower_expr(lhs)?;
                let rv = self.lower_expr(rhs)?;
                Ok(self.b.fcmp(*op, lv, rv))
            }
            ExprKind::BoolEq { eq, lhs, rhs } => {
                let lv = self.lower_expr(lhs)?;
                let rv = self.lower_expr(rhs)?;
                Ok(self.b.icmp(if *eq { Cond::Eq } else { Cond::Ne }, lv, rv))
            }
            ExprKind::StrCmp { op, lhs, rhs } => self.lower_str_cmp(*op, lhs, rhs),
            ExprKind::DeepEq { eq, lhs, rhs } => self.lower_deep_eq(*eq, lhs, rhs),
            ExprKind::And(lhs, rhs) => {
                let res = self.b.iconst(0);
                let lv = self.lower_expr(lhs)?;
                let eval_r = self.b.new_block();
                let done = self.b.new_block();
                self.b.br_if(lv, true, eval_r);
                self.b.jmp(done);

                self.b.switch_to(eval_r);
                let rv = self.lower_expr(rhs)?;
                self.b.mov(res, rv);
                self.b.jmp(done);

                self.b.switch_to(done);
                Ok(res)
            }
            ExprKind::Or(lhs, rhs) => {
                let res = self.b.iconst(1);
                let lv = self.lower_expr(lhs)?;
                let eval_r = self.b.new_block();
                let done = self.b.new_block();
                self.b.br_if(lv, false, eval_r);
                self.b.jmp(done);

                self.b.switch_to(eval_r);
                let rv = self.lower_expr(rhs)?;
                self.b.mov(res, rv);
                self.b.jmp(done);

                self.b.switch_to(done);
                Ok(res)
            }
            ExprKind::StrConcat(a, c) => {
                let av = self.lower_expr(a)?;
                let cv = self.lower_expr(c)?;
                Ok(self.b.call_gpr(self.m.syms.rt_str_concat, vec![av, cv]))
            }
            ExprKind::ToString(inner) => self.lower_to_string(inner),
            ExprKind::StrSplit { s, sep } => {
                let sv = self.lower_expr(s)?;
                let pv = self.lower_expr(sep)?;
                Ok(self.b.call_gpr(self.m.syms.rt_str_split, vec![sv, pv]))
            }
            ExprKind::StrSlice { s, start, end } => {
                let sv = self.lower_expr(s)?;
                let st = self.lower_expr(start)?;
                let en = self.lower_expr(end)?;
                let ln = self.b.iconst(i64::from(line));
                Ok(self
                    .b
                    .call_gpr(self.m.syms.rt_str_slice, vec![sv, st, en, ln]))
            }
            ExprKind::StrStartsWith { s, prefix } => {
                let sv = self.lower_expr(s)?;
                let pv = self.lower_expr(prefix)?;
                Ok(self
                    .b
                    .call_gpr(self.m.syms.rt_str_starts_with, vec![sv, pv]))
            }
            ExprKind::StrEndsWith { s, suffix } => {
                let sv = self.lower_expr(s)?;
                let pv = self.lower_expr(suffix)?;
                Ok(self.b.call_gpr(self.m.syms.rt_str_ends_with, vec![sv, pv]))
            }
            ExprKind::StrContains { s, needle } => {
                let sv = self.lower_expr(s)?;
                let nv = self.lower_expr(needle)?;
                Ok(self.b.call_gpr(self.m.syms.rt_str_contains, vec![sv, nv]))
            }
            ExprKind::StrIndexOf { s, needle, .. } => {
                let sv = self.lower_expr(s)?;
                let nv = self.lower_expr(needle)?;
                Ok(self.b.call_gpr(self.m.syms.rt_str_index_of, vec![sv, nv]))
            }
            ExprKind::StrChars(inner) => {
                let sv = self.lower_expr(inner)?;
                Ok(self.b.call_gpr(self.m.syms.rt_str_chars, vec![sv]))
            }
            ExprKind::StrCode(inner) => {
                let sv = self.lower_expr(inner)?;
                Ok(self.b.call_gpr(self.m.syms.rt_str_code, vec![sv]))
            }
            ExprKind::StrCharFromCode { code, .. } => {
                let cv = self.lower_expr(code)?;
                Ok(self.b.call_gpr(self.m.syms.rt_char_from_code, vec![cv]))
            }
            ExprKind::StrParseInt { s, .. } => {
                let sv = self.lower_expr(s)?;
                Ok(self.b.call_gpr(self.m.syms.rt_parse_int, vec![sv]))
            }
            ExprKind::StrParseFloat { s, .. } => {
                let sv = self.lower_expr(s)?;
                Ok(self.b.call_gpr(self.m.syms.rt_parse_float, vec![sv]))
            }
            ExprKind::StrToUtf8Bytes(inner) => {
                let sv = self.lower_expr(inner)?;
                Ok(self.b.call_gpr(self.m.syms.rt_str_to_utf8_bytes, vec![sv]))
            }
            ExprKind::StrFromUtf8Bytes { bytes, .. } => {
                let bv = self.lower_expr(bytes)?;
                let stride = match &bytes.rep {
                    PhysicalRep::Vec(elem) => i64::from(vec_elem_stride(elem)),
                    _ => 8,
                };
                let st_v = self.b.iconst(stride);
                Ok(self
                    .b
                    .call_gpr(self.m.syms.rt_str_from_utf8_bytes, vec![bv, st_v]))
            }
            ExprKind::IntToFloat(inner) => {
                let iv = self.lower_expr(inner)?;
                let dst = self.b.xmm();
                self.b.emit(LirInst::CvtI64ToF64 { dst, src: iv });
                Ok(dst)
            }
            ExprKind::FloatAbs(inner) => {
                let xv = self.lower_expr(inner)?;
                let bits = self.b.gpr();
                self.b.emit(LirInst::BitcastXmmToGpr { dst: bits, src: xv });
                let cleared =
                    self.b
                        .alu(LirAluOp::BitAnd, bits, self.b.iconst(0x7FFF_FFFF_FFFF_FFFF));
                let dst = self.b.xmm();
                self.b.emit(LirInst::BitcastGprToXmm { dst, src: cleared });
                Ok(dst)
            }
            ExprKind::FloatSqrt(inner) => {
                let xv = self.lower_expr(inner)?;
                let fz = self.b.fconst(0.0);
                let is_neg = self.b.fcmp(CmpOp::Lt, xv, fz);
                let trap = self.b.new_block();
                let ok = self.b.new_block();
                self.b.br_if(is_neg, true, trap);
                self.b.jmp(ok);

                self.b.switch_to(trap);
                self.emit_trap_msg(self.m.pool.msg_sqrt_neg, line);

                self.b.switch_to(ok);
                let dst = self.b.xmm();
                self.b.emit(LirInst::FloatSqrt { dst, src: xv });
                Ok(dst)
            }
            ExprKind::FloatFloor(inner) => {
                let xv = self.lower_expr(inner)?;
                let ln = self.b.iconst(i64::from(line));
                Ok(self.b.call_gpr(self.m.syms.rt_f64_floor, vec![xv, ln]))
            }
            ExprKind::FloatCeil(inner) => {
                let xv = self.lower_expr(inner)?;
                let ln = self.b.iconst(i64::from(line));
                Ok(self.b.call_gpr(self.m.syms.rt_f64_ceil, vec![xv, ln]))
            }
            ExprKind::FloatRound(inner) => {
                let xv = self.lower_expr(inner)?;
                let ln = self.b.iconst(i64::from(line));
                Ok(self.b.call_gpr(self.m.syms.rt_f64_round, vec![xv, ln]))
            }
            ExprKind::RefNew(inner) => {
                let iv = self.lower_expr(inner)?;
                let cell = self
                    .b
                    .call_gpr(self.m.syms.rt_alloc, vec![self.b.iconst(8)]);
                self.store_slot8(cell, 0, iv, &inner.rep);
                Ok(cell)
            }
            ExprKind::RefGet(inner) => {
                let cell = self.lower_expr(inner)?;
                Ok(self.load_slot8(cell, 0, &expr.rep))
            }
            ExprKind::RefSet { cell, value } => {
                let cv = self.lower_expr(cell)?;
                let vv = self.lower_expr(value)?;
                self.store_slot8(cv, 0, vv, &value.rep);
                Ok(self.b.iconst(0))
            }
            ExprKind::VecLit { elem_rep, elems } => {
                let stride = i64::from(vec_elem_stride(elem_rep));
                let mut vals = Vec::with_capacity(elems.len());
                for e in elems {
                    vals.push(self.lower_expr(e)?);
                }
                let n = self.b.iconst(elems.len() as i64);
                let data_bytes = self.b.iconst((elems.len() as i64) * stride);
                let data_ptr = self.b.call_gpr(self.m.syms.rt_alloc, vec![data_bytes]);
                for (i, v) in vals.into_iter().enumerate() {
                    if stride == 1 {
                        self.b.store(data_ptr, i as i32, v, MemWidth::U8);
                    } else {
                        self.store_slot8(data_ptr, (i * 8) as i32, v, elem_rep);
                    }
                }
                let hdr = self
                    .b
                    .call_gpr(self.m.syms.rt_alloc, vec![self.b.iconst(24)]);
                self.b.store(hdr, 0, n, MemWidth::U64);
                self.b.store(hdr, 8, n, MemWidth::U64);
                self.b.store(hdr, 16, data_ptr, MemWidth::U64);
                Ok(hdr)
            }
            ExprKind::VecLen(v) => {
                let vp = self.lower_expr(v)?;
                Ok(self.b.load(vp, 0, MemWidth::U64))
            }
            ExprKind::StrLen(s) => {
                let sp = self.lower_expr(s)?;
                Ok(self.b.call_gpr(self.m.syms.rt_str_len, vec![sp]))
            }
            ExprKind::VecGet {
                vec,
                index,
                proven_in_bounds,
            } => {
                let vp = self.lower_expr(vec)?;
                let idx = self.lower_expr(index)?;
                if !*proven_in_bounds {
                    let len = self.b.load(vp, 0, MemWidth::U64);
                    let oob = self.b.new_block();
                    let ok = self.b.new_block();
                    self.b.br_cmp(Cond::Lt, idx, self.b.iconst(0), oob);
                    self.b.br_cmp(Cond::Ge, idx, len, oob);
                    self.b.jmp(ok);

                    self.b.switch_to(oob);
                    self.emit_trap_msg(self.m.pool.msg_vec_oob, line);

                    self.b.switch_to(ok);
                }
                let data = self.b.load(vp, 16, MemWidth::U64);
                if vec_elem_stride(&expr.rep) == 1 {
                    Ok(self.b.load(self.b.add(data, idx), 0, MemWidth::U8))
                } else {
                    let ptr = self.b.add(data, self.b.mul_imm(idx, 8));
                    Ok(self.load_slot8(ptr, 0, &expr.rep))
                }
            }
            ExprKind::VecPush { vec, elem } => {
                let vp = self.lower_expr(vec)?;
                let ev = self.lower_expr(elem)?;
                let stride = self.b.iconst(i64::from(vec_elem_stride(&elem.rep)));
                let ebits = self.as_bits_gpr(ev, &elem.rep);
                Ok(self
                    .b
                    .call_gpr(self.m.syms.rt_vec_push, vec![vp, stride, ebits]))
            }
            ExprKind::VecSet {
                vec, index, elem, ..
            } => {
                let vp = self.lower_expr(vec)?;
                let idx = self.lower_expr(index)?;
                let ev = self.lower_expr(elem)?;
                let stride = self.b.iconst(i64::from(vec_elem_stride(&elem.rep)));
                let ebits = self.as_bits_gpr(ev, &elem.rep);
                let ln = self.b.iconst(i64::from(line));
                Ok(self
                    .b
                    .call_gpr(self.m.syms.rt_vec_set, vec![vp, stride, idx, ebits, ln]))
            }
            ExprKind::StructLit { fields, .. } => {
                let mut fvals = Vec::with_capacity(fields.len());
                for f in fields {
                    fvals.push((self.lower_expr(f)?, f.rep.clone()));
                }
                if fvals.is_empty() {
                    return Ok(self.b.iconst(0));
                }
                let sz = self.b.iconst((fvals.len() * 8) as i64);
                let ptr = self.b.call_gpr(self.m.syms.rt_alloc, vec![sz]);
                for (i, (v, rep)) in fvals.into_iter().enumerate() {
                    self.store_slot8(ptr, (i * 8) as i32, v, &rep);
                }
                Ok(ptr)
            }
            ExprKind::FieldGet {
                base, field_index, ..
            } => {
                let bp = self.lower_expr(base)?;
                Ok(self.load_slot8(bp, (field_index * 8) as i32, &expr.rep))
            }
            ExprKind::EnumLit {
                variant_index,
                fields,
                ..
            } => {
                let mut fvals = Vec::with_capacity(fields.len());
                for f in fields {
                    fvals.push((self.lower_expr(f)?, f.rep.clone()));
                }
                let sz = self.b.iconst(((1 + fvals.len()) * 8) as i64);
                let ptr = self.b.call_gpr(self.m.syms.rt_alloc, vec![sz]);
                self.b
                    .store(ptr, 0, self.b.iconst(*variant_index as i64), MemWidth::U64);
                for (i, (v, rep)) in fvals.into_iter().enumerate() {
                    self.store_slot8(ptr, ((1 + i) * 8) as i32, v, &rep);
                }
                Ok(ptr)
            }
            ExprKind::SwitchTag {
                scrutinee,
                arms,
                default,
                ..
            } => {
                let sv = self.lower_expr(scrutinee)?;
                let tag = self.b.load(sv, 0, MemWidth::U64);
                let res = self.dummy_vreg(res_cls);
                let done_blk = self.b.new_block();
                let arm_blks: Vec<_> = (0..arms.len()).map(|_| self.b.new_block()).collect();
                let def_blk = self.b.new_block();

                for (arm, &ablk) in arms.iter().zip(&arm_blks) {
                    self.b
                        .br_cmp(Cond::Eq, tag, self.b.iconst(arm.variant_index as i64), ablk);
                }
                self.b.jmp(def_blk);

                for (arm, ablk) in arms.iter().zip(arm_blks) {
                    self.b.switch_to(ablk);
                    for (fi, (lid_opt, frep)) in arm.bindings.iter().enumerate() {
                        if let Some(lid) = lid_opt {
                            let fv = self.load_slot8(sv, ((1 + fi) * 8) as i32, frep);
                            self.b.mov(self.locals[lid], fv);
                        }
                    }
                    let av = self.lower_block(&arm.body)?;
                    if !self.b.is_terminated() {
                        self.b.mov(res, av);
                        self.b.jmp(done_blk);
                    }
                }

                self.b.switch_to(def_blk);
                if let Some(def) = default {
                    let dv = self.lower_block(def)?;
                    if !self.b.is_terminated() {
                        self.b.mov(res, dv);
                        self.b.jmp(done_blk);
                    }
                } else {
                    self.emit_trap_msg(self.m.pool.msg_no_arm, line);
                }

                self.b.switch_to(done_blk);
                Ok(res)
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let cv = self.lower_expr(cond)?;
                let res = self.dummy_vreg(res_cls);
                let then_blk = self.b.new_block();
                let else_blk = self.b.new_block();
                let done_blk = self.b.new_block();

                self.b.br_if(cv, true, then_blk);
                self.b.jmp(else_blk);

                self.b.switch_to(then_blk);
                let tv = self.lower_block(then_branch)?;
                if !self.b.is_terminated() {
                    self.b.mov(res, tv);
                    self.b.jmp(done_blk);
                }

                self.b.switch_to(else_blk);
                if let Some(eb) = else_branch {
                    let ev = self.lower_block(eb)?;
                    if !self.b.is_terminated() {
                        self.b.mov(res, ev);
                        self.b.jmp(done_blk);
                    }
                } else {
                    self.b.jmp(done_blk);
                }

                self.b.switch_to(done_blk);
                Ok(res)
            }
            ExprKind::Block(blk) => self.lower_block(blk),
            ExprKind::CallDirect { callee, args } => {
                let mut avs = Vec::with_capacity(args.len() + 1);
                for a in args {
                    avs.push(self.lower_expr(a)?);
                }
                let callee_fn = self
                    .m
                    .program
                    .func(*callee)
                    .ok_or_else(|| Error::new("未定義の関数呼び出し"))?;
                let takes_ctx = callee_fn.takes_ctx;
                let sym = self.m.fn_syms[callee];
                if takes_ctx {
                    avs.push(self.current_ctx_or_root());
                }
                let out = match res_cls {
                    RegClass::Gpr => self.b.call_gpr(sym, avs),
                    RegClass::Xmm => self.b.call_xmm(sym, avs),
                };
                if takes_ctx {
                    self.emit_check_unwind();
                }
                Ok(out)
            }
            ExprKind::CallExtern { extern_id, .. } => {
                let name = self
                    .m
                    .program
                    .extern_fn(*extern_id)
                    .map_or("<extern>", |e| e.name.as_str());
                Err(Error::new(format!(
                    "extern 関数 {name} はスタンドアロンネイティブバックエンドではサポートされません"
                ))
                .at(expr.span))
            }
            ExprKind::AsyncSleep(ms_expr) => {
                let ms = self.lower_expr(ms_expr)?;
                let neg_blk = self.b.new_block();
                let ok_blk = self.b.new_block();
                self.b.br_cmp(Cond::Lt, ms, self.b.iconst(0), neg_blk);
                self.b.jmp(ok_blk);
                self.b.switch_to(neg_blk);
                self.emit_trap_msg(self.m.pool.msg_neg_sleep, line);
                self.b.switch_to(ok_blk);
                Ok(self.b.iconst(0))
            }
            ExprKind::AsyncYield => Ok(self.b.iconst(0)),
            ExprKind::ParallelAll { jobs, elem_rep } => self.lower_parallel_all(jobs, elem_rep),
            ExprKind::ParallelJoin {
                left,
                right,
                combine,
            } => self.lower_parallel_join(left, right, combine, res_cls),
            ExprKind::Closure {
                captures,
                params,
                ret,
                takes_ctx,
                body,
            } => {
                let env_ptr = self.emit_capture_env(captures)?;
                let thunk_sym = self.m.alloc_thunk_sym();
                let cap_meta: Vec<_> = captures
                    .iter()
                    .map(|(id, _, rep, _)| (*id, rep.clone()))
                    .collect();
                self.m.pending_thunks.push_back(PendingThunk {
                    sym: thunk_sym,
                    name: format!("__closure_{}", thunk_sym.0),
                    captures: cap_meta,
                    params: params.clone(),
                    ret: ret.clone(),
                    takes_ctx: *takes_ctx,
                    body: body.clone(),
                });
                let clos = self
                    .b
                    .call_gpr(self.m.syms.rt_alloc, vec![self.b.iconst(16)]);
                self.b
                    .store(clos, 0, self.b.sym_addr(thunk_sym), MemWidth::U64);
                self.b.store(clos, 8, env_ptr, MemWidth::U64);
                Ok(clos)
            }
            ExprKind::CallIndirect { callee, args } => {
                let clos = self.lower_expr(callee)?;
                let mut avs = Vec::with_capacity(args.len() + 2);
                for a in args {
                    avs.push(self.lower_expr(a)?);
                }
                let takes_ctx = matches!(
                    &callee.rep,
                    PhysicalRep::Fn {
                        takes_ctx: true,
                        ..
                    }
                );
                Ok(self.call_closure_val(clos, avs, res_cls, takes_ctx))
            }
            ExprKind::Perform { op, args } => self.lower_perform(&op.0, args, res_cls, line),
            ExprKind::Handle {
                handler_id,
                arms,
                body,
            } => self.lower_handle(*handler_id, arms, body, res_cls),
            ExprKind::Exit { handler_id, value } => {
                let v = self.lower_expr(value)?;
                let bits = self.as_bits_gpr(v, &value.rep);
                self.b.gstore(GlobalSlot::UnwindVal, bits);
                self.b.gstore(
                    GlobalSlot::UnwindHid,
                    self.b.iconst(i64::from(handler_id.0)),
                );
                self.b.gstore(GlobalSlot::UnwindActive, self.b.iconst(1));
                self.emit_propagate_unwind();
                Ok(self.dummy_vreg(res_cls))
            }
            ExprKind::Panic(msg_expr) => {
                let mv = self.lower_expr(msg_expr)?;
                self.b.call_void(
                    self.m.syms.rt_fail,
                    vec![mv, self.b.iconst(i64::from(line))],
                );
                self.b.emit(LirInst::TrapUnreachable);
                Ok(self.dummy_vreg(res_cls))
            }
        }
    }
}
