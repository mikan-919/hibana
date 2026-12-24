//! Burger & Dybvig 基数 10^9 (40 limb) 最短 round-trip `f64` 10進フォーマッタ（`libc` 非依存）。

use crate::layout::RodataPool;
use crate::lir::{Cond, LirAluOp, LirFunc, MemWidth, RegClass};
use crate::lir_build::LirBuilder;
use crate::os_entry::RuntimeSyms;

const BIG_BASE: i64 = 1_000_000_000;

pub fn build_dtoa_runtime_funcs(syms: &RuntimeSyms, pool: &RodataPool, out: &mut Vec<LirFunc>) {
    out.push(build_big_init(syms));
    out.push(build_big_copy(syms));
    out.push(build_big_mul(syms));
    out.push(build_big_cmp(syms));
    out.push(build_big_sub(syms));
    out.push(build_rt_f64_to_str(syms, pool));
}

fn build_big_init(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.big_init, "__big_init", None);
    let p = b.param(RegClass::Gpr);
    let val_in = b.param(RegClass::Gpr);

    let v = b.gpr();
    b.mov(v, val_in);
    let len = b.iconst(0);
    let base = b.iconst(BIG_BASE);

    let body = b.new_block();
    let done = b.new_block();
    b.jmp(body);

    b.switch_to(body);
    let limb = b.srem(v, base);
    let nv = b.sdiv(v, base);
    b.store(b.add(p, b.mul_imm(len, 8)), 8, limb, MemWidth::U64);
    b.mov(v, nv);
    b.mov(len, b.add_imm(len, 1));
    b.br_if(v, true, body);
    b.jmp(done);

    b.switch_to(done);
    b.store(p, 0, len, MemWidth::U64);
    b.ret(None);
    b.finish()
}

fn build_big_copy(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.big_copy, "__big_copy", None);
    let dst = b.param(RegClass::Gpr);
    let src = b.param(RegClass::Gpr);
    let len = b.load(src, 0, MemWidth::U64);
    let bytes = b.add_imm(b.mul_imm(len, 8), 8);
    b.call_void(syms.rt_memcpy, vec![dst, src, bytes]);
    b.ret(None);
    b.finish()
}

fn build_big_mul(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.big_mul, "__big_mul", None);
    let p = b.param(RegClass::Gpr);
    let factor = b.param(RegClass::Gpr);

    let n = b.load(p, 0, MemWidth::U64);
    let carry = b.iconst(0);
    let i = b.iconst(0);
    let base = b.iconst(BIG_BASE);

    let cond = b.new_block();
    let body = b.new_block();
    let after = b.new_block();
    let push_c = b.new_block();
    let done = b.new_block();
    b.jmp(cond);

    b.switch_to(cond);
    b.br_cmp(Cond::Lt, i, n, body);
    b.jmp(after);

    b.switch_to(body);
    let slot = b.add(p, b.mul_imm(i, 8));
    let x = b.load(slot, 8, MemWidth::U64);
    let d = b.add(b.mul(x, factor), carry);
    b.store(slot, 8, b.srem(d, base), MemWidth::U64);
    b.mov(carry, b.sdiv(d, base));
    b.mov(i, b.add_imm(i, 1));
    b.jmp(cond);

    b.switch_to(after);
    b.br_if(carry, true, push_c);
    b.jmp(done);

    b.switch_to(push_c);
    b.store(b.add(p, b.mul_imm(n, 8)), 8, carry, MemWidth::U64);
    b.store(p, 0, b.add_imm(n, 1), MemWidth::U64);
    b.jmp(done);

    b.switch_to(done);
    b.ret(None);
    b.finish()
}

