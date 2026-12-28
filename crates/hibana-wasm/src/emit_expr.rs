//! Core IR 式（`ExprKind`）のアンボクシング WASM バイトコード生成。

use crate::emit_fn::{FnEmitCtx, thunk_fn_sig};
use crate::encode::{BlockType, ValType};
use crate::layout::{val_type, vec_elem_stride};
use hibana_core::{CmpOp, Expr, ExprKind, IntRep, Lit, OverflowMode, PhysicalRep};

impl<'m, 'p> FnEmitCtx<'m, 'p> {
    /// 式を評価し、`val_type(&expr.rep)` の値 1 個を必ず WASM オペランドスタックに残す。
    pub fn emit_expr(&mut self, expr: &Expr) {
        let line = expr.span.start.line as i32;
        let out_vt = val_type(&expr.rep);
        match &expr.kind {
            ExprKind::Lit(lit) => match lit {
                Lit::Unit => {
                    self.fb.i32_const(0);
                }
                Lit::Bool(b) => {
                    self.fb.i32_const(i32::from(*b));
                }
                Lit::Int(n) => match out_vt {
                    ValType::I32 => {
                        self.fb.i32_const(*n as i32);
                    }
                    ValType::I64 => {
                        self.fb.i64_const(*n);
                    }
                    ValType::F64 => unreachable!(),
                },
                Lit::Float(x) => {
                    if !x.is_finite() {
                        let msg = self.m.pool.msg_non_finite as i32;
                        let fail = self.m.rt.fail;
                        self.fb.i32_const(msg).i32_const(line).call(fail);
                        self.fb.f64_const(0.0);
                    } else {
                        self.fb.f64_const(*x);
                    }
                }
                Lit::Str(s) => {
                    let ptr = self.m.pool.intern_str(s) as i32;
                    self.fb.i32_const(ptr);
                }
            },
            ExprKind::Local(id) => {
                let slot = self.locals[id];
                self.fb.local_get(slot);
            }
            ExprKind::IntCast {
                expr: inner,
                from,
                to,
                mode,
            } => {
                self.emit_expr(inner);
                self.emit_int_cast(*from, *to, *mode, line);
            }
            ExprKind::IntNeg { expr: inner, mode } => {
                let rep = expr.rep.as_int().unwrap_or(IntRep::Int64);
                self.emit_int_neg(inner, rep, *mode, line);
            }
            ExprKind::FloatNeg(inner) => {
                self.emit_expr(inner);
                let fchk = self.m.rt.fchk;
                self.fb.op(0x9A).i32_const(line).call(fchk); // f64.neg
            }
            ExprKind::Not(inner) => {
                self.emit_expr(inner);
                self.fb.op(0x45); // i32.eqz
            }
            ExprKind::IntBitNot(inner) => {
                self.emit_expr_as_i64(inner);
                self.fb.i64_const(-1).op(0x85); // i64.xor
            }
            ExprKind::IntU8Mask(inner) => {
                self.emit_expr_as_i64(inner);
                self.fb.i64_const(0xFF).op(0x83).op(0xA7); // i64.and -> i32.wrap_i64
            }
            ExprKind::IntBitBin { op, lhs, rhs } => {
                self.emit_expr_as_i64(lhs);
                self.emit_expr_as_i64(rhs);
                let opc = match op {
                    hibana_core::IntBitOp::And => 0x83,
                    hibana_core::IntBitOp::Or => 0x84,
                    hibana_core::IntBitOp::Xor => 0x85,
                    hibana_core::IntBitOp::Shl => 0x86,
                    hibana_core::IntBitOp::ShrU => 0x88,
                    hibana_core::IntBitOp::Sar => 0x87,
                    hibana_core::IntBitOp::WrappingAdd => 0x7C,
                    hibana_core::IntBitOp::WrappingSub => 0x7D,
                    hibana_core::IntBitOp::WrappingMul => 0x7E,
                };
                self.fb.op(opc);
            }
            ExprKind::NativeSys { .. } => {
                let msg = self.m.pool.msg_unhandled_op as i32;
                let fail = self.m.rt.fail;
                let out_vt = crate::layout::val_type(&expr.rep);
                self.fb
                    .i32_const(msg)
                    .i32_const(line)
                    .call(fail)
                    .zero_const(out_vt);
            }
            ExprKind::IntBin {
                op,
                lhs,
                rhs,
                operand_rep,
                mode,
            } => self.emit_int_bin(*op, lhs, rhs, *operand_rep, *mode, line),
            ExprKind::FloatBin { op, lhs, rhs } => self.emit_float_bin(*op, lhs, rhs, line),
            ExprKind::IntPow {
                lhs,
                rhs,
                operand_rep,
                mode,
            } => {
                self.emit_expr_as_i64(lhs);
                self.emit_expr_as_i64(rhs);
                let ipow = self.m.rt.ipow64;
                self.fb.i32_const(line).call(ipow);
                self.emit_i64_to_int_rep(*operand_rep, *mode, line);
            }
            ExprKind::FloatPow { lhs, rhs } => {
                self.emit_expr(lhs);
                self.emit_expr(rhs);
                let fpow = self.m.rt.imp_fpow.expect("imp_fpow registered");
                let fchk = self.m.rt.fchk;
                self.fb.call(fpow).i32_const(line).call(fchk);
            }
            ExprKind::IntCmp {
                op,
                lhs,
                rhs,
                operand_rep,
            } => {
                self.emit_expr(lhs);
                self.emit_expr(rhs);
                let is_64 = matches!(operand_rep, IntRep::Int53 | IntRep::Int64);
                let opc = match (op, is_64) {
                    (CmpOp::Eq, false) => 0x46,
                    (CmpOp::Ne, false) => 0x47,
                    (CmpOp::Lt, false) => 0x48,
                    (CmpOp::Le, false) => 0x4C,
                    (CmpOp::Gt, false) => 0x4A,
                    (CmpOp::Ge, false) => 0x4E,
                    (CmpOp::Eq, true) => 0x51,
                    (CmpOp::Ne, true) => 0x52,
                    (CmpOp::Lt, true) => 0x53,
                    (CmpOp::Le, true) => 0x57,
                    (CmpOp::Gt, true) => 0x55,
                    (CmpOp::Ge, true) => 0x59,
                };
                self.fb.op(opc);
            }
            ExprKind::FloatCmp { op, lhs, rhs } => {
                self.emit_expr(lhs);
                self.emit_expr(rhs);
                let opc = match op {
                    CmpOp::Eq => 0x61,
                    CmpOp::Ne => 0x62,
                    CmpOp::Lt => 0x63,
                    CmpOp::Le => 0x65,
                    CmpOp::Gt => 0x64,
                    CmpOp::Ge => 0x66,
                };
                self.fb.op(opc);
            }
            ExprKind::BoolEq { eq, lhs, rhs } => {
                self.emit_expr(lhs);
                self.emit_expr(rhs);
                self.fb.op(if *eq { 0x46 } else { 0x47 });
            }
            ExprKind::StrCmp { op, lhs, rhs } => {
                self.emit_expr(lhs);
                self.emit_expr(rhs);
                if matches!(op, CmpOp::Eq | CmpOp::Ne) {
                    let seq = self.m.rt.str_eq;
                    self.fb.call(seq);
                    if *op == CmpOp::Ne {
                        self.fb.op(0x45);
                    }
                } else {
                    let scmp = self.m.rt.str_cmp;
                    self.fb.call(scmp).i32_const(0);
                    let opc = match op {
                        CmpOp::Lt => 0x48,
                        CmpOp::Le => 0x4C,
                        CmpOp::Gt => 0x4A,
                        CmpOp::Ge => 0x4E,
                        _ => unreachable!(),
                    };
                    self.fb.op(opc);
                }
            }
            ExprKind::DeepEq { eq, lhs, rhs } => {
                let desc = self.m.pool.intern_desc(self.m.program, &lhs.rep) as i32;
                let deq = self.m.rt.deep_eq_any;
                self.emit_expr_as_bits_i64(lhs);
                self.emit_expr_as_bits_i64(rhs);
                self.fb.i32_const(desc).call(deq);
                if !*eq {
                    self.fb.op(0x45);
                }
            }
            ExprKind::And(lhs, rhs) => {
                self.emit_expr(lhs);
                self.enter_if(BlockType::Val(ValType::I32));
                self.emit_expr(rhs);
                self.fb.else_().i32_const(0);
                self.leave_end();
            }
            ExprKind::Or(lhs, rhs) => {
                self.emit_expr(lhs);
                self.enter_if(BlockType::Val(ValType::I32));
                self.fb.i32_const(1).else_();
                self.emit_expr(rhs);
                self.leave_end();
            }
            ExprKind::StrConcat(lhs, rhs) => {
                self.emit_expr(lhs);
                self.emit_expr(rhs);
                let cat = self.m.rt.str_cat;
                self.fb.call(cat);
            }
            ExprKind::ToString(inner) => {
                if inner.rep == PhysicalRep::Str {
                    self.emit_expr(inner);
                } else {
                    let desc = self.m.pool.intern_desc(self.m.program, &inner.rep) as i32;
                    let show = self.m.rt.show_any;
                    self.emit_expr_as_bits_i64(inner);
                    self.fb.i32_const(desc).call(show);
                }
            }
            ExprKind::StrSplit { s, sep } => {
                self.emit_expr(s);
                self.emit_expr(sep);
                let sp = self.m.rt.str_split;
                self.fb.call(sp);
            }
            ExprKind::StrSlice { s, start, end } => {
                self.emit_expr(s);
                self.emit_expr_as_i64(start);
                self.emit_expr_as_i64(end);
                let sl = self.m.rt.str_slice;
                self.fb.i32_const(line).call(sl);
            }
            ExprKind::StrStartsWith { s, prefix } => {
                self.emit_expr(s);
                self.emit_expr(prefix);
                let sw = self.m.rt.str_starts_with;
                self.fb.call(sw);
            }
            ExprKind::StrEndsWith { s, suffix } => {
                self.emit_expr(s);
                self.emit_expr(suffix);
                let ew = self.m.rt.str_ends_with;
                self.fb.call(ew);
            }
            ExprKind::StrContains { s, needle } => {
                self.emit_expr(s);
                self.emit_expr(needle);
                let ct = self.m.rt.str_contains;
                self.fb.call(ct);
            }
            ExprKind::StrIndexOf { s, needle, .. } => {
                self.emit_expr(s);
                self.emit_expr(needle);
                let iof = self.m.rt.str_index_of;
                self.fb.call(iof);
            }
            ExprKind::StrChars(inner) => {
                let empty_ptr = self.m.pool.intern_str("") as i32;
                let sp = self.m.rt.str_split;
                self.emit_expr(inner);
                self.fb.i32_const(empty_ptr).call(sp);
            }
            ExprKind::StrCode(inner) => {
                let sc = self.m.rt.str_code;
                self.emit_expr(inner);
                self.fb.call(sc);
                if out_vt == ValType::I32 {
                    self.fb.op(0xA7);
                }
            }
            ExprKind::StrCharFromCode { code, .. } => {
                let cfc = self.m.rt.char_from_code;
                self.emit_expr_as_i64(code);
                self.fb.call(cfc);
            }
            ExprKind::StrParseInt { s, .. } => {
                let pi = self.m.rt.parse_int;
                self.emit_expr(s);
                self.fb.call(pi);
            }
            ExprKind::StrParseFloat { s, .. } => {
                let pf = self.m.rt.parse_float;
                self.emit_expr(s);
                self.fb.call(pf);
            }
            ExprKind::StrToUtf8Bytes(inner) => {
                let tb = self.m.rt.str_to_utf8_bytes;
                self.emit_expr(inner);
                self.fb.call(tb);
            }
            ExprKind::StrFromUtf8Bytes { bytes, .. } => {
                let stride = match &bytes.rep {
                    PhysicalRep::Vec(elem) => vec_elem_stride(elem) as i32,
                    _ => 8,
                };
                let fb_fn = self.m.rt.str_from_utf8_bytes;
                self.emit_expr(bytes);
                self.fb.i32_const(stride).call(fb_fn);
            }
            ExprKind::IntToFloat(inner) => {
                self.emit_expr_as_i64(inner);
                self.fb.op(0xB9); // f64.convert_i64_s
            }
            ExprKind::FloatAbs(inner) => {
                self.emit_expr(inner);
                self.fb.op(0x99); // f64.abs (clears sign bit, turning -0.0 into +0.0)
            }
            ExprKind::FloatSqrt(inner) => {
                let sq = self.m.rt.fsqrt;
                self.emit_expr(inner);
                self.fb.i32_const(line).call(sq);
            }
            ExprKind::FloatFloor(inner) => {
                let fl = self.m.rt.ffloor;
                self.emit_expr(inner);
                self.fb.i32_const(line).call(fl);
                if let Some(irep) = expr.rep.as_int()
                    && irep != IntRep::Int64
                {
                    self.emit_i64_to_int_rep(irep, OverflowMode::Checked64, line);
                }
            }
            ExprKind::FloatCeil(inner) => {
                let cl = self.m.rt.fceil;
                self.emit_expr(inner);
                self.fb.i32_const(line).call(cl);
                if let Some(irep) = expr.rep.as_int()
                    && irep != IntRep::Int64
                {
                    self.emit_i64_to_int_rep(irep, OverflowMode::Checked64, line);
                }
            }
            ExprKind::FloatRound(inner) => {
                let rn = self.m.rt.fround;
                self.emit_expr(inner);
                self.fb.i32_const(line).call(rn);
                if let Some(irep) = expr.rep.as_int()
                    && irep != IntRep::Int64
                {
                    self.emit_i64_to_int_rep(irep, OverflowMode::Checked64, line);
                }
            }
            ExprKind::RefNew(inner) => {
                let alloc = self.m.rt.alloc;
                let ptr = self.fb.alloc_local(ValType::I32);
                self.fb.i32_const(8).call(alloc).local_set(ptr);
                self.emit_store_slot8(ptr, 0, inner);
                self.fb.local_get(ptr);
            }
            ExprKind::RefGet(inner) => {
                self.emit_expr(inner);
                self.emit_load_slot8(0, out_vt);
            }
            ExprKind::RefSet { cell, value } => {
                let ptr = self.fb.alloc_local(ValType::I32);
                self.emit_expr(cell);
                self.fb.local_set(ptr);
                self.emit_store_slot8(ptr, 0, value);
                self.fb.i32_const(0);
            }
            ExprKind::VecLit { elem_rep, elems } => {
                let stride = vec_elem_stride(elem_rep);
                let alloc = self.m.rt.alloc;
                let hdr = self.fb.alloc_local(ValType::I32);
                if elems.is_empty() {
                    self.fb.i32_const(16).call(alloc).local_set(hdr);
                    self.fb.local_get(hdr).i64_const(0).i64_store(0);
                    self.fb.local_get(hdr).i64_const(0).i64_store(8);
                } else {
                    let nbuf = self.fb.alloc_local(ValType::I32);
                    let total = 8 + (elems.len() as u32) * stride;
                    self.fb.i32_const(total as i32).call(alloc).local_set(nbuf);
                    self.fb
                        .local_get(nbuf)
                        .i32_const(elems.len() as i32)
                        .i32_store(0);
                    self.fb.local_get(nbuf).i32_const(0).i32_store(4);
                    for (i, e) in elems.iter().enumerate() {
                        let off = 8 + (i as u32) * stride;
                        self.fb.local_get(nbuf);
                        self.emit_expr(e);
                        match (stride, val_type(&e.rep)) {
                            (1, _) => {
                                self.fb.i32_store8(off);
                            }
                            (4, _) => {
                                self.fb.i32_store(off);
                            }
                            (8, ValType::I64) => {
                                self.fb.i64_store(off);
                            }
                            (8, ValType::F64) => {
                                self.fb.f64_store(off);
                            }
                            _ => unreachable!(),
                        }
                    }
                    self.fb.i32_const(16).call(alloc).local_set(hdr);
                    self.fb
                        .local_get(hdr)
                        .i32_const(elems.len() as i32)
                        .i32_store(0);
                    self.fb
                        .local_get(hdr)
                        .i32_const(elems.len() as i32)
                        .i32_store(4);
                    self.fb.local_get(hdr).local_get(nbuf).i32_store(8);
                    self.fb.local_get(hdr).i32_const(0).i32_store(12);
                }
                self.fb.local_get(hdr);
            }
            ExprKind::VecLen(inner) => {
                self.emit_expr(inner);
                self.fb.i32_load(0);
                if out_vt == ValType::I64 {
                    self.fb.op(0xAC); // extend_i32_s
                }
            }
            ExprKind::StrLen(inner) => {
                let ulen = self.m.rt.utf8_len;
                self.emit_expr(inner);
                self.fb.call(ulen);
                if out_vt == ValType::I32 {
                    self.fb.op(0xA7);
                }
            }
            ExprKind::VecGet {
                vec,
                index,
                proven_in_bounds,
            } => {
                let PhysicalRep::Vec(elem_rep) = &vec.rep else {
                    unreachable!("VecGet on non-vec")
                };
                let stride = vec_elem_stride(elem_rep);
                if *proven_in_bounds {
                    self.emit_expr(vec);
                    self.fb.i32_load(8);
                    self.emit_expr(index);
                    if val_type(&index.rep) == ValType::I64 {
                        self.fb.op(0xA7);
                    }
                    if stride > 1 {
                        self.fb.i32_const(stride as i32).op(0x6C);
                    }
                    self.fb.op(0x6A);
                } else {
                    let vloc = self.fb.alloc_local(ValType::I32);
                    let iloc = self.fb.alloc_local(ValType::I32);
                    self.emit_expr(vec);
                    self.fb.local_set(vloc);
                    self.emit_expr_as_checked_index(index, line);
                    self.fb.local_tee(iloc);
                    let oob_msg = self.m.pool.msg_vec_oob as i32;
                    let fail = self.m.rt.fail;
                    self.fb.local_get(vloc).i32_load(0).op(0x4F); // i32.ge_u
                    self.enter_if(BlockType::Empty);
                    self.fb.i32_const(oob_msg).i32_const(line).call(fail);
                    self.leave_end();

                    self.fb
                        .local_get(vloc)
                        .i32_load(8)
                        .local_get(iloc)
                        .i32_const(stride as i32)
                        .op(0x6C)
                        .op(0x6A);
                }
                match (stride, out_vt) {
                    (1, _) => {
                        self.fb.i32_load8_u(8);
                    }
                    (4, _) => {
                        self.fb.i32_load(8);
                    }
                    (8, ValType::I64) => {
                        self.fb.i64_load(8);
                    }
                    (8, ValType::F64) => {
                        self.fb.f64_load(8);
                    }
                    _ => unreachable!(),
                }
            }
            ExprKind::VecPush { vec, elem } => {
                let PhysicalRep::Vec(elem_rep) = &vec.rep else {
                    unreachable!()
                };
                let stride = vec_elem_stride(elem_rep);
                self.emit_expr(vec);
                self.emit_expr(elem);
                if stride == 8 && val_type(&elem.rep) == ValType::F64 {
                    self.fb.op(0xBD); // i64.reinterpret_f64
                }
                let helper = match stride {
                    1 => self.m.rt.vec_push_u8,
                    4 => self.m.rt.vec_push_32,
                    8 => self.m.rt.vec_push_64,
                    _ => unreachable!(),
                };
                self.fb.call(helper);
            }
            ExprKind::VecSet {
                vec,
                index,
                elem,
                proven_in_bounds,
            } => {
                let PhysicalRep::Vec(elem_rep) = &vec.rep else {
                    unreachable!()
                };
                let stride = vec_elem_stride(elem_rep);
                self.emit_expr(vec);
                if *proven_in_bounds {
                    self.emit_expr(index);
                    if val_type(&index.rep) == ValType::I64 {
                        self.fb.op(0xA7);
                    }
                } else {
                    self.emit_expr_as_checked_index(index, line);
                }
                self.emit_expr(elem);
                if stride == 8 && val_type(&elem.rep) == ValType::F64 {
                    self.fb.op(0xBD);
                }
                let helper = match stride {
                    1 => self.m.rt.vec_set_u8,
                    4 => self.m.rt.vec_set_32,
                    8 => self.m.rt.vec_set_64,
                    _ => unreachable!(),
                };
                self.fb.i32_const(line).call(helper);
            }
            ExprKind::StructLit { fields, .. } => {
                let alloc = self.m.rt.alloc;
                let ptr = self.fb.alloc_local(ValType::I32);
                let sz = (fields.len().max(1) * 8) as i32;
                self.fb.i32_const(sz).call(alloc).local_set(ptr);
                for (i, f) in fields.iter().enumerate() {
                    self.emit_store_slot8(ptr, (i * 8) as u32, f);
                }
                self.fb.local_get(ptr);
            }
            ExprKind::FieldGet {
                base, field_index, ..
            } => {
                self.emit_expr(base);
                self.emit_load_slot8((*field_index * 8) as u32, out_vt);
            }
            ExprKind::EnumLit {
                variant_index,
                fields,
                ..
            } => {
                let alloc = self.m.rt.alloc;
                let ptr = self.fb.alloc_local(ValType::I32);
                let sz = (8 + fields.len() * 8) as i32;
                self.fb.i32_const(sz).call(alloc).local_set(ptr);
                self.fb
                    .local_get(ptr)
                    .i32_const(*variant_index as i32)
                    .i32_store(0);
                for (i, f) in fields.iter().enumerate() {
                    self.emit_store_slot8(ptr, (8 + i * 8) as u32, f);
                }
                self.fb.local_get(ptr);
            }
            ExprKind::SwitchTag {
                scrutinee,
                arms,
                default,
                ..
            } => {
                let sc_loc = self.fb.alloc_local(ValType::I32);
                let tag_loc = self.fb.alloc_local(ValType::I32);
                self.emit_expr(scrutinee);
                self.fb.local_tee(sc_loc).i32_load(0).local_set(tag_loc);

                for arm in arms {
                    self.fb
                        .local_get(tag_loc)
                        .i32_const(arm.variant_index as i32)
                        .op(0x46);
                    self.enter_if(BlockType::Val(out_vt));
                    for (fidx, (bopt, brep)) in arm.bindings.iter().enumerate() {
                        if let Some(bid) = bopt {
                            let slot = self.ensure_local(*bid, brep);
                            self.fb.local_get(sc_loc);
                            self.emit_load_slot8((8 + fidx * 8) as u32, val_type(brep));
                            self.fb.local_set(slot);
                        }
                    }
                    self.emit_block_as(&arm.body, out_vt);
                    self.fb.else_();
                }
                if let Some(def_blk) = default {
                    self.emit_block_as(def_blk, out_vt);
                } else {
                    let msg = self.m.pool.msg_no_arm as i32;
                    let fail = self.m.rt.fail;
                    self.fb
                        .i32_const(msg)
                        .i32_const(line)
                        .call(fail)
                        .zero_const(out_vt);
                }
                for _ in 0..arms.len() {
                    self.leave_end();
                }
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.emit_expr(cond);
                self.enter_if(BlockType::Val(out_vt));
                self.emit_block_as(then_branch, out_vt);
                self.fb.else_();
                if let Some(eb) = else_branch {
                    self.emit_block_as(eb, out_vt);
                } else {
                    self.fb.zero_const(out_vt);
                }
                self.leave_end();
            }
            ExprKind::Block(b) => self.emit_block_as(b, out_vt),
            ExprKind::CallDirect { callee, args } => {
                for a in args {
                    self.emit_expr(a);
                }
                let takes_ctx = self.m.program.func(*callee).is_some_and(|f| f.takes_ctx);
                if takes_ctx {
                    self.current_ctx_or_zero();
                }
                let widx = self.m.fn_indices[callee];
                self.fb.call(widx);
                if takes_ctx {
                    self.emit_check_unwind();
                }
            }
            ExprKind::CallExtern { extern_id, args } => {
                for a in args {
                    self.emit_expr(a);
                }
                let widx = self.m.extern_indices[extern_id];
                self.fb.call(widx);
            }
            ExprKind::AsyncSleep(ms_expr) => {
                self.emit_expr_as_i64(ms_expr);
                self.fb.i64_const(0).op(0x53);
                self.enter_if(BlockType::Empty);
                let msg = self.m.pool.intern_str("sleep_ms の引数が負") as i32;
                let fail = self.m.rt.fail;
                self.fb.i32_const(msg).i32_const(line).call(fail);
                self.leave_end();
                self.fb.i32_const(0);
            }
            ExprKind::AsyncYield => {
                self.fb.i32_const(0);
            }
            ExprKind::ParallelAll { jobs, elem_rep } => {
                let stride = vec_elem_stride(elem_rep);
                let jvec = self.fb.alloc_local(ValType::I32);
                let jbuf = self.fb.alloc_local(ValType::I32);
                let len = self.fb.alloc_local(ValType::I32);
                let out_buf = self.fb.alloc_local(ValType::I32);
                let out_hdr = self.fb.alloc_local(ValType::I32);
                let i = self.fb.alloc_local(ValType::I32);
                let clos = self.fb.alloc_local(ValType::I32);
                let alloc = self.m.rt.alloc;

                self.emit_expr(jobs);
                self.fb.local_tee(jvec).i32_load(0).local_set(len);
                self.fb.local_get(jvec).i32_load(8).local_set(jbuf);
                self.fb
                    .local_get(len)
                    .i32_const(stride as i32)
                    .op(0x6C)
                    .i32_const(8)
                    .op(0x6A)
                    .call(alloc)
                    .local_set(out_buf);
                self.fb.local_get(out_buf).local_get(len).i32_store(0);
                self.fb.local_get(out_buf).i32_const(0).i32_store(4);

                let sig_idx = self.m.intern_sig(thunk_fn_sig(&[], elem_rep));
                let d_brk = self.ctrl_depth + 1;
                self.enter_block(BlockType::Empty);
                self.enter_loop(BlockType::Empty);
                let rel_brk = self.ctrl_depth - d_brk;
                self.fb.local_get(i).local_get(len).op(0x4E).br_if(rel_brk);

                self.fb
                    .local_get(jbuf)
                    .local_get(i)
                    .i32_const(4)
                    .op(0x6C)
                    .op(0x6A)
                    .i32_load(8)
                    .local_set(clos);

                self.fb
                    .local_get(out_buf)
                    .local_get(i)
                    .i32_const(stride as i32)
                    .op(0x6C)
                    .op(0x6A);
                self.current_ctx_or_zero();
                self.fb
                    .local_get(clos)
                    .i32_load(4)
                    .local_get(clos)
                    .i32_load(0)
                    .call_indirect(sig_idx);
                self.emit_check_unwind();
                match (stride, val_type(elem_rep)) {
                    (1, _) => {
                        self.fb.i32_store8(8);
                    }
                    (4, _) => {
                        self.fb.i32_store(8);
                    }
                    (8, ValType::I64) => {
                        self.fb.i64_store(8);
                    }
                    (8, ValType::F64) => {
                        self.fb.f64_store(8);
                    }
                    _ => unreachable!(),
                }
                self.fb.local_get(i).i32_const(1).op(0x6A).local_set(i);
                self.fb.br(0);
                self.leave_end();
                self.leave_end();

                self.fb.i32_const(16).call(alloc).local_set(out_hdr);
                self.fb.local_get(out_hdr).local_get(len).i32_store(0);
                self.fb.local_get(out_hdr).local_get(len).i32_store(4);
                self.fb.local_get(out_hdr).local_get(out_buf).i32_store(8);
                self.fb.local_get(out_hdr).i32_const(0).i32_store(12);
                self.fb.local_get(out_hdr);
            }
            ExprKind::ParallelJoin {
                left,
                right,
                combine,
            } => {
                let PhysicalRep::Fn { ret: lret, .. } = &left.rep else {
                    unreachable!()
                };
                let PhysicalRep::Fn { ret: rret, .. } = &right.rep else {
                    unreachable!()
                };
                let l_clos = self.fb.alloc_local(ValType::I32);
                let r_clos = self.fb.alloc_local(ValType::I32);
                let c_clos = self.fb.alloc_local(ValType::I32);
                let lv = self.fb.alloc_local(val_type(lret));
                let rv = self.fb.alloc_local(val_type(rret));

                self.emit_expr(left);
                self.fb.local_set(l_clos);
                self.emit_expr(right);
                self.fb.local_set(r_clos);
                self.emit_expr(combine);
                self.fb.local_set(c_clos);

                let lsig = self.m.intern_sig(thunk_fn_sig(&[], lret));
                let rsig = self.m.intern_sig(thunk_fn_sig(&[], rret));
                let csig = self.m.intern_sig(thunk_fn_sig(
                    &[(**lret).clone(), (**rret).clone()],
                    &expr.rep,
                ));

                self.current_ctx_or_zero();
                self.fb
                    .local_get(l_clos)
                    .i32_load(4)
                    .local_get(l_clos)
                    .i32_load(0)
                    .call_indirect(lsig);
                self.emit_check_unwind();
                self.fb.local_set(lv);

                self.current_ctx_or_zero();
                self.fb
                    .local_get(r_clos)
                    .i32_load(4)
                    .local_get(r_clos)
                    .i32_load(0)
                    .call_indirect(rsig);
                self.emit_check_unwind();
                self.fb.local_set(rv);

                self.fb
                    .local_get(lv)
                    .local_get(rv)
                    .i32_const(0)
                    .local_get(c_clos)
                    .i32_load(4)
                    .local_get(c_clos)
                    .i32_load(0)
                    .call_indirect(csig);
                self.emit_check_unwind();
            }
            ExprKind::Closure { .. }
            | ExprKind::CallIndirect { .. }
            | ExprKind::Perform { .. }
            | ExprKind::Handle { .. }
            | ExprKind::Exit { .. }
            | ExprKind::Panic(_) => self.emit_closure_or_effect(expr, out_vt, line),
        }
    }
}
