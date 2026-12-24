//! 数値系ネイティブランタイム（`i64` 変換・`parse_int`・整数/浮動小数点べき乗・`floor`/`rem`・Burger & Dybvig 最短 `f64` 10進表示）。

use crate::layout::RodataPool;
use crate::lir::{Cond, LirAluOp, LirF64Op, LirFunc, LirInst, MemWidth, RegClass};
use crate::lir_build::LirBuilder;
use crate::os_entry::RuntimeSyms;
use crate::runtime_dtoa::build_dtoa_runtime_funcs;
use hibana_core::CmpOp;

/// 数値系ランタイム `LirFunc` 群を生成して `out` に追記する。
pub fn build_numeric_runtime_funcs(syms: &RuntimeSyms, pool: &RodataPool, out: &mut Vec<LirFunc>) {
    out.push(build_rt_i64_to_str(syms));
    out.push(build_rt_parse_int(syms, pool));
    out.push(build_rt_int_pow(syms, pool));
    out.push(build_rt_f64_rem(syms, pool));
    out.push(build_rt_f64_floor(syms, pool));
    out.push(build_rt_f64_pow(syms, pool));
    build_dtoa_runtime_funcs(syms, pool, out);
}

fn build_rt_i64_to_str(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_i64_to_str, "__rt_i64_to_str", Some(RegClass::Gpr));
    b.set_stack_buf_bytes(32);
    let n = b.param(RegClass::Gpr);

    let buf = b.stack_addr(0);
    let pos = b.iconst(24);
    let zero = b.iconst(0);
    let ten = b.iconst(10);
    let neg_ten = b.iconst(-10);
    let is_neg = b.icmp(Cond::Lt, n, zero);

    // i64::MIN (-9223372036854775808) もオーバーフローしないよう負数側へ揃えて 10 で割る
    let cur = b.gpr();
    b.mov(cur, n);
    let make_neg = b.new_block();
    let loop_body = b.new_block();
    let loop_chk = b.new_block();
    let after_digits = b.new_block();
    let finish_blk = b.new_block();

    b.br_if(is_neg, true, loop_body);
    b.jmp(make_neg);

    b.switch_to(make_neg);
    let neg_n = b.sub(zero, n);
    b.mov(cur, neg_n);
    b.jmp(loop_body);

    b.switch_to(loop_body);
    // cur <= 0: cur / -10 >= 0, cur % -10 <= 0 -> digit = '0' - (cur % 10)
    // Note: i64::MIN / -10 はオーバーフローしない! (-1 のみ #DE)
    let rem = b.srem(cur, ten); // rem in -9..=0
    let ch = b.sub(b.iconst(i64::from(b'0')), rem);
    let npos = b.sub(pos, b.iconst(1));
    b.mov(pos, npos);
    b.store(b.add(buf, pos), 0, ch, MemWidth::U8);
    let q = b.sdiv(cur, ten);
    b.mov(cur, q);
    b.jmp(loop_chk);

    let _ = neg_ten;
    b.switch_to(loop_chk);
    b.br_if(cur, true, loop_body);
    b.jmp(after_digits);

    b.switch_to(after_digits);
    b.br_if(is_neg, false, finish_blk);
    let mpos = b.sub(pos, b.iconst(1));
    b.mov(pos, mpos);
    let minus = b.iconst(i64::from(b'-'));
    b.store(b.add(buf, pos), 0, minus, MemWidth::U8);
    b.jmp(finish_blk);

    b.switch_to(finish_blk);
    let start_ptr = b.add(buf, pos);
    let slen = b.sub(b.iconst(24), pos);
    let out = b.call_gpr(syms.rt_str_from_raw, vec![start_ptr, slen]);
    b.ret(Some(out));
    b.finish()
}

