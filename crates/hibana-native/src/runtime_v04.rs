//! Hibana v0.4 ネイティブランタイム補助関数群（Tail-Claim `Vec::push`・`Stderr`・`ceil`/`round`・文字列検索・`char_from_code`）。

use crate::layout::RodataPool;
use crate::lir::{Cond, LirAluOp, LirF64Op, LirFunc, LirInst, MemWidth, RegClass};
use crate::lir_build::LirBuilder;
use crate::os_entry::RuntimeSyms;
use hibana_core::CmpOp;

/// v0.4 追加ランタイムおよび永続 `Vec` / ハンドラ探索 `LirFunc` 群を `out` に追記する。
pub fn build_v04_runtime_funcs(syms: &RuntimeSyms, pool: &RodataPool, out: &mut Vec<LirFunc>) {
    out.push(build_rt_vec_push(syms));
    out.push(build_rt_vec_set(syms, pool));
    out.push(build_rt_find_ctx(syms));
    out.push(build_rt_eprintln(syms, pool));
    out.push(build_rt_f64_ceil(syms, pool));
    out.push(build_rt_f64_round(syms, pool));
    out.push(build_rt_str_ends_with(syms));
    out.push(build_rt_str_contains(syms));
    out.push(build_rt_str_index_of(syms));
    out.push(build_rt_char_from_code(syms, pool));
    crate::runtime_v04_utf8::build_v04_utf8_runtime_funcs(syms, pool, out);
}

/// 値意味論を 100% 保ったまま単一進行の `xs = xs.push(x)` を償却 O(1) 化する Tail-Claim `Vec::push`。
///
/// `rt_vec_push` が確保する拡張バッファは `[claimed_len: u64 @ raw+0][elems... @ raw+8]` 構造を持ち、
/// ヘッダ `[len: u64 @ +0][cap: u64 @ +8][data_ptr: u64 @ +16]` には `data_ptr = raw + 8` と `cap > len`（または満杯時 `cap == len`）を格納する。
/// `old_len <u old_cap` は `rt_vec_push` 自身が `[claimed_len]` 付きで確保した余剰バッファでのみ真となるため、
/// `[old_data - 8] == old_len` を満たす限り他分岐と競合せず安全に末尾スロットを専有（claim）できる。
fn build_rt_vec_push(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_vec_push, "__rt_vec_push", Some(RegClass::Gpr));
    let v = b.param(RegClass::Gpr);
    let stride = b.param(RegClass::Gpr);
    let elem_bits = b.param(RegClass::Gpr);

    let old_len = b.load(v, 0, MemWidth::U64);
    let old_cap = b.load(v, 8, MemWidth::U64);
    let old_data = b.load(v, 16, MemWidth::U64);
    let new_len = b.add_imm(old_len, 1);

    let out_cap = b.gpr();
    let out_data = b.gpr();

    let chk_claim_blk = b.new_block();
    let fast_claim_blk = b.new_block();
    let realloc_blk = b.new_block();
    let cap_ok_blk = b.new_block();
    let write_elem_blk = b.new_block();
    let store1_blk = b.new_block();
    let store8_blk = b.new_block();
    let finish_blk = b.new_block();

    b.br_cmp(Cond::Below, old_len, old_cap, chk_claim_blk);
    b.jmp(realloc_blk);

    b.switch_to(chk_claim_blk);
    b.br_if(old_data, false, realloc_blk);
    let claimed = b.load(old_data, -8, MemWidth::U64);
    b.br_cmp(Cond::Eq, claimed, old_len, fast_claim_blk);
    b.jmp(realloc_blk);

    b.switch_to(fast_claim_blk);
    b.store(old_data, -8, new_len, MemWidth::U64);
    b.mov(out_cap, old_cap);
    b.mov(out_data, old_data);
    b.jmp(write_elem_blk);

    b.switch_to(realloc_blk);
    let dbl = b.mul_imm(old_len, 2);
    let min_cap = b.iconst(8);
    b.mov(out_cap, dbl);
    b.br_cmp(Cond::AboveEq, dbl, min_cap, cap_ok_blk);
    b.mov(out_cap, min_cap);
    b.jmp(cap_ok_blk);

    b.switch_to(cap_ok_blk);
    let alloc_bytes = b.add_imm(b.mul(out_cap, stride), 8);
    let raw_buf = b.call_gpr(syms.rt_alloc, vec![alloc_bytes]);
    b.store(raw_buf, 0, new_len, MemWidth::U64);
    let new_data = b.add_imm(raw_buf, 8);
    let old_bytes = b.mul(old_len, stride);
    b.call_void(syms.rt_memcpy, vec![new_data, old_data, old_bytes]);
    b.mov(out_data, new_data);
    b.jmp(write_elem_blk);

    b.switch_to(write_elem_blk);
    let dst_slot = b.add(out_data, b.mul(old_len, stride));
    b.br_cmp(Cond::Eq, stride, b.iconst(1), store1_blk);
    b.jmp(store8_blk);

    b.switch_to(store1_blk);
    b.store(dst_slot, 0, elem_bits, MemWidth::U8);
    b.jmp(finish_blk);

    b.switch_to(store8_blk);
    b.store(dst_slot, 0, elem_bits, MemWidth::U64);
    b.jmp(finish_blk);

    b.switch_to(finish_blk);
    let out_v = b.call_gpr(syms.rt_alloc, vec![b.iconst(24)]);
    b.store(out_v, 0, new_len, MemWidth::U64);
    b.store(out_v, 8, out_cap, MemWidth::U64);
    b.store(out_v, 16, out_data, MemWidth::U64);
    b.ret(Some(out_v));
    b.finish()
}

