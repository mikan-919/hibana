//! Hibana v0.4 ネイティブランタイム補助関数群（厳密 `parse_float`・UTF-8 バイト列相互変換・RFC 3629 検証）。

use crate::layout::RodataPool;
use crate::lir::{Cond, LirAluOp, LirF64Op, LirFunc, LirInst, MemWidth, RegClass};
use crate::lir_build::LirBuilder;
use crate::os_entry::RuntimeSyms;

pub(crate) fn build_v04_utf8_runtime_funcs(
    syms: &RuntimeSyms,
    pool: &RodataPool,
    out: &mut Vec<LirFunc>,
) {
    out.push(build_rt_parse_float(syms, pool));
    out.push(build_rt_str_to_utf8_bytes(syms));
    out.push(build_rt_str_from_utf8_bytes(syms, pool));
}

/// 厳密 10 進 / 指数表記浮動小数点パーサ `parse_float(s) -> Result<float, String>`。
///
/// 文法 `^[+-]?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$` と有限 `f64` 範囲を検査し、
/// WASM `build_parse_float` と同一の 18 桁仮数丸め＋`1e22` 正確段階スケーリングを行う。
fn build_rt_parse_float(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_parse_float, "__rt_parse_float", Some(RegClass::Gpr));
    let s = b.param(RegClass::Gpr);

    let len = b.load(s, 0, MemWidth::U64);
    let raw = b.add_imm(s, 8);

    let err_blk = b.new_block();
    let sign_blk = b.new_block();
    let chk_plus_blk = b.new_block();
    let set_neg_blk = b.new_block();
    let set_pos_blk = b.new_block();
    let int_cond = b.new_block();
    let int_body = b.new_block();
    let int_digit = b.new_block();
    let int_nz = b.new_block();
    let int_acc = b.new_block();
    let int_extra = b.new_block();
    let int_round = b.new_block();
    let int_after_round = b.new_block();
    let int_step = b.new_block();
    let after_int = b.new_block();
    let chk_dot_blk = b.new_block();
    let dot_blk = b.new_block();
    let frac_cond = b.new_block();
    let frac_body = b.new_block();
    let frac_digit = b.new_block();
    let frac_nz = b.new_block();
    let frac_lead_zero = b.new_block();
    let frac_acc = b.new_block();
    let frac_extra = b.new_block();
    let frac_round = b.new_block();
    let frac_after_round = b.new_block();
    let frac_step = b.new_block();
    let after_frac_loop = b.new_block();
    let chk_exp_blk = b.new_block();
    let chk_exp_ch = b.new_block();
    let exp_start = b.new_block();
    let exp_sign_chk = b.new_block();
    let exp_chk_plus = b.new_block();
    let exp_set_neg = b.new_block();
    let exp_set_pos = b.new_block();
    let exp_cond = b.new_block();
    let exp_body = b.new_block();
    let exp_digit = b.new_block();
    let exp_acc_upd = b.new_block();
    let exp_step = b.new_block();
    let after_exp_loop = b.new_block();
    let exp_apply_neg = b.new_block();
    let exp_apply_pos = b.new_block();
    let chk_eof_blk = b.new_block();
    let chk_zero_mant = b.new_block();
    let zero_mant_blk = b.new_block();
    let zero_neg_blk = b.new_block();
    let zero_done_blk = b.new_block();
    let chk_e10_max = b.new_block();
    let scale_init = b.new_block();
    let big_up_cond = b.new_block();
    let big_up_body = b.new_block();
    let big_dn_cond = b.new_block();
    let big_dn_body = b.new_block();
    let rem_scale_chk = b.new_block();
    let rem_up_init = b.new_block();
    let rem_up_cond = b.new_block();
    let rem_up_body = b.new_block();
    let rem_up_apply = b.new_block();
    let rem_dn_chk = b.new_block();
    let rem_dn_init = b.new_block();
    let rem_dn_cond = b.new_block();
    let rem_dn_body = b.new_block();
    let rem_dn_apply = b.new_block();
    let fin_chk_blk = b.new_block();
    let sign_apply_chk = b.new_block();
    let neg_val_blk = b.new_block();
    let ok_ret_blk = b.new_block();

    let i = b.iconst(0);
    let neg = b.iconst(0);
    let int_cnt = b.iconst(0);
    let frac_cnt = b.iconst(0);
    let exp_cnt = b.iconst(0);
    let sig = b.iconst(0);
    let mant = b.iconst(0);
    let e10 = b.iconst(0);
    let exp_neg = b.iconst(0);
    let exp_acc = b.iconst(0);
    let ch = b.iconst(0);
    let d = b.iconst(0);
    let val = b.fconst(0.0);
    let pow = b.fconst(1.0);

    b.br_if(len, false, err_blk);
    b.jmp(sign_blk);

    b.switch_to(sign_blk);
    let c0 = b.load(raw, 0, MemWidth::U8);
    b.br_cmp(Cond::Eq, c0, b.iconst(i64::from(b'-')), set_neg_blk);
    b.jmp(chk_plus_blk);

    b.switch_to(chk_plus_blk);
    b.br_cmp(Cond::Eq, c0, b.iconst(i64::from(b'+')), set_pos_blk);
    b.jmp(int_cond);

    b.switch_to(set_neg_blk);
    b.mov(neg, b.iconst(1));
    b.mov(i, b.iconst(1));
    b.jmp(int_cond);

    b.switch_to(set_pos_blk);
    b.mov(i, b.iconst(1));
    b.jmp(int_cond);

    // 整数部
    b.switch_to(int_cond);
    b.br_cmp(Cond::Below, i, len, int_body);
    b.jmp(after_int);

    b.switch_to(int_body);
    b.mov(ch, b.load(b.add(raw, i), 0, MemWidth::U8));
    b.br_cmp(Cond::Below, ch, b.iconst(i64::from(b'0')), after_int);
    b.br_cmp(Cond::Above, ch, b.iconst(i64::from(b'9')), after_int);
    b.jmp(int_digit);

    b.switch_to(int_digit);
    b.mov(int_cnt, b.add_imm(int_cnt, 1));
    b.mov(d, b.sub(ch, b.iconst(i64::from(b'0'))));
    b.br_cmp(Cond::Gt, mant, b.iconst(0), int_nz);
    b.br_if(d, true, int_nz);
    b.jmp(int_step);

    b.switch_to(int_nz);
    b.br_cmp(Cond::Lt, sig, b.iconst(18), int_acc);
    b.jmp(int_extra);

    b.switch_to(int_acc);
    b.mov(mant, b.add(b.mul_imm(mant, 10), d));
    b.mov(sig, b.add_imm(sig, 1));
    b.jmp(int_step);

    b.switch_to(int_extra);
    b.br_cmp(Cond::Ne, sig, b.iconst(18), int_after_round);
    b.br_cmp(Cond::Ge, d, b.iconst(5), int_round);
    b.jmp(int_after_round);

    b.switch_to(int_round);
    b.mov(mant, b.add_imm(mant, 1));
    b.jmp(int_after_round);

    b.switch_to(int_after_round);
    b.mov(sig, b.add_imm(sig, 1));
    b.mov(e10, b.add_imm(e10, 1));
    b.jmp(int_step);

    b.switch_to(int_step);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(int_cond);

    b.switch_to(after_int);
    b.br_if(int_cnt, false, err_blk);
    b.br_cmp(Cond::Below, i, len, chk_dot_blk);
    b.jmp(chk_eof_blk);

    // 小数部
    b.switch_to(chk_dot_blk);
    let cdot = b.load(b.add(raw, i), 0, MemWidth::U8);
    b.br_cmp(Cond::Eq, cdot, b.iconst(i64::from(b'.')), dot_blk);
    b.jmp(chk_exp_blk);

    b.switch_to(dot_blk);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(frac_cond);

    b.switch_to(frac_cond);
    b.br_cmp(Cond::Below, i, len, frac_body);
    b.jmp(after_frac_loop);

    b.switch_to(frac_body);
    b.mov(ch, b.load(b.add(raw, i), 0, MemWidth::U8));
    b.br_cmp(Cond::Below, ch, b.iconst(i64::from(b'0')), after_frac_loop);
    b.br_cmp(Cond::Above, ch, b.iconst(i64::from(b'9')), after_frac_loop);
    b.jmp(frac_digit);

    b.switch_to(frac_digit);
    b.mov(frac_cnt, b.add_imm(frac_cnt, 1));
    b.mov(d, b.sub(ch, b.iconst(i64::from(b'0'))));
    b.br_cmp(Cond::Gt, mant, b.iconst(0), frac_nz);
    b.br_if(d, true, frac_nz);
    b.jmp(frac_lead_zero);

    b.switch_to(frac_lead_zero);
    b.mov(e10, b.sub(e10, b.iconst(1)));
    b.jmp(frac_step);

    b.switch_to(frac_nz);
    b.br_cmp(Cond::Lt, sig, b.iconst(18), frac_acc);
    b.jmp(frac_extra);

    b.switch_to(frac_acc);
    b.mov(mant, b.add(b.mul_imm(mant, 10), d));
    b.mov(sig, b.add_imm(sig, 1));
    b.mov(e10, b.sub(e10, b.iconst(1)));
    b.jmp(frac_step);

    b.switch_to(frac_extra);
    b.br_cmp(Cond::Ne, sig, b.iconst(18), frac_after_round);
    b.br_cmp(Cond::Ge, d, b.iconst(5), frac_round);
    b.jmp(frac_after_round);

    b.switch_to(frac_round);
    b.mov(mant, b.add_imm(mant, 1));
    b.jmp(frac_after_round);

    b.switch_to(frac_after_round);
    b.mov(sig, b.add_imm(sig, 1));
    b.jmp(frac_step);

    b.switch_to(frac_step);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(frac_cond);

    b.switch_to(after_frac_loop);
    b.br_if(frac_cnt, false, err_blk);
    b.jmp(chk_exp_blk);

    // 指数部
    b.switch_to(chk_exp_blk);
    b.br_cmp(Cond::Below, i, len, chk_exp_ch);
    b.jmp(chk_eof_blk);

    b.switch_to(chk_exp_ch);
    let ce = b.load(b.add(raw, i), 0, MemWidth::U8);
    b.br_cmp(Cond::Eq, ce, b.iconst(i64::from(b'e')), exp_start);
    b.br_cmp(Cond::Eq, ce, b.iconst(i64::from(b'E')), exp_start);
    b.jmp(chk_eof_blk);

    b.switch_to(exp_start);
    b.mov(i, b.add_imm(i, 1));
    b.br_cmp(Cond::Below, i, len, exp_sign_chk);
    b.jmp(err_blk);

    b.switch_to(exp_sign_chk);
    let es = b.load(b.add(raw, i), 0, MemWidth::U8);
    b.br_cmp(Cond::Eq, es, b.iconst(i64::from(b'-')), exp_set_neg);
    b.jmp(exp_chk_plus);

    b.switch_to(exp_chk_plus);
    b.br_cmp(Cond::Eq, es, b.iconst(i64::from(b'+')), exp_set_pos);
    b.jmp(exp_cond);

    b.switch_to(exp_set_neg);
    b.mov(exp_neg, b.iconst(1));
    b.mov(i, b.add_imm(i, 1));
    b.jmp(exp_cond);

    b.switch_to(exp_set_pos);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(exp_cond);

    b.switch_to(exp_cond);
    b.br_cmp(Cond::Below, i, len, exp_body);
    b.jmp(after_exp_loop);

    b.switch_to(exp_body);
    b.mov(ch, b.load(b.add(raw, i), 0, MemWidth::U8));
    b.br_cmp(Cond::Below, ch, b.iconst(i64::from(b'0')), after_exp_loop);
    b.br_cmp(Cond::Above, ch, b.iconst(i64::from(b'9')), after_exp_loop);
    b.jmp(exp_digit);

    b.switch_to(exp_digit);
    b.mov(exp_cnt, b.add_imm(exp_cnt, 1));
    b.br_cmp(Cond::Lt, exp_acc, b.iconst(10_000), exp_acc_upd);
    b.jmp(exp_step);

    b.switch_to(exp_acc_upd);
    let ed = b.sub(ch, b.iconst(i64::from(b'0')));
    b.mov(exp_acc, b.add(b.mul_imm(exp_acc, 10), ed));
    b.jmp(exp_step);

    b.switch_to(exp_step);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(exp_cond);

    b.switch_to(after_exp_loop);
    b.br_if(exp_cnt, false, err_blk);
    b.br_if(exp_neg, true, exp_apply_neg);
    b.jmp(exp_apply_pos);

    b.switch_to(exp_apply_neg);
    b.mov(e10, b.sub(e10, exp_acc));
    b.jmp(chk_eof_blk);

    b.switch_to(exp_apply_pos);
    b.mov(e10, b.add(e10, exp_acc));
    b.jmp(chk_eof_blk);

    b.switch_to(chk_eof_blk);
    b.br_cmp(Cond::Ne, i, len, err_blk);
    b.jmp(chk_zero_mant);

    b.switch_to(chk_zero_mant);
    b.br_if(mant, false, zero_mant_blk);
    b.jmp(chk_e10_max);

    b.switch_to(zero_mant_blk);
    b.mov(val, b.fconst(0.0));
    b.br_if(neg, true, zero_neg_blk);
    b.jmp(zero_done_blk);

    b.switch_to(zero_neg_blk);
    b.mov(val, b.fconst(-0.0));
    b.jmp(zero_done_blk);

    b.switch_to(zero_done_blk);
    let zres = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(zres, 0, b.iconst(0), MemWidth::U64);
    b.store(zres, 8, val, MemWidth::F64);
    b.ret(Some(zres));

    b.switch_to(chk_e10_max);
    b.br_cmp(Cond::Gt, e10, b.iconst(308), err_blk);
    b.jmp(scale_init);

    b.switch_to(scale_init);
    let mf = b.xmm();
    b.emit(LirInst::CvtI64ToF64 { dst: mf, src: mant });
    b.mov(val, mf);
    let c1e22 = b.fconst(10_000_000_000_000_000_000_000.0);
    let c10 = b.fconst(10.0);
    b.jmp(big_up_cond);

    b.switch_to(big_up_cond);
    b.br_cmp(Cond::Ge, e10, b.iconst(22), big_up_body);
    b.jmp(big_dn_cond);

    b.switch_to(big_up_body);
    b.mov(val, b.falu(LirF64Op::Mul, val, c1e22));
    b.mov(e10, b.sub(e10, b.iconst(22)));
    let fin_up = b.gpr();
    b.emit(LirInst::FloatIsFinite {
        dst: fin_up,
        src: val,
    });
    b.br_if(fin_up, false, err_blk);
    b.jmp(big_up_cond);

    b.switch_to(big_dn_cond);
    b.br_cmp(Cond::Le, e10, b.iconst(-22), big_dn_body);
    b.jmp(rem_scale_chk);

    b.switch_to(big_dn_body);
    b.mov(val, b.falu(LirF64Op::Div, val, c1e22));
    b.mov(e10, b.add_imm(e10, 22));
    b.jmp(big_dn_cond);

    b.switch_to(rem_scale_chk);
    b.br_cmp(Cond::Gt, e10, b.iconst(0), rem_up_init);
    b.jmp(rem_dn_chk);

    b.switch_to(rem_up_init);
    b.mov(pow, b.fconst(1.0));
    b.jmp(rem_up_cond);

    b.switch_to(rem_up_cond);
    b.br_if(e10, true, rem_up_body);
    b.jmp(rem_up_apply);

    b.switch_to(rem_up_body);
    b.mov(pow, b.falu(LirF64Op::Mul, pow, c10));
    b.mov(e10, b.sub(e10, b.iconst(1)));
    b.jmp(rem_up_cond);

    b.switch_to(rem_up_apply);
    b.mov(val, b.falu(LirF64Op::Mul, val, pow));
    b.jmp(fin_chk_blk);

    b.switch_to(rem_dn_chk);
    b.br_cmp(Cond::Lt, e10, b.iconst(0), rem_dn_init);
    b.jmp(fin_chk_blk);

    b.switch_to(rem_dn_init);
    b.mov(pow, b.fconst(1.0));
    b.jmp(rem_dn_cond);

    b.switch_to(rem_dn_cond);
    b.br_if(e10, true, rem_dn_body);
    b.jmp(rem_dn_apply);

    b.switch_to(rem_dn_body);
    b.mov(pow, b.falu(LirF64Op::Mul, pow, c10));
    b.mov(e10, b.add_imm(e10, 1));
    b.jmp(rem_dn_cond);

    b.switch_to(rem_dn_apply);
    b.mov(val, b.falu(LirF64Op::Div, val, pow));
    b.jmp(fin_chk_blk);

    b.switch_to(fin_chk_blk);
    let fin_end = b.gpr();
    b.emit(LirInst::FloatIsFinite {
        dst: fin_end,
        src: val,
    });
    b.br_if(fin_end, false, err_blk);
    b.jmp(sign_apply_chk);

    b.switch_to(sign_apply_chk);
    b.br_if(neg, true, neg_val_blk);
    b.jmp(ok_ret_blk);

    b.switch_to(neg_val_blk);
    let nv = b.xmm();
    b.emit(LirInst::FloatNeg { dst: nv, src: val });
    b.mov(val, nv);
    b.jmp(ok_ret_blk);

    b.switch_to(ok_ret_blk);
    let ok_p = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(ok_p, 0, b.iconst(0), MemWidth::U64);
    b.store(ok_p, 8, val, MemWidth::F64);
    b.ret(Some(ok_p));

    b.switch_to(err_blk);
    let err_p = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(err_p, 0, b.iconst(1), MemWidth::U64);
    b.store(
        err_p,
        8,
        b.rodata_addr(pool.msg_parse_float_err),
        MemWidth::U64,
    );
    b.ret(Some(err_p));
    b.finish()
}