fn build_big_cmp(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.big_cmp, "__big_cmp", Some(RegClass::Gpr));
    let a = b.param(RegClass::Gpr);
    let c = b.param(RegClass::Gpr);

    let na = b.load(a, 0, MemWidth::U64);
    let nc = b.load(c, 0, MemWidth::U64);
    let lt_blk = b.new_block();
    let gt_blk = b.new_block();
    let loop_init = b.new_block();
    b.br_cmp(Cond::Lt, na, nc, lt_blk);
    b.br_cmp(Cond::Gt, na, nc, gt_blk);
    b.jmp(loop_init);

    b.switch_to(loop_init);
    let i = b.gpr();
    b.mov(i, na);
    let cond = b.new_block();
    let body = b.new_block();
    let eq_blk = b.new_block();
    b.jmp(cond);

    b.switch_to(cond);
    b.br_cmp(Cond::Gt, i, b.iconst(0), body);
    b.jmp(eq_blk);

    b.switch_to(body);
    b.mov(i, b.sub(i, b.iconst(1)));
    let off = b.mul_imm(i, 8);
    let xa = b.load(b.add(a, off), 8, MemWidth::U64);
    let xc = b.load(b.add(c, off), 8, MemWidth::U64);
    b.br_cmp(Cond::Lt, xa, xc, lt_blk);
    b.br_cmp(Cond::Gt, xa, xc, gt_blk);
    b.jmp(cond);

    b.switch_to(lt_blk);
    b.ret(Some(b.iconst(-1)));
    b.switch_to(gt_blk);
    b.ret(Some(b.iconst(1)));
    b.switch_to(eq_blk);
    b.ret(Some(b.iconst(0)));
    b.finish()
}

fn build_big_sub(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.big_sub, "__big_sub", None);
    let a = b.param(RegClass::Gpr);
    let c = b.param(RegClass::Gpr);

    let na = b.load(a, 0, MemWidth::U64);
    let nc = b.load(c, 0, MemWidth::U64);
    let borrow = b.iconst(0);
    let i = b.iconst(0);
    let base = b.iconst(BIG_BASE);

    let cond = b.new_block();
    let body = b.new_block();
    let sub_c = b.new_block();
    let chk_neg = b.new_block();
    let fix_neg = b.new_block();
    let store_d = b.new_block();
    let trim_cond = b.new_block();
    let trim_chk = b.new_block();
    let done = b.new_block();
    b.jmp(cond);

    b.switch_to(cond);
    b.br_cmp(Cond::Lt, i, na, body);
    let len = b.gpr();
    b.mov(len, na);
    b.jmp(trim_cond);

    b.switch_to(body);
    let off = b.mul_imm(i, 8);
    let d = b.sub(b.load(b.add(a, off), 8, MemWidth::U64), borrow);
    b.br_cmp(Cond::Lt, i, nc, sub_c);
    b.jmp(chk_neg);

    b.switch_to(sub_c);
    b.mov(d, b.sub(d, b.load(b.add(c, off), 8, MemWidth::U64)));
    b.jmp(chk_neg);

    b.switch_to(chk_neg);
    let z = b.iconst(0);
    b.mov(borrow, z);
    b.br_cmp(Cond::Lt, d, z, fix_neg);
    b.jmp(store_d);

    b.switch_to(fix_neg);
    b.mov(d, b.add(d, base));
    b.mov(borrow, b.iconst(1));
    b.jmp(store_d);

    b.switch_to(store_d);
    b.store(b.add(a, off), 8, d, MemWidth::U64);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(cond);

    b.switch_to(trim_cond);
    b.br_cmp(Cond::Gt, len, b.iconst(1), trim_chk);
    b.jmp(done);

    b.switch_to(trim_chk);
    let top = b.load(b.add(a, b.mul_imm(len, 8)), 0, MemWidth::U64);
    b.br_if(top, true, done);
    b.mov(len, b.sub(len, b.iconst(1)));
    b.jmp(trim_cond);

    b.switch_to(done);
    b.store(a, 0, len, MemWidth::U64);
    b.ret(None);
    b.finish()
}