fn build_rt_vec_set(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_vec_set, "__rt_vec_set", Some(RegClass::Gpr));
    let v = b.param(RegClass::Gpr);
    let stride = b.param(RegClass::Gpr);
    let idx = b.param(RegClass::Gpr);
    let elem_bits = b.param(RegClass::Gpr);
    let line = b.param(RegClass::Gpr);

    let len = b.load(v, 0, MemWidth::U64);
    let oob_blk = b.new_block();
    let ok_blk = b.new_block();
    let zero = b.iconst(0);
    b.br_cmp(Cond::Lt, idx, zero, oob_blk);
    b.br_cmp(Cond::Ge, idx, len, oob_blk);
    b.jmp(ok_blk);

    b.switch_to(oob_blk);
    let msg = b.rodata_addr(pool.msg_vec_oob);
    b.call_void(syms.rt_fail, vec![msg, line]);
    b.emit(LirInst::TrapUnreachable);

    b.switch_to(ok_blk);
    let old_data = b.load(v, 16, MemWidth::U64);
    let total_bytes = b.mul(len, stride);
    let new_data = b.call_gpr(syms.rt_alloc, vec![total_bytes]);
    b.call_void(syms.rt_memcpy, vec![new_data, old_data, total_bytes]);

    let dst_slot = b.add(new_data, b.mul(idx, stride));
    let s1 = b.new_block();
    let s8 = b.new_block();
    let fin = b.new_block();
    b.br_cmp(Cond::Eq, stride, b.iconst(1), s1);
    b.jmp(s8);

    b.switch_to(s1);
    b.store(dst_slot, 0, elem_bits, MemWidth::U8);
    b.jmp(fin);

    b.switch_to(s8);
    b.store(dst_slot, 0, elem_bits, MemWidth::U64);
    b.jmp(fin);

    b.switch_to(fin);
    let out_v = b.call_gpr(syms.rt_alloc, vec![b.iconst(24)]);
    b.store(out_v, 0, len, MemWidth::U64);
    b.store(out_v, 8, len, MemWidth::U64);
    b.store(out_v, 16, new_data, MemWidth::U64);
    b.ret(Some(out_v));
    b.finish()
}