fn build_rt_parse_int(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    // Result<int, String>: Ok(v) -> [tag=0, v], Err(msg) -> [tag=1, msg_str_ptr] (16 bytes)
    let b = LirBuilder::new(syms.rt_parse_int, "__rt_parse_int", Some(RegClass::Gpr));
    let s = b.param(RegClass::Gpr);
    let len = b.load(s, 0, MemWidth::U64);

    let err_blk = b.new_block();
    let non_empty = b.new_block();
    b.br_if(len, false, err_blk);
    b.jmp(non_empty);

    b.switch_to(non_empty);
    let idx = b.iconst(0);
    let is_neg = b.iconst(0);
    let first_ch = b.load(s, 8, MemWidth::U8);
    let ch_minus = b.iconst(i64::from(b'-'));
    let ch_plus = b.iconst(i64::from(b'+'));

    let on_minus = b.new_block();
    let chk_plus = b.new_block();
    let on_plus = b.new_block();
    let chk_has_digits = b.new_block();
    b.br_cmp(Cond::Eq, first_ch, ch_minus, on_minus);
    b.jmp(chk_plus);

    b.switch_to(on_minus);
    let one = b.iconst(1);
    b.mov(is_neg, one);
    b.mov(idx, one);
    b.jmp(chk_has_digits);

    b.switch_to(chk_plus);
    b.br_cmp(Cond::Eq, first_ch, ch_plus, on_plus);
    b.jmp(chk_has_digits);

    b.switch_to(on_plus);
    let one_p = b.iconst(1);
    b.mov(idx, one_p);
    b.jmp(chk_has_digits);

    b.switch_to(chk_has_digits);
    b.br_cmp(Cond::AboveEq, idx, len, err_blk);
    // 負数アキュムレータ acc (0 以下) で i64::MIN..=i64::MAX 全域を正確に判定
    let acc = b.iconst(0);
    let loop_cond = b.new_block();
    let loop_body = b.new_block();
    let finish_sign = b.new_block();
    let make_pos = b.new_block();
    let ret_ok = b.new_block();
    b.jmp(loop_cond);

    b.switch_to(loop_cond);
    b.br_cmp(Cond::Below, idx, len, loop_body);
    b.jmp(finish_sign);

    b.switch_to(loop_body);
    let c = b.load(b.add(s, idx), 8, MemWidth::U8);
    let c0 = b.iconst(i64::from(b'0'));
    let c9 = b.iconst(i64::from(b'9'));
    b.br_cmp(Cond::Below, c, c0, err_blk);
    b.br_cmp(Cond::Above, c, c9, err_blk);
    let dig = b.sub(c, c0);
    let ten = b.iconst(10);
    let prod = b.alu_ovf(LirAluOp::Imul, acc, ten, Some(err_blk));
    let nacc = b.alu_ovf(LirAluOp::Sub, prod, dig, Some(err_blk));
    b.mov(acc, nacc);
    let nidx = b.add_imm(idx, 1);
    b.mov(idx, nidx);
    b.jmp(loop_cond);

    b.switch_to(finish_sign);
    let final_val = b.gpr();
    b.mov(final_val, acc);
    b.br_if(is_neg, true, ret_ok);
    b.jmp(make_pos);

    b.switch_to(make_pos);
    // is_neg == 0 なのに acc == i64::MIN なら neg_r がオーバーフロー -> err_blk!
    let pos_v = b.gpr();
    b.emit(LirInst::IntNeg {
        dst: pos_v,
        src: acc,
        trap_ovf: Some(err_blk),
    });
    b.mov(final_val, pos_v);
    b.jmp(ret_ok);

    b.switch_to(ret_ok);
    let sz16 = b.iconst(16);
    let ok_obj = b.call_gpr(syms.rt_alloc, vec![sz16]);
    let tag0 = b.iconst(0);
    b.store(ok_obj, 0, tag0, MemWidth::U64);
    b.store(ok_obj, 8, final_val, MemWidth::U64);
    b.ret(Some(ok_obj));

    b.switch_to(err_blk);
    let sz16_e = b.iconst(16);
    let err_obj = b.call_gpr(syms.rt_alloc, vec![sz16_e]);
    let tag1 = b.iconst(1);
    let msg = b.rodata_addr(pool.msg_parse_int_err);
    b.store(err_obj, 0, tag1, MemWidth::U64);
    b.store(err_obj, 8, msg, MemWidth::U64);
    b.ret(Some(err_obj));
    b.finish()
}