fn build_rt_str_to_utf8_bytes(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_str_to_utf8_bytes,
        "__rt_str_to_utf8_bytes",
        Some(RegClass::Gpr),
    );
    let s = b.param(RegClass::Gpr);

    let blen = b.load(s, 0, MemWidth::U64);
    let data = b.call_gpr(syms.rt_alloc, vec![blen]);
    b.call_void(syms.rt_memcpy, vec![data, b.add_imm(s, 8), blen]);

    let hdr = b.call_gpr(syms.rt_alloc, vec![b.iconst(24)]);
    b.store(hdr, 0, blen, MemWidth::U64);
    b.store(hdr, 8, blen, MemWidth::U64);
    b.store(hdr, 16, data, MemWidth::U64);
    b.ret(Some(hdr));
    b.finish()
}

fn build_rt_str_from_utf8_bytes(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_str_from_utf8_bytes,
        "__rt_str_from_utf8_bytes",
        Some(RegClass::Gpr),
    );
    let vec_p = b.param(RegClass::Gpr);
    let stride = b.param(RegClass::Gpr);

    let len = b.load(vec_p, 0, MemWidth::U64);
    let vdata = b.load(vec_p, 16, MemWidth::U64);
    let s = b.call_gpr(syms.rt_alloc, vec![b.add_imm(len, 8)]);
    b.store(s, 0, len, MemWidth::U64);
    let sraw = b.add_imm(s, 8);

    let err_blk = b.new_block();
    let copy_cond = b.new_block();
    let copy_body = b.new_block();
    let load1_blk = b.new_block();
    let load8_blk = b.new_block();
    let copy_store = b.new_block();
    let utf8_init = b.new_block();
    let utf8_cond = b.new_block();
    let utf8_body = b.new_block();
    let ascii_blk = b.new_block();
    let chk2_lo = b.new_block();
    let chk2_hi = b.new_block();
    let seq2_blk = b.new_block();
    let seq2_cont = b.new_block();
    let chk3_lo = b.new_block();
    let chk3_hi = b.new_block();
    let seq3_blk = b.new_block();
    let seq3_cont = b.new_block();
    let seq3_e0 = b.new_block();
    let seq3_chk_ed = b.new_block();
    let seq3_ed = b.new_block();
    let seq3_ok = b.new_block();
    let chk4_lo = b.new_block();
    let chk4_hi = b.new_block();
    let seq4_blk = b.new_block();
    let seq4_cont = b.new_block();
    let seq4_f0 = b.new_block();
    let seq4_chk_f4 = b.new_block();
    let seq4_f4 = b.new_block();
    let seq4_ok = b.new_block();
    let ok_ret_blk = b.new_block();

    let i = b.iconst(0);
    let b0 = b.iconst(0);
    let b1 = b.iconst(0);
    let b2 = b.iconst(0);
    let b3 = b.iconst(0);
    b.jmp(copy_cond);

    b.switch_to(copy_cond);
    b.br_cmp(Cond::Below, i, len, copy_body);
    b.jmp(utf8_init);

    b.switch_to(copy_body);
    b.br_cmp(Cond::Eq, stride, b.iconst(1), load1_blk);
    b.jmp(load8_blk);

    b.switch_to(load1_blk);
    b.mov(b0, b.load(b.add(vdata, i), 0, MemWidth::U8));
    b.jmp(copy_store);

    b.switch_to(load8_blk);
    let v64 = b.load(b.add(vdata, b.mul_imm(i, 8)), 0, MemWidth::U64);
    b.br_cmp(Cond::Above, v64, b.iconst(255), err_blk);
    b.mov(b0, v64);
    b.jmp(copy_store);

    b.switch_to(copy_store);
    b.store(b.add(sraw, i), 0, b0, MemWidth::U8);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(copy_cond);

    // RFC 3629 UTF-8 検証
    b.switch_to(utf8_init);
    b.mov(i, b.iconst(0));
    b.jmp(utf8_cond);

    b.switch_to(utf8_cond);
    b.br_cmp(Cond::Below, i, len, utf8_body);
    b.jmp(ok_ret_blk);

    b.switch_to(utf8_body);
    b.mov(b0, b.load(b.add(sraw, i), 0, MemWidth::U8));
    b.br_cmp(Cond::BelowEq, b0, b.iconst(0x7F), ascii_blk);
    b.jmp(chk2_lo);

    b.switch_to(ascii_blk);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(utf8_cond);

    b.switch_to(chk2_lo);
    b.br_cmp(Cond::AboveEq, b0, b.iconst(0xC2), chk2_hi);
    b.jmp(err_blk);

    b.switch_to(chk2_hi);
    b.br_cmp(Cond::BelowEq, b0, b.iconst(0xDF), seq2_blk);
    b.jmp(chk3_lo);

    b.switch_to(seq2_blk);
    b.br_cmp(Cond::Above, b.add_imm(i, 2), len, err_blk);
    b.jmp(seq2_cont);

    b.switch_to(seq2_cont);
    b.mov(b1, b.load(b.add(sraw, i), 1, MemWidth::U8));
    let m1 = b.alu(LirAluOp::BitAnd, b1, b.iconst(0xC0));
    b.br_cmp(Cond::Ne, m1, b.iconst(0x80), err_blk);
    b.mov(i, b.add_imm(i, 2));
    b.jmp(utf8_cond);

    b.switch_to(chk3_lo);
    b.br_cmp(Cond::AboveEq, b0, b.iconst(0xE0), chk3_hi);
    b.jmp(err_blk);

    b.switch_to(chk3_hi);
    b.br_cmp(Cond::BelowEq, b0, b.iconst(0xEF), seq3_blk);
    b.jmp(chk4_lo);

    b.switch_to(seq3_blk);
    b.br_cmp(Cond::Above, b.add_imm(i, 3), len, err_blk);
    b.jmp(seq3_cont);

    b.switch_to(seq3_cont);
    let p3 = b.add(sraw, i);
    b.mov(b1, b.load(p3, 1, MemWidth::U8));
    b.mov(b2, b.load(p3, 2, MemWidth::U8));
    b.br_cmp(
        Cond::Ne,
        b.alu(LirAluOp::BitAnd, b1, b.iconst(0xC0)),
        b.iconst(0x80),
        err_blk,
    );
    b.br_cmp(
        Cond::Ne,
        b.alu(LirAluOp::BitAnd, b2, b.iconst(0xC0)),
        b.iconst(0x80),
        err_blk,
    );
    b.br_cmp(Cond::Eq, b0, b.iconst(0xE0), seq3_e0);
    b.jmp(seq3_chk_ed);

    b.switch_to(seq3_e0);
    b.br_cmp(Cond::Below, b1, b.iconst(0xA0), err_blk);
    b.jmp(seq3_ok);

    b.switch_to(seq3_chk_ed);
    b.br_cmp(Cond::Eq, b0, b.iconst(0xED), seq3_ed);
    b.jmp(seq3_ok);

    b.switch_to(seq3_ed);
    b.br_cmp(Cond::AboveEq, b1, b.iconst(0xA0), err_blk);
    b.jmp(seq3_ok);

    b.switch_to(seq3_ok);
    b.mov(i, b.add_imm(i, 3));
    b.jmp(utf8_cond);

    b.switch_to(chk4_lo);
    b.br_cmp(Cond::AboveEq, b0, b.iconst(0xF0), chk4_hi);
    b.jmp(err_blk);

    b.switch_to(chk4_hi);
    b.br_cmp(Cond::BelowEq, b0, b.iconst(0xF4), seq4_blk);
    b.jmp(err_blk);

    b.switch_to(seq4_blk);
    b.br_cmp(Cond::Above, b.add_imm(i, 4), len, err_blk);
    b.jmp(seq4_cont);

    b.switch_to(seq4_cont);
    let p4 = b.add(sraw, i);
    b.mov(b1, b.load(p4, 1, MemWidth::U8));
    b.mov(b2, b.load(p4, 2, MemWidth::U8));
    b.mov(b3, b.load(p4, 3, MemWidth::U8));
    b.br_cmp(
        Cond::Ne,
        b.alu(LirAluOp::BitAnd, b1, b.iconst(0xC0)),
        b.iconst(0x80),
        err_blk,
    );
    b.br_cmp(
        Cond::Ne,
        b.alu(LirAluOp::BitAnd, b2, b.iconst(0xC0)),
        b.iconst(0x80),
        err_blk,
    );
    b.br_cmp(
        Cond::Ne,
        b.alu(LirAluOp::BitAnd, b3, b.iconst(0xC0)),
        b.iconst(0x80),
        err_blk,
    );
    b.br_cmp(Cond::Eq, b0, b.iconst(0xF0), seq4_f0);
    b.jmp(seq4_chk_f4);

    b.switch_to(seq4_f0);
    b.br_cmp(Cond::Below, b1, b.iconst(0x90), err_blk);
    b.jmp(seq4_ok);

    b.switch_to(seq4_chk_f4);
    b.br_cmp(Cond::Eq, b0, b.iconst(0xF4), seq4_f4);
    b.jmp(seq4_ok);

    b.switch_to(seq4_f4);
    b.br_cmp(Cond::AboveEq, b1, b.iconst(0x90), err_blk);
    b.jmp(seq4_ok);

    b.switch_to(seq4_ok);
    b.mov(i, b.add_imm(i, 4));
    b.jmp(utf8_cond);

    b.switch_to(ok_ret_blk);
    let ok_p = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(ok_p, 0, b.iconst(0), MemWidth::U64);
    b.store(ok_p, 8, s, MemWidth::U64);
    b.ret(Some(ok_p));

    b.switch_to(err_blk);
    let err_p = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(err_p, 0, b.iconst(1), MemWidth::U64);
    b.store(err_p, 8, b.rodata_addr(pool.msg_bad_utf8), MemWidth::U64);
    b.ret(Some(err_p));
    b.finish()
}