fn build_rt_find_ctx(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_find_ctx, "__rt_find_ctx", Some(RegClass::Gpr));
    let ctx_in = b.param(RegClass::Gpr);
    let target_op = b.param(RegClass::Gpr);

    let cur = b.gpr();
    b.mov(cur, ctx_in);
    let loop_blk = b.new_block();
    let check_blk = b.new_block();
    let found_blk = b.new_block();
    let done_null = b.new_block();
    b.jmp(loop_blk);

    b.switch_to(loop_blk);
    b.br_if(cur, false, done_null);
    b.jmp(check_blk);

    b.switch_to(check_blk);
    let op = b.load(cur, 0, MemWidth::U64);
    b.br_cmp(Cond::Eq, op, target_op, found_blk);
    let up = b.load(cur, 32, MemWidth::U64);
    b.mov(cur, up);
    b.jmp(loop_blk);

    b.switch_to(found_blk);
    b.ret(Some(cur));

    b.switch_to(done_null);
    b.ret(Some(b.iconst(0)));
    b.finish()
}

fn build_rt_eprintln(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_eprintln, "__rt_eprintln", Some(RegClass::Gpr));
    let s = b.param(RegClass::Gpr);
    let len = b.load(s, 0, MemWidth::U64);
    let buf = b.add_imm(s, 8);
    b.call_void(syms.os_write_stderr, vec![buf, len]);
    let nl = b.rodata_addr(pool.str_newline);
    let nl_buf = b.add_imm(nl, 8);
    b.call_void(syms.os_write_stderr, vec![nl_buf, b.iconst(1)]);
    b.ret(Some(b.iconst(0)));
    b.finish()
}

fn build_rt_f64_ceil(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_f64_ceil, "__rt_f64_ceil", Some(RegClass::Gpr));
    let x = b.param(RegClass::Xmm);
    let line = b.param(RegClass::Gpr);

    let ovf_blk = b.new_block();
    let chk_bounds = b.new_block();
    let in_range = b.new_block();

    let fin = b.gpr();
    b.emit(LirInst::FloatIsFinite { dst: fin, src: x });
    b.br_if(fin, true, chk_bounds);
    b.jmp(ovf_blk);

    b.switch_to(chk_bounds);
    let lo_lim = b.fconst(-9_223_372_036_854_775_808.0);
    let hi_lim = b.fconst(9_223_372_036_854_775_808.0);
    b.br_if(b.fcmp(CmpOp::Lt, x, lo_lim), true, ovf_blk);
    b.br_if(b.fcmp(CmpOp::Ge, x, hi_lim), true, ovf_blk);
    b.jmp(in_range);

    b.switch_to(ovf_blk);
    let msg = b.rodata_addr(pool.msg_overflow);
    b.call_void(syms.rt_fail, vec![msg, line]);
    b.emit(LirInst::TrapUnreachable);

    b.switch_to(in_range);
    let ret_min = b.new_block();
    let trunc_blk = b.new_block();
    b.br_if(b.fcmp(CmpOp::Eq, x, lo_lim), true, ret_min);
    b.jmp(trunc_blk);

    b.switch_to(ret_min);
    b.ret(Some(b.iconst(i64::MIN)));

    b.switch_to(trunc_blk);
    let ti = b.gpr();
    b.emit(LirInst::CvtF64ToI64Trunc { dst: ti, src: x });
    let tf = b.xmm();
    b.emit(LirInst::CvtI64ToF64 { dst: tf, src: ti });
    let inc_blk = b.new_block();
    let done_blk = b.new_block();
    b.br_if(b.fcmp(CmpOp::Gt, x, tf), true, inc_blk);
    b.jmp(done_blk);

    b.switch_to(inc_blk);
    let inc = b.alu_ovf(LirAluOp::Add, ti, b.iconst(1), Some(ovf_blk));
    b.mov(ti, inc);
    b.jmp(done_blk);

    b.switch_to(done_blk);
    b.ret(Some(ti));
    b.finish()
}