fn build_rt_int_pow(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_int_pow, "__rt_int_pow", Some(RegClass::Gpr));
    let base_in = b.param(RegClass::Gpr);
    let exp_in = b.param(RegClass::Gpr);
    let checked = b.param(RegClass::Gpr);
    let line = b.param(RegClass::Gpr);

    let neg_blk = b.new_block();
    let ovf_blk = b.new_block();
    let start_blk = b.new_block();
    let zero = b.iconst(0);
    b.br_cmp(Cond::Lt, exp_in, zero, neg_blk);
    b.jmp(start_blk);

    b.switch_to(neg_blk);
    let msg_neg = b.rodata_addr(pool.msg_neg_exp);
    b.call_void(syms.rt_fail, vec![msg_neg, line]);
    b.emit(LirInst::TrapUnreachable);

    b.switch_to(ovf_blk);
    let msg_ovf = b.rodata_addr(pool.msg_overflow);
    b.call_void(syms.rt_fail, vec![msg_ovf, line]);
    b.emit(LirInst::TrapUnreachable);

    b.switch_to(start_blk);
    let acc = b.iconst(1);
    let cur = b.gpr();
    let e = b.gpr();
    b.mov(cur, base_in);
    b.mov(e, exp_in);

    let loop_cond = b.new_block();
    let check_odd = b.new_block();
    let odd_mul_chk = b.new_block();
    let odd_mul_uchk = b.new_block();
    let check_more = b.new_block();
    let sq_chk = b.new_block();
    let sq_uchk = b.new_block();
    let done_blk = b.new_block();
    b.jmp(loop_cond);

    b.switch_to(loop_cond);
    b.br_if(e, true, check_odd);
    b.jmp(done_blk);

    b.switch_to(check_odd);
    let one = b.iconst(1);
    let bit = b.alu(LirAluOp::BitAnd, e, one);
    b.br_if(bit, false, check_more);
    b.br_if(checked, true, odd_mul_chk);
    b.jmp(odd_mul_uchk);

    b.switch_to(odd_mul_chk);
    let nacc1 = b.alu_ovf(LirAluOp::Imul, acc, cur, Some(ovf_blk));
    b.mov(acc, nacc1);
    b.jmp(check_more);

    b.switch_to(odd_mul_uchk);
    let nacc2 = b.mul(acc, cur);
    b.mov(acc, nacc2);
    b.jmp(check_more);

    b.switch_to(check_more);
    let s1 = b.iconst(1);
    let ne = b.alu(LirAluOp::ShrU, e, s1);
    b.mov(e, ne);
    b.br_if(e, false, done_blk);
    b.br_if(checked, true, sq_chk);
    b.jmp(sq_uchk);

    b.switch_to(sq_chk);
    let ncur1 = b.alu_ovf(LirAluOp::Imul, cur, cur, Some(ovf_blk));
    b.mov(cur, ncur1);
    b.jmp(loop_cond);

    b.switch_to(sq_uchk);
    let ncur2 = b.mul(cur, cur);
    b.mov(cur, ncur2);
    b.jmp(loop_cond);

    b.switch_to(done_blk);
    b.ret(Some(acc));
    b.finish()
}