fn build_rt_f64_to_str(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_f64_to_str, "__rt_f64_to_str", Some(RegClass::Gpr));
    b.set_stack_buf_bytes(2336);
    let bits = b.param(RegClass::Gpr);

    let neg = b.alu(LirAluOp::ShrU, bits, b.iconst(63));
    let abs_bits = b.alu(LirAluOp::BitAnd, bits, b.iconst(i64::MAX));
    let zero_blk = b.new_block();
    let non_zero = b.new_block();
    b.br_if(abs_bits, false, zero_blk);
    b.jmp(non_zero);

    b.switch_to(zero_blk);
    let ret_nz = b.new_block();
    let ret_pz = b.new_block();
    b.br_if(neg, true, ret_nz);
    b.jmp(ret_pz);
    b.switch_to(ret_nz);
    b.ret(Some(b.rodata_addr(pool.str_neg_zero)));
    b.switch_to(ret_pz);
    b.ret(Some(b.rodata_addr(pool.str_zero)));

    b.switch_to(non_zero);
    let exp = b.alu(LirAluOp::ShrU, abs_bits, b.iconst(52));
    let frac = b.alu(LirAluOp::BitAnd, abs_bits, b.iconst(4_503_599_627_370_495));
    let mant = b.gpr();
    b.mov(mant, frac);
    let shift = b.iconst(-1076);
    let norm_blk = b.new_block();
    let init_bigs = b.new_block();
    b.br_if(exp, true, norm_blk);
    b.jmp(init_bigs);

    b.switch_to(norm_blk);
    b.mov(mant, b.add(frac, b.iconst(4_503_599_627_370_496)));
    b.mov(shift, b.sub(exp, b.iconst(1077)));
    b.jmp(init_bigs);

    b.switch_to(init_bigs);
    let r = b.stack_addr(0);
    let s = b.stack_addr(328);
    let lo = b.stack_addr(656);
    let hi = b.stack_addr(984);
    let ten_s = b.stack_addr(1312);
    let gap = b.stack_addr(1640);
    let twice = b.stack_addr(1968);
    let digits = b.stack_addr(2296);

    b.call_void(syms.big_init, vec![r, b.mul_imm(mant, 4)]);
    let c1 = b.iconst(1);
    let c2 = b.iconst(2);
    let c10 = b.iconst(10);
    b.call_void(syms.big_init, vec![s, c1]);
    let lower = b.iconst(2);
    let chk_lower_frac = b.new_block();
    let after_lower = b.new_block();
    b.br_cmp(Cond::Gt, exp, c1, chk_lower_frac);
    b.jmp(after_lower);
    b.switch_to(chk_lower_frac);
    b.br_if(frac, true, after_lower);
    b.mov(lower, c1);
    b.jmp(after_lower);

    b.switch_to(after_lower);
    b.call_void(syms.big_init, vec![lo, lower]);
    b.call_void(syms.big_init, vec![hi, c2]);

    let sh_pos_cond = b.new_block();
    let sh_pos_body = b.new_block();
    let sh_neg_cond = b.new_block();
    let sh_neg_body = b.new_block();
    let scale_dec = b.new_block();
    b.jmp(sh_pos_cond);

    b.switch_to(sh_pos_cond);
    b.br_cmp(Cond::Gt, shift, b.iconst(0), sh_pos_body);
    b.jmp(sh_neg_cond);
    b.switch_to(sh_pos_body);
    b.call_void(syms.big_mul, vec![r, c2]);
    b.call_void(syms.big_mul, vec![lo, c2]);
    b.call_void(syms.big_mul, vec![hi, c2]);
    b.mov(shift, b.sub(shift, b.iconst(1)));
    b.jmp(sh_pos_cond);

    b.switch_to(sh_neg_cond);
    b.br_cmp(Cond::Lt, shift, b.iconst(0), sh_neg_body);
    b.jmp(scale_dec);
    b.switch_to(sh_neg_body);
    b.call_void(syms.big_mul, vec![s, c2]);
    b.mov(shift, b.add_imm(shift, 1));
    b.jmp(sh_neg_cond);

    b.switch_to(scale_dec);
    let decimal = b.iconst(0);
    b.call_void(syms.big_copy, vec![ten_s, s]);
    b.call_void(syms.big_mul, vec![ten_s, c10]);

    let ge10_cond = b.new_block();
    let ge10_body = b.new_block();
    let lt1_cond = b.new_block();
    let lt1_body = b.new_block();
    let gen_init = b.new_block();
    b.jmp(ge10_cond);

    b.switch_to(ge10_cond);
    let cmp1 = b.call_gpr(syms.big_cmp, vec![r, ten_s]);
    b.br_cmp(Cond::Ge, cmp1, b.iconst(0), ge10_body);
    b.jmp(lt1_cond);
    b.switch_to(ge10_body);
    b.call_void(syms.big_mul, vec![s, c10]);
    b.call_void(syms.big_mul, vec![ten_s, c10]);
    b.mov(decimal, b.add_imm(decimal, 1));
    b.jmp(ge10_cond);

    b.switch_to(lt1_cond);
    let cmp2 = b.call_gpr(syms.big_cmp, vec![r, s]);
    b.br_cmp(Cond::Lt, cmp2, b.iconst(0), lt1_body);
    b.jmp(gen_init);
    b.switch_to(lt1_body);
    b.call_void(syms.big_mul, vec![r, c10]);
    b.call_void(syms.big_mul, vec![lo, c10]);
    b.call_void(syms.big_mul, vec![hi, c10]);
    b.mov(decimal, b.sub(decimal, b.iconst(1)));
    b.jmp(lt1_cond);

    b.switch_to(gen_init);
    let count = b.iconst(0);
    let inclusive = b.icmp(
        Cond::Eq,
        b.alu(LirAluOp::BitAnd, mant, b.iconst(1)),
        b.iconst(0),
    );

    let gen_loop = b.new_block();
    let dig_cond = b.new_block();
    let dig_sub = b.new_block();
    let dig_done = b.new_block();
    let chk_low_inc = b.new_block();
    let after_low = b.new_block();
    let chk_hi_inc = b.new_block();
    let after_hi = b.new_block();
    let stop_blk = b.new_block();
    let cont_blk = b.new_block();
    let trim_digits = b.new_block();
    b.jmp(gen_loop);

    b.switch_to(gen_loop);
    let digit = b.iconst(0);
    b.jmp(dig_cond);

    b.switch_to(dig_cond);
    let dc = b.call_gpr(syms.big_cmp, vec![r, s]);
    b.br_cmp(Cond::Ge, dc, b.iconst(0), dig_sub);
    b.jmp(dig_done);
    b.switch_to(dig_sub);
    b.call_void(syms.big_sub, vec![r, s]);
    b.mov(digit, b.add_imm(digit, 1));
    b.jmp(dig_cond);

    b.switch_to(dig_done);
    b.store(b.add(digits, count), 0, digit, MemWidth::U8);
    b.mov(count, b.add_imm(count, 1));

    let low_cmp = b.call_gpr(syms.big_cmp, vec![r, lo]);
    b.call_void(syms.big_copy, vec![gap, s]);
    b.call_void(syms.big_sub, vec![gap, r]);
    let hi_cmp = b.call_gpr(syms.big_cmp, vec![gap, hi]);

    let is_low = b.icmp(Cond::Lt, low_cmp, b.iconst(0));
    b.br_if(is_low, true, after_low);
    b.br_if(inclusive, true, chk_low_inc);
    b.jmp(after_low);
    b.switch_to(chk_low_inc);
    b.mov(is_low, b.icmp(Cond::Eq, low_cmp, b.iconst(0)));
    b.jmp(after_low);

    b.switch_to(after_low);
    let is_hi = b.icmp(Cond::Lt, hi_cmp, b.iconst(0));
    b.br_if(is_hi, true, after_hi);
    b.br_if(inclusive, true, chk_hi_inc);
    b.jmp(after_hi);
    b.switch_to(chk_hi_inc);
    b.mov(is_hi, b.icmp(Cond::Eq, hi_cmp, b.iconst(0)));
    b.jmp(after_hi);

    b.switch_to(after_hi);
    let any_stop = b.alu(LirAluOp::BitOr, is_low, is_hi);
    b.br_if(any_stop, true, stop_blk);
    b.jmp(cont_blk);

    b.switch_to(cont_blk);
    b.br_cmp(Cond::Ge, count, b.iconst(17), trim_digits);
    b.call_void(syms.big_mul, vec![r, c10]);
    b.call_void(syms.big_mul, vec![lo, c10]);
    b.call_void(syms.big_mul, vec![hi, c10]);
    b.jmp(gen_loop);

    b.switch_to(stop_blk);
    b.br_if(is_hi, false, trim_digits);
    b.call_void(syms.big_copy, vec![twice, r]);
    b.call_void(syms.big_mul, vec![twice, c2]);
    let middle = b.call_gpr(syms.big_cmp, vec![twice, s]);
    let round_up = b.new_block();
    let chk_mid = b.new_block();
    let chk_tie = b.new_block();
    b.br_if(is_low, false, round_up);
    b.jmp(chk_mid);

    b.switch_to(chk_mid);
    b.br_cmp(Cond::Gt, middle, b.iconst(0), round_up);
    b.br_cmp(Cond::Eq, middle, b.iconst(0), chk_tie);
    b.jmp(trim_digits);

    b.switch_to(chk_tie);
    let d_odd = b.alu(LirAluOp::BitAnd, digit, b.iconst(1));
    b.br_if(d_odd, true, round_up);
    b.jmp(trim_digits);

    b.switch_to(round_up);
    let pos = b.sub(count, b.iconst(1));
    let carry_cond = b.new_block();
    let carry_chk = b.new_block();
    let carry_after = b.new_block();
    let carry_ovf = b.new_block();
    let carry_inc = b.new_block();
    b.jmp(carry_cond);

    b.switch_to(carry_cond);
    b.br_cmp(Cond::Gt, pos, b.iconst(0), carry_chk);
    b.jmp(carry_after);
    b.switch_to(carry_chk);
    let dp_val = b.load(b.add(digits, pos), 0, MemWidth::U8);
    b.br_cmp(Cond::Ne, dp_val, b.iconst(9), carry_after);
    b.store(b.add(digits, pos), 0, b.iconst(0), MemWidth::U8);
    b.mov(pos, b.sub(pos, b.iconst(1)));
    b.jmp(carry_cond);

    b.switch_to(carry_after);
    let top_d = b.load(b.add(digits, pos), 0, MemWidth::U8);
    b.br_cmp(Cond::Eq, top_d, b.iconst(9), carry_ovf);
    b.jmp(carry_inc);
    b.switch_to(carry_ovf);
    b.store(digits, 0, b.iconst(1), MemWidth::U8);
    b.mov(decimal, b.add_imm(decimal, 1));
    b.jmp(trim_digits);
    b.switch_to(carry_inc);
    b.store(b.add(digits, pos), 0, b.add_imm(top_d, 1), MemWidth::U8);
    b.jmp(trim_digits);

    b.switch_to(trim_digits);
    let tr_cond = b.new_block();
    let tr_chk = b.new_block();
    let ascii_init = b.new_block();
    b.jmp(tr_cond);
    b.switch_to(tr_cond);
    b.br_cmp(Cond::Gt, count, b.iconst(1), tr_chk);
    b.jmp(ascii_init);
    b.switch_to(tr_chk);
    let last_d = b.load(b.add(digits, b.sub(count, b.iconst(1))), 0, MemWidth::U8);
    b.br_if(last_d, true, ascii_init);
    b.mov(count, b.sub(count, b.iconst(1)));
    b.jmp(tr_cond);

    b.switch_to(ascii_init);
    let ai = b.iconst(0);
    let a_cond = b.new_block();
    let a_body = b.new_block();
    let fmt_blk = b.new_block();
    b.jmp(a_cond);
    b.switch_to(a_cond);
    b.br_cmp(Cond::Lt, ai, count, a_body);
    b.jmp(fmt_blk);
    b.switch_to(a_body);
    let ap = b.add(digits, ai);
    let dv = b.load(ap, 0, MemWidth::U8);
    b.store(ap, 0, b.add_imm(dv, 48), MemWidth::U8);
    b.mov(ai, b.add_imm(ai, 1));
    b.jmp(a_cond);

    b.switch_to(fmt_blk);
    let point = b.add_imm(decimal, 1);
    let text = b.rodata_addr(pool.str_empty);
    let case_le0 = b.new_block();
    let chk_ge_cnt = b.new_block();
    let case_ge_cnt = b.new_block();
    let case_mid = b.new_block();
    let apply_sign = b.new_block();

    b.br_cmp(Cond::Le, point, b.iconst(0), case_le0);
    b.jmp(chk_ge_cnt);

    b.switch_to(chk_ge_cnt);
    b.br_cmp(Cond::Ge, point, count, case_ge_cnt);
    b.jmp(case_mid);

    b.switch_to(case_le0);
    let z1 = b.sub(b.iconst(0), point);
    b.mov(text, b.rodata_addr(pool.str_zero_dot));
    let z1_cond = b.new_block();
    let z1_body = b.new_block();
    let z1_done = b.new_block();
    b.jmp(z1_cond);
    b.switch_to(z1_cond);
    b.br_cmp(Cond::Gt, z1, b.iconst(0), z1_body);
    b.jmp(z1_done);
    b.switch_to(z1_body);
    let s0 = b.rodata_addr(pool.str_zero);
    b.mov(text, b.call_gpr(syms.rt_str_concat, vec![text, s0]));
    b.mov(z1, b.sub(z1, b.iconst(1)));
    b.jmp(z1_cond);
    b.switch_to(z1_done);
    let digs_s = b.call_gpr(syms.rt_str_from_raw, vec![digits, count]);
    b.mov(text, b.call_gpr(syms.rt_str_concat, vec![text, digs_s]));
    b.jmp(apply_sign);

    b.switch_to(case_ge_cnt);
    b.mov(text, b.call_gpr(syms.rt_str_from_raw, vec![digits, count]));
    let z2 = b.sub(point, count);
    let z2_cond = b.new_block();
    let z2_body = b.new_block();
    b.jmp(z2_cond);
    b.switch_to(z2_cond);
    b.br_cmp(Cond::Gt, z2, b.iconst(0), z2_body);
    b.jmp(apply_sign);
    b.switch_to(z2_body);
    let s0_2 = b.rodata_addr(pool.str_zero);
    b.mov(text, b.call_gpr(syms.rt_str_concat, vec![text, s0_2]));
    b.mov(z2, b.sub(z2, b.iconst(1)));
    b.jmp(z2_cond);

    b.switch_to(case_mid);
    let head = b.call_gpr(syms.rt_str_from_raw, vec![digits, point]);
    let dot = b.rodata_addr(pool.str_dot);
    let tail_p = b.add(digits, point);
    let tail_l = b.sub(count, point);
    let tail = b.call_gpr(syms.rt_str_from_raw, vec![tail_p, tail_l]);
    let hd = b.call_gpr(syms.rt_str_concat, vec![head, dot]);
    b.mov(text, b.call_gpr(syms.rt_str_concat, vec![hd, tail]));
    b.jmp(apply_sign);

    b.switch_to(apply_sign);
    let ret_blk = b.new_block();
    let add_neg = b.new_block();
    b.br_if(neg, true, add_neg);
    b.jmp(ret_blk);
    b.switch_to(add_neg);
    let m_str = b.rodata_addr(pool.str_minus);
    b.mov(text, b.call_gpr(syms.rt_str_concat, vec![m_str, text]));
    b.jmp(ret_blk);

    b.switch_to(ret_blk);
    b.ret(Some(text));
    b.finish()
}