fn build_rt_f64_round(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_f64_round, "__rt_f64_round", Some(RegClass::Gpr));
    let x = b.param(RegClass::Xmm);
    let line = b.param(RegClass::Gpr);

    let ovf_blk = b.new_block();
    let chk_bounds = b.new_block();
    let in_range = b.new_block();

    let fin = b.gpr();
    b.emit(LirInst::FloatIsFinite { dst: fin, src: x });
    b.br_if(fin, true, chk_bounds);
    b.jmp(ovf_blk);

    b.switch_to(chk_bounds);
    let lo_lim = b.fconst(-9_223_372_036_854_775_808.0);
    let hi_lim = b.fconst(9_223_372_036_854_775_808.0);
    b.br_if(b.fcmp(CmpOp::Lt, x, lo_lim), true, ovf_blk);
    b.br_if(b.fcmp(CmpOp::Ge, x, hi_lim), true, ovf_blk);
    b.jmp(in_range);

    b.switch_to(ovf_blk);
    let msg = b.rodata_addr(pool.msg_overflow);
    b.call_void(syms.rt_fail, vec![msg, line]);
    b.emit(LirInst::TrapUnreachable);

    b.switch_to(in_range);
    let ret_min = b.new_block();
    let check_mag = b.new_block();
    b.br_if(b.fcmp(CmpOp::Eq, x, lo_lim), true, ret_min);
    b.jmp(check_mag);

    b.switch_to(ret_min);
    b.ret(Some(b.iconst(i64::MIN)));

    b.switch_to(check_mag);
    let xbits = b.gpr();
    b.emit(LirInst::BitcastXmmToGpr { dst: xbits, src: x });
    let abits = b.alu(LirAluOp::BitAnd, xbits, b.iconst(0x7FFF_FFFF_FFFF_FFFF));
    let ax = b.xmm();
    b.emit(LirInst::BitcastGprToXmm {
        dst: ax,
        src: abits,
    });

    // |x| >= 2^52 の浮動小数点数はすでに正確な整数
    let exact_int_blk = b.new_block();
    let frac_blk = b.new_block();
    let two52 = b.fconst(4_503_599_627_370_496.0);
    b.br_if(b.fcmp(CmpOp::Ge, ax, two52), true, exact_int_blk);
    b.jmp(frac_blk);

    b.switch_to(exact_int_blk);
    let exact_i = b.gpr();
    b.emit(LirInst::CvtF64ToI64Trunc {
        dst: exact_i,
        src: x,
    });
    b.ret(Some(exact_i));

    b.switch_to(frac_blk);
    let fl_i = b.gpr();
    b.emit(LirInst::CvtF64ToI64Trunc { dst: fl_i, src: ax });
    let fl_f = b.xmm();
    b.emit(LirInst::CvtI64ToF64 {
        dst: fl_f,
        src: fl_i,
    });
    let diff = b.falu(LirF64Op::Sub, ax, fl_f);
    let round_up_blk = b.new_block();
    let sign_blk = b.new_block();
    let neg_blk = b.new_block();
    let done_blk = b.new_block();
    b.br_if(b.fcmp(CmpOp::Ge, diff, b.fconst(0.5)), true, round_up_blk);
    b.jmp(sign_blk);

    b.switch_to(round_up_blk);
    b.mov(fl_i, b.add_imm(fl_i, 1));
    b.jmp(sign_blk);

    b.switch_to(sign_blk);
    b.br_if(b.fcmp(CmpOp::Lt, x, b.fconst(0.0)), true, neg_blk);
    b.jmp(done_blk);

    b.switch_to(neg_blk);
    b.mov(fl_i, b.sub(b.iconst(0), fl_i));
    b.jmp(done_blk);

    b.switch_to(done_blk);
    b.ret(Some(fl_i));
    b.finish()
}