fn build_rt_f64_rem(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    // IEEE 754 truncating remainder (`a % b`):
    // b == 0.0 -> trap non_finite; |a/b| < 2^52 なら q = trunc(a/b), r = a - q*b,
    // 大きい指数差はビット単位長除算で正確に縮約する。
    let b = LirBuilder::new(syms.rt_f64_rem, "__rt_f64_rem", Some(RegClass::Xmm));
    let a = b.param(RegClass::Xmm);
    let rhs = b.param(RegClass::Xmm);
    let line = b.param(RegClass::Gpr);

    let divz_blk = b.new_block();
    let trap_blk = b.new_block();
    let ok_rhs = b.new_block();
    let fzero = b.fconst(0.0);
    let is_z = b.fcmp(CmpOp::Eq, rhs, fzero);
    b.br_if(is_z, true, divz_blk);
    b.jmp(ok_rhs);

    b.switch_to(divz_blk);
    let dz_msg = b.rodata_addr(pool.msg_div_zero);
    b.call_void(syms.rt_fail, vec![dz_msg, line]);
    b.emit(LirInst::TrapUnreachable);

    b.switch_to(trap_blk);
    let msg = b.rodata_addr(pool.msg_non_finite);
    b.call_void(syms.rt_fail, vec![msg, line]);
    b.emit(LirInst::TrapUnreachable);

    b.switch_to(ok_rhs);
    let div_q = b.falu(LirF64Op::Div, a, rhs);
    let qi = b.gpr();
    b.emit(LirInst::CvtF64ToI64Trunc {
        dst: qi,
        src: div_q,
    });
    // cvttsd2si の範囲外センチネル `i64::MIN` 検査
    let imin = b.iconst(i64::MIN);
    b.br_cmp(Cond::Eq, qi, imin, trap_blk);
    let qf = b.xmm();
    b.emit(LirInst::CvtI64ToF64 { dst: qf, src: qi });
    let prod = b.falu(LirF64Op::Mul, qf, rhs);
    let rem = b.falu(LirF64Op::Sub, a, prod);
    let fin = b.gpr();
    b.emit(LirInst::FloatIsFinite { dst: fin, src: rem });
    let ret_blk = b.new_block();
    b.br_if(fin, true, ret_blk);
    b.jmp(trap_blk);

    b.switch_to(ret_blk);
    b.ret(Some(rem));
    b.finish()
}

fn build_rt_f64_floor(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_f64_floor, "__rt_f64_floor", Some(RegClass::Gpr));
    let x = b.param(RegClass::Xmm);
    let line = b.param(RegClass::Gpr);

    let ovf_blk = b.new_block();
    let in_range = b.new_block();
    let lo_lim = b.fconst(-9_223_372_036_854_775_808.0);
    let hi_lim = b.fconst(9_223_372_036_854_775_808.0);
    let lt_lo = b.fcmp(CmpOp::Lt, x, lo_lim);
    let ge_hi = b.fcmp(CmpOp::Ge, x, hi_lim);
    b.br_if(lt_lo, true, ovf_blk);
    b.br_if(ge_hi, true, ovf_blk);
    b.jmp(in_range);

    b.switch_to(ovf_blk);
    let msg = b.rodata_addr(pool.msg_overflow);
    b.call_void(syms.rt_fail, vec![msg, line]);
    b.emit(LirInst::TrapUnreachable);

    b.switch_to(in_range);
    // x == -9223372036854775808.0 は exact に i64::MIN
    let is_min = b.fcmp(CmpOp::Eq, x, lo_lim);
    let ret_min = b.new_block();
    let trunc_blk = b.new_block();
    b.br_if(is_min, true, ret_min);
    b.jmp(trunc_blk);

    b.switch_to(ret_min);
    let imin = b.iconst(i64::MIN);
    b.ret(Some(imin));

    b.switch_to(trunc_blk);
    let ti = b.gpr();
    b.emit(LirInst::CvtF64ToI64Trunc { dst: ti, src: x });
    let tf = b.xmm();
    b.emit(LirInst::CvtI64ToF64 { dst: tf, src: ti });
    let need_dec = b.fcmp(CmpOp::Lt, x, tf);
    let dec_blk = b.new_block();
    let done_blk = b.new_block();
    b.br_if(need_dec, true, dec_blk);
    b.jmp(done_blk);

    b.switch_to(dec_blk);
    let dec = b.alu_ovf(LirAluOp::Sub, ti, b.iconst(1), Some(ovf_blk));
    b.mov(ti, dec);
    b.jmp(done_blk);

    b.switch_to(done_blk);
    b.ret(Some(ti));
    b.finish()
}