fn build_rt_str_ends_with(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_str_ends_with,
        "__rt_str_ends_with",
        Some(RegClass::Gpr),
    );
    let s = b.param(RegClass::Gpr);
    let sfx = b.param(RegClass::Gpr);

    let ls = b.load(s, 0, MemWidth::U64);
    let lp = b.load(sfx, 0, MemWidth::U64);
    let ret_false = b.new_block();
    let prep_blk = b.new_block();
    let loop_cond = b.new_block();
    let loop_body = b.new_block();
    let step_blk = b.new_block();
    let ret_true = b.new_block();

    b.br_cmp(Cond::Above, lp, ls, ret_false);
    b.jmp(prep_blk);

    b.switch_to(prep_blk);
    let s_base = b.add(b.add_imm(s, 8), b.sub(ls, lp));
    let p_base = b.add_imm(sfx, 8);
    let i = b.iconst(0);
    b.jmp(loop_cond);

    b.switch_to(loop_cond);
    b.br_cmp(Cond::Below, i, lp, loop_body);
    b.jmp(ret_true);

    b.switch_to(loop_body);
    let bs = b.load(b.add(s_base, i), 0, MemWidth::U8);
    let bp = b.load(b.add(p_base, i), 0, MemWidth::U8);
    b.br_cmp(Cond::Ne, bs, bp, ret_false);
    b.jmp(step_blk);

    b.switch_to(step_blk);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(loop_cond);

    b.switch_to(ret_true);
    b.ret(Some(b.iconst(1)));

    b.switch_to(ret_false);
    b.ret(Some(b.iconst(0)));
    b.finish()
}

fn build_rt_str_contains(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_str_contains,
        "__rt_str_contains",
        Some(RegClass::Gpr),
    );
    let s = b.param(RegClass::Gpr);
    let needle = b.param(RegClass::Gpr);

    let ls = b.load(s, 0, MemWidth::U64);
    let ln = b.load(needle, 0, MemWidth::U64);
    let ret_true = b.new_block();
    let chk_len = b.new_block();
    let ret_false = b.new_block();
    let init_blk = b.new_block();
    let outer_cond = b.new_block();
    let outer_body = b.new_block();
    let inner_cond = b.new_block();
    let inner_body = b.new_block();
    let inner_step = b.new_block();
    let outer_step = b.new_block();

    b.br_if(ln, false, ret_true);
    b.jmp(chk_len);

    b.switch_to(chk_len);
    b.br_cmp(Cond::Above, ln, ls, ret_false);
    b.jmp(init_blk);

    b.switch_to(init_blk);
    let s_raw = b.add_imm(s, 8);
    let n_raw = b.add_imm(needle, 8);
    let limit = b.sub(ls, ln);
    let i = b.iconst(0);
    let j = b.iconst(0);
    b.jmp(outer_cond);

    b.switch_to(outer_cond);
    b.br_cmp(Cond::BelowEq, i, limit, outer_body);
    b.jmp(ret_false);

    b.switch_to(outer_body);
    b.mov(j, b.iconst(0));
    b.jmp(inner_cond);

    b.switch_to(inner_cond);
    b.br_cmp(Cond::Below, j, ln, inner_body);
    b.jmp(ret_true);

    b.switch_to(inner_body);
    let bs = b.load(b.add(b.add(s_raw, i), j), 0, MemWidth::U8);
    let bn = b.load(b.add(n_raw, j), 0, MemWidth::U8);
    b.br_cmp(Cond::Ne, bs, bn, outer_step);
    b.jmp(inner_step);

    b.switch_to(inner_step);
    b.mov(j, b.add_imm(j, 1));
    b.jmp(inner_cond);

    b.switch_to(outer_step);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(outer_cond);

    b.switch_to(ret_true);
    b.ret(Some(b.iconst(1)));

    b.switch_to(ret_false);
    b.ret(Some(b.iconst(0)));
    b.finish()
}

fn build_rt_str_index_of(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_str_index_of,
        "__rt_str_index_of",
        Some(RegClass::Gpr),
    );
    let s = b.param(RegClass::Gpr);
    let needle = b.param(RegClass::Gpr);

    let ls = b.load(s, 0, MemWidth::U64);
    let ln = b.load(needle, 0, MemWidth::U64);
    let ret_none = b.new_block();
    let init_blk = b.new_block();
    let outer_cond = b.new_block();
    let outer_body = b.new_block();
    let inner_cond = b.new_block();
    let inner_body = b.new_block();
    let inner_step = b.new_block();
    let found_blk = b.new_block();
    let advance_blk = b.new_block();
    let chk_lead_blk = b.new_block();
    let inc_cp_blk = b.new_block();
    let step_i_blk = b.new_block();

    b.br_cmp(Cond::Above, ln, ls, ret_none);
    b.jmp(init_blk);

    b.switch_to(init_blk);
    let s_raw = b.add_imm(s, 8);
    let n_raw = b.add_imm(needle, 8);
    let limit = b.sub(ls, ln);
    let i = b.iconst(0);
    let j = b.iconst(0);
    let cp = b.iconst(0);
    b.jmp(outer_cond);

    b.switch_to(outer_cond);
    b.br_cmp(Cond::BelowEq, i, limit, outer_body);
    b.jmp(ret_none);

    b.switch_to(outer_body);
    b.mov(j, b.iconst(0));
    b.jmp(inner_cond);

    b.switch_to(inner_cond);
    b.br_cmp(Cond::Below, j, ln, inner_body);
    b.jmp(found_blk);

    b.switch_to(inner_body);
    let bs = b.load(b.add(b.add(s_raw, i), j), 0, MemWidth::U8);
    let bn = b.load(b.add(n_raw, j), 0, MemWidth::U8);
    b.br_cmp(Cond::Ne, bs, bn, advance_blk);
    b.jmp(inner_step);

    b.switch_to(inner_step);
    b.mov(j, b.add_imm(j, 1));
    b.jmp(inner_cond);

    b.switch_to(found_blk);
    let some_p = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(some_p, 0, b.iconst(1), MemWidth::U64);
    b.store(some_p, 8, cp, MemWidth::U64);
    b.ret(Some(some_p));

    b.switch_to(advance_blk);
    b.br_cmp(Cond::Below, i, ls, chk_lead_blk);
    b.jmp(step_i_blk);

    b.switch_to(chk_lead_blk);
    let cur_b = b.load(b.add(s_raw, i), 0, MemWidth::U8);
    let masked = b.alu(LirAluOp::BitAnd, cur_b, b.iconst(0xC0));
    b.br_cmp(Cond::Ne, masked, b.iconst(0x80), inc_cp_blk);
    b.jmp(step_i_blk);

    b.switch_to(inc_cp_blk);
    b.mov(cp, b.add_imm(cp, 1));
    b.jmp(step_i_blk);

    b.switch_to(step_i_blk);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(outer_cond);

    b.switch_to(ret_none);
    let none_p = b.call_gpr(syms.rt_alloc, vec![b.iconst(8)]);
    b.store(none_p, 0, b.iconst(0), MemWidth::U64);
    b.ret(Some(none_p));
    b.finish()
}