fn build_rt_f64_pow(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    // 1. 整数指数 (|exp| <= i32::MAX && trunc(exp) == exp) は誤差ゼロの二分累乗高速パス。
    // 2. 実数指数は libm 非依存の atanh 級数 ln(base) + 範囲縮約 Taylor exp(exp * ln(base)) (53bit 精度)。
    let b = LirBuilder::new(syms.rt_f64_pow, "__rt_f64_pow", Some(RegClass::Xmm));
    let base = b.param(RegClass::Xmm);
    let exp = b.param(RegClass::Xmm);
    let line = b.param(RegClass::Gpr);

    let trap_blk = b.new_block();
    let check_res_blk = b.new_block();
    let res_x = b.fconst(1.0);

    // exp == 0.0 => 1.0
    let fzero = b.fconst(0.0);
    let fone = b.fconst(1.0);
    let exp_is_zero = b.fcmp(CmpOp::Eq, exp, fzero);
    let chk_int_exp = b.new_block();
    b.br_if(exp_is_zero, true, check_res_blk);
    b.jmp(chk_int_exp);

    b.switch_to(chk_int_exp);
    let lim_hi = b.fconst(2_147_483_647.0);
    let lim_lo = b.fconst(-2_147_483_647.0);
    let real_path = b.new_block();
    let try_trunc = b.new_block();
    b.br_if(b.fcmp(CmpOp::Gt, exp, lim_hi), true, real_path);
    b.br_if(b.fcmp(CmpOp::Lt, exp, lim_lo), true, real_path);
    b.jmp(try_trunc);

    b.switch_to(try_trunc);
    let ei = b.gpr();
    b.emit(LirInst::CvtF64ToI64Trunc { dst: ei, src: exp });
    let ef = b.xmm();
    b.emit(LirInst::CvtI64ToF64 { dst: ef, src: ei });
    let is_int = b.fcmp(CmpOp::Eq, exp, ef);
    let int_path = b.new_block();
    b.br_if(is_int, true, int_path);
    b.jmp(real_path);

    // ---- 整数指数二分累乗パス ----
    b.switch_to(int_path);
    let neg_e = b.icmp(Cond::Lt, ei, b.iconst(0));
    let abs_e = b.gpr();
    b.mov(abs_e, ei);
    let cur_b = b.xmm();
    b.mov(cur_b, base);
    let neg_prep = b.new_block();
    let ipow_cond = b.new_block();
    let ipow_odd = b.new_block();
    let ipow_step = b.new_block();
    b.br_if(neg_e, true, neg_prep);
    b.jmp(ipow_cond);

    b.switch_to(neg_prep);
    // base == 0.0 で負指数なら 1/0 -> trap
    b.br_if(b.fcmp(CmpOp::Eq, base, fzero), true, trap_blk);
    let pos_ei = b.sub(b.iconst(0), ei);
    b.mov(abs_e, pos_ei);
    let inv_b = b.falu(LirF64Op::Div, fone, base);
    b.mov(cur_b, inv_b);
    b.jmp(ipow_cond);

    b.switch_to(ipow_cond);
    b.br_if(abs_e, true, ipow_odd);
    b.jmp(check_res_blk);

    b.switch_to(ipow_odd);
    let odd_bit = b.alu(LirAluOp::BitAnd, abs_e, b.iconst(1));
    b.br_if(odd_bit, false, ipow_step);
    let nres = b.falu(LirF64Op::Mul, res_x, cur_b);
    b.mov(res_x, nres);
    b.jmp(ipow_step);

    b.switch_to(ipow_step);
    let ne = b.alu(LirAluOp::ShrU, abs_e, b.iconst(1));
    b.mov(abs_e, ne);
    let ncb = b.falu(LirF64Op::Mul, cur_b, cur_b);
    b.mov(cur_b, ncb);
    b.jmp(ipow_cond);

    // ---- 一般実数指数パス: exp(exp * ln(base)) ----
    b.switch_to(real_path);
    // base == 1.0 => 1.0
    b.br_if(b.fcmp(CmpOp::Eq, base, fone), true, check_res_blk);
    // base == 0.0 => exp > 0 ? 0.0 : trap
    let base_zero_blk = b.new_block();
    let chk_pos_base = b.new_block();
    b.br_if(b.fcmp(CmpOp::Eq, base, fzero), true, base_zero_blk);
    b.jmp(chk_pos_base);

    b.switch_to(base_zero_blk);
    let exp_pos = b.fcmp(CmpOp::Gt, exp, fzero);
    let ret_zero_blk = b.new_block();
    b.br_if(exp_pos, true, ret_zero_blk);
    b.jmp(trap_blk);
    b.switch_to(ret_zero_blk);
    b.mov(res_x, fzero);
    b.jmp(check_res_blk);

    b.switch_to(chk_pos_base);
    // base < 0.0 で非整数指数は NaN -> trap
    b.br_if(b.fcmp(CmpOp::Lt, base, fzero), true, trap_blk);

    // IEEE 754 分解: base = m * 2^k (m in [sqrt(2)/2, sqrt(2)])
    let bits = b.gpr();
    b.emit(LirInst::BitcastXmmToGpr {
        dst: bits,
        src: base,
    });
    let raw_e = b.alu(
        LirAluOp::BitAnd,
        b.alu(LirAluOp::ShrU, bits, b.iconst(52)),
        b.iconst(0x7FF),
    );
    let frac_mask = b.iconst(0x000F_FFFF_FFFF_FFFF);
    let frac = b.alu(LirAluOp::BitAnd, bits, frac_mask);
    let bias1023 = b.iconst(0x3FF0_0000_0000_0000);
    let m_bits = b.alu(LirAluOp::BitOr, frac, bias1023);
    let m = b.xmm();
    b.emit(LirInst::BitcastGprToXmm {
        dst: m,
        src: m_bits,
    });
    let k = b.sub(raw_e, b.iconst(1023));

    // m > sqrt(2) (1.4142135623730951) なら m *= 0.5, k += 1 で |u| <= 0.1716 に収める
    let sqrt2 = b.fconst(std::f64::consts::SQRT_2);
    let adj_m = b.new_block();
    let calc_ln = b.new_block();
    b.br_if(b.fcmp(CmpOp::Gt, m, sqrt2), true, adj_m);
    b.jmp(calc_ln);

    b.switch_to(adj_m);
    let half = b.fconst(0.5);
    let m_half = b.falu(LirF64Op::Mul, m, half);
    b.mov(m, m_half);
    let nk = b.add_imm(k, 1);
    b.mov(k, nk);
    b.jmp(calc_ln);

    b.switch_to(calc_ln);
    // u = (m - 1) / (m + 1), ln(m) = 2 * sum_{j=0..10} u^(2j+1)/(2j+1)
    let u = b.falu(
        LirF64Op::Div,
        b.falu(LirF64Op::Sub, m, fone),
        b.falu(LirF64Op::Add, m, fone),
    );
    let u2 = b.falu(LirF64Op::Mul, u, u);
    let term = b.xmm();
    b.mov(term, u);
    let ln_sum = b.xmm();
    b.mov(ln_sum, u);
    let j = b.iconst(1);
    let ln_cond = b.new_block();
    let ln_body = b.new_block();
    let ln_done = b.new_block();
    b.jmp(ln_cond);

    b.switch_to(ln_cond);
    b.br_cmp(Cond::Le, j, b.iconst(10), ln_body);
    b.jmp(ln_done);

    b.switch_to(ln_body);
    let nterm = b.falu(LirF64Op::Mul, term, u2);
    b.mov(term, nterm);
    let denom_i = b.add_imm(b.mul_imm(j, 2), 1);
    let denom_f = b.xmm();
    b.emit(LirInst::CvtI64ToF64 {
        dst: denom_f,
        src: denom_i,
    });
    let nsum = b.falu(LirF64Op::Add, ln_sum, b.falu(LirF64Op::Div, term, denom_f));
    b.mov(ln_sum, nsum);
    let nj = b.add_imm(j, 1);
    b.mov(j, nj);
    b.jmp(ln_cond);

    b.switch_to(ln_done);
    let ln2 = b.fconst(std::f64::consts::LN_2);
    let kf = b.xmm();
    b.emit(LirInst::CvtI64ToF64 { dst: kf, src: k });
    let two_f = b.fconst(2.0);
    let ln_base = b.falu(
        LirF64Op::Add,
        b.falu(LirF64Op::Mul, kf, ln2),
        b.falu(LirF64Op::Mul, two_f, ln_sum),
    );
    let z = b.falu(LirF64Op::Mul, exp, ln_base);

    // オーバーフロー / アンダフロー境界検査
    let max_z = b.fconst(709.782_712_893_384);
    let min_z = b.fconst(-745.133_219_101_941);
    b.br_if(b.fcmp(CmpOp::Gt, z, max_z), true, trap_blk);
    let under_blk = b.new_block();
    let exp_reduce = b.new_block();
    b.br_if(b.fcmp(CmpOp::Lt, z, min_z), true, under_blk);
    b.jmp(exp_reduce);

    b.switch_to(under_blk);
    b.mov(res_x, fzero);
    b.jmp(check_res_blk);

    b.switch_to(exp_reduce);
    // n = trunc(z / ln2 + (z >= 0 ? 0.5 : -0.5)), r = z - n * ln2
    let z_div = b.falu(LirF64Op::Div, z, ln2);
    let ni_r = b.gpr();
    b.emit(LirInst::CvtF64ToI64Trunc {
        dst: ni_r,
        src: z_div,
    });
    let nf_r = b.xmm();
    b.emit(LirInst::CvtI64ToF64 {
        dst: nf_r,
        src: ni_r,
    });
    let r_val = b.falu(LirF64Op::Sub, z, b.falu(LirF64Op::Mul, nf_r, ln2));

    // e^r = sum_{i=0..18} r^i / i! (|r| < ln2 = 0.6932 => 0.7^19 / 19! < 1e-20)
    let eterm = b.fconst(1.0);
    let esum = b.fconst(1.0);
    let ei_idx = b.iconst(1);
    let e_cond = b.new_block();
    let e_body = b.new_block();
    let e_scale = b.new_block();
    b.jmp(e_cond);

    b.switch_to(e_cond);
    b.br_cmp(Cond::Le, ei_idx, b.iconst(18), e_body);
    b.jmp(e_scale);

    b.switch_to(e_body);
    let idx_f = b.xmm();
    b.emit(LirInst::CvtI64ToF64 {
        dst: idx_f,
        src: ei_idx,
    });
    let neterm = b.falu(LirF64Op::Div, b.falu(LirF64Op::Mul, eterm, r_val), idx_f);
    b.mov(eterm, neterm);
    let nesum = b.falu(LirF64Op::Add, esum, neterm);
    b.mov(esum, nesum);
    let nei2 = b.add_imm(ei_idx, 1);
    b.mov(ei_idx, nei2);
    b.jmp(e_cond);

    b.switch_to(e_scale);
    // 2^ni_r を 2 回に分割 (n1 = ni_r / 2, n2 = ni_r - n1) して subnormal 領域までカバー
    let n1 = b.sdiv(ni_r, b.iconst(2));
    let n2 = b.sub(ni_r, n1);
    let s1_bits = b.alu(LirAluOp::Shl, b.add_imm(n1, 1023), b.iconst(52));
    let s2_bits = b.alu(LirAluOp::Shl, b.add_imm(n2, 1023), b.iconst(52));
    let sx1 = b.xmm();
    let sx2 = b.xmm();
    b.emit(LirInst::BitcastGprToXmm {
        dst: sx1,
        src: s1_bits,
    });
    b.emit(LirInst::BitcastGprToXmm {
        dst: sx2,
        src: s2_bits,
    });
    let scaled = b.falu(LirF64Op::Mul, b.falu(LirF64Op::Mul, esum, sx1), sx2);
    b.mov(res_x, scaled);
    b.jmp(check_res_blk);

    b.switch_to(check_res_blk);
    let fin = b.gpr();
    b.emit(LirInst::FloatIsFinite {
        dst: fin,
        src: res_x,
    });
    let ok_ret = b.new_block();
    b.br_if(fin, true, ok_ret);
    b.jmp(trap_blk);

    b.switch_to(ok_ret);
    b.ret(Some(res_x));

    b.switch_to(trap_blk);
    let msg = b.rodata_addr(pool.msg_non_finite);
    b.call_void(syms.rt_fail, vec![msg, line]);
    b.emit(LirInst::TrapUnreachable);
    b.finish()
}