fn build_rt_char_from_code(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_char_from_code,
        "__rt_char_from_code",
        Some(RegClass::Gpr),
    );
    let cp = b.param(RegClass::Gpr);

    let err_blk = b.new_block();
    let chk_surr = b.new_block();
    let chk_surr_hi = b.new_block();
    let encode_blk = b.new_block();
    let len1_blk = b.new_block();
    let chk2_blk = b.new_block();
    let len2_blk = b.new_block();
    let chk3_blk = b.new_block();
    let len3_blk = b.new_block();
    let len4_blk = b.new_block();
    let ok_blk = b.new_block();

    // unsigned > 0x10FFFF で負値と上限超過を同時排除
    b.br_cmp(Cond::Above, cp, b.iconst(0x10FFFF), err_blk);
    b.jmp(chk_surr);

    b.switch_to(chk_surr);
    b.br_cmp(Cond::AboveEq, cp, b.iconst(0xD800), chk_surr_hi);
    b.jmp(encode_blk);

    b.switch_to(chk_surr_hi);
    b.br_cmp(Cond::BelowEq, cp, b.iconst(0xDFFF), err_blk);
    b.jmp(encode_blk);

    b.switch_to(err_blk);
    let err_p = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(err_p, 0, b.iconst(1), MemWidth::U64);
    b.store(err_p, 8, b.rodata_addr(pool.msg_bad_scalar), MemWidth::U64);
    b.ret(Some(err_p));

    b.switch_to(encode_blk);
    let s = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.br_cmp(Cond::BelowEq, cp, b.iconst(0x7F), len1_blk);
    b.jmp(chk2_blk);

    b.switch_to(len1_blk);
    b.store(s, 0, b.iconst(1), MemWidth::U64);
    b.store(s, 8, cp, MemWidth::U8);
    b.jmp(ok_blk);

    b.switch_to(chk2_blk);
    b.br_cmp(Cond::BelowEq, cp, b.iconst(0x7FF), len2_blk);
    b.jmp(chk3_blk);

    b.switch_to(len2_blk);
    b.store(s, 0, b.iconst(2), MemWidth::U64);
    let b2_0 = b.alu(
        LirAluOp::BitOr,
        b.alu(LirAluOp::ShrU, cp, b.iconst(6)),
        b.iconst(0xC0),
    );
    let b2_1 = b.alu(
        LirAluOp::BitOr,
        b.alu(LirAluOp::BitAnd, cp, b.iconst(0x3F)),
        b.iconst(0x80),
    );
    b.store(s, 8, b2_0, MemWidth::U8);
    b.store(s, 9, b2_1, MemWidth::U8);
    b.jmp(ok_blk);

    b.switch_to(chk3_blk);
    b.br_cmp(Cond::BelowEq, cp, b.iconst(0xFFFF), len3_blk);
    b.jmp(len4_blk);

    b.switch_to(len3_blk);
    b.store(s, 0, b.iconst(3), MemWidth::U64);
    let b3_0 = b.alu(
        LirAluOp::BitOr,
        b.alu(LirAluOp::ShrU, cp, b.iconst(12)),
        b.iconst(0xE0),
    );
    let b3_1 = b.alu(
        LirAluOp::BitOr,
        b.alu(
            LirAluOp::BitAnd,
            b.alu(LirAluOp::ShrU, cp, b.iconst(6)),
            b.iconst(0x3F),
        ),
        b.iconst(0x80),
    );
    let b3_2 = b.alu(
        LirAluOp::BitOr,
        b.alu(LirAluOp::BitAnd, cp, b.iconst(0x3F)),
        b.iconst(0x80),
    );
    b.store(s, 8, b3_0, MemWidth::U8);
    b.store(s, 9, b3_1, MemWidth::U8);
    b.store(s, 10, b3_2, MemWidth::U8);
    b.jmp(ok_blk);

    b.switch_to(len4_blk);
    b.store(s, 0, b.iconst(4), MemWidth::U64);
    let b4_0 = b.alu(
        LirAluOp::BitOr,
        b.alu(LirAluOp::ShrU, cp, b.iconst(18)),
        b.iconst(0xF0),
    );
    let b4_1 = b.alu(
        LirAluOp::BitOr,
        b.alu(
            LirAluOp::BitAnd,
            b.alu(LirAluOp::ShrU, cp, b.iconst(12)),
            b.iconst(0x3F),
        ),
        b.iconst(0x80),
    );
    let b4_2 = b.alu(
        LirAluOp::BitOr,
        b.alu(
            LirAluOp::BitAnd,
            b.alu(LirAluOp::ShrU, cp, b.iconst(6)),
            b.iconst(0x3F),
        ),
        b.iconst(0x80),
    );
    let b4_3 = b.alu(
        LirAluOp::BitOr,
        b.alu(LirAluOp::BitAnd, cp, b.iconst(0x3F)),
        b.iconst(0x80),
    );
    b.store(s, 8, b4_0, MemWidth::U8);
    b.store(s, 9, b4_1, MemWidth::U8);
    b.store(s, 10, b4_2, MemWidth::U8);
    b.store(s, 11, b4_3, MemWidth::U8);
    b.jmp(ok_blk);

    b.switch_to(ok_blk);
    let ok_p = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(ok_p, 0, b.iconst(0), MemWidth::U64);
    b.store(ok_p, 8, s, MemWidth::U64);
    b.ret(Some(ok_p));
    b.finish()
}
