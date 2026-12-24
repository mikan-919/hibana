//! 純 Rust LIR で構築される ABI 非依存ネイティブランタイム（バンプアロケータ・UTF-8 文字列・配列・構造比較・文字列化）。
//!
//! すべてのランタイム関数はユーザー関数と同一の Linear Scan レジスタ割り当て＋自己検算器を通過するため、
//! Linux (`SysV AMD64`) と Windows (`Microsoft x64`) の両 ABI に単一実装で完全適合する。

use crate::layout::RodataPool;
use crate::lir::{Cond, GlobalSlot, LirAluOp, LirFunc, LirInst, MemWidth, RegClass, VReg};
use crate::lir_build::LirBuilder;
use crate::os_entry::RuntimeSyms;
use crate::runtime_show::build_show_runtime_funcs;

/// 数値系を除くコアランタイム `LirFunc` 群を生成して `out` に追記する。
pub fn build_core_runtime_funcs(syms: &RuntimeSyms, pool: &RodataPool, out: &mut Vec<LirFunc>) {
    out.push(build_rt_fail(syms, pool));
    out.push(build_rt_println(syms, pool));
    out.push(build_rt_alloc(syms, pool));
    out.push(build_rt_memcpy(syms));
    out.push(build_rt_str_from_raw(syms));
    out.push(build_rt_str_eq(syms));
    out.push(build_rt_str_cmp(syms));
    out.push(build_rt_str_concat(syms));
    out.push(build_rt_str_starts_with(syms));
    out.push(build_rt_str_len(syms));
    out.push(build_rt_str_code(syms));
    out.push(build_rt_str_slice(syms, pool));
    out.push(build_rt_str_chars(syms));
    out.push(build_rt_str_split(syms));
    out.push(build_rt_vec_push(syms));
    out.push(build_rt_vec_set(syms, pool));
    out.push(build_rt_find_ctx(syms));
    build_show_runtime_funcs(syms, pool, out);
}

fn emit_write_str_stderr(b: &LirBuilder, syms: &RuntimeSyms, str_ptr: VReg) {
    let len = b.load(str_ptr, 0, MemWidth::U64);
    let buf = b.add_imm(str_ptr, 8);
    b.call_void(syms.os_write_stderr, vec![buf, len]);
}

fn build_rt_fail(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_fail, "__rt_fail", None);
    let msg = b.param(RegClass::Gpr);
    let line = b.param(RegClass::Gpr);

    let with_line = b.new_block();
    let emit_body = b.new_block();
    let zero = b.iconst(0);
    b.br_cmp(Cond::Gt, line, zero, with_line);
    b.jmp(emit_body);

    b.switch_to(with_line);
    let pfx = b.rodata_addr(pool.str_line_prefix);
    emit_write_str_stderr(&b, syms, pfx);
    let lstr = b.call_gpr(syms.rt_i64_to_str, vec![line]);
    emit_write_str_stderr(&b, syms, lstr);
    let col = b.rodata_addr(pool.str_colon_sp);
    emit_write_str_stderr(&b, syms, col);
    b.jmp(emit_body);

    b.switch_to(emit_body);
    emit_write_str_stderr(&b, syms, msg);
    let nl = b.rodata_addr(pool.str_newline);
    emit_write_str_stderr(&b, syms, nl);
    let code1 = b.iconst(1);
    b.call_void(syms.os_exit, vec![code1]);
    b.emit(LirInst::TrapUnreachable);
    b.finish()
}

fn build_rt_println(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_println, "__rt_println", Some(RegClass::Gpr));
    let s = b.param(RegClass::Gpr);
    let len = b.load(s, 0, MemWidth::U64);
    let buf = b.add_imm(s, 8);
    b.call_void(syms.os_write_stdout, vec![buf, len]);
    let nl = b.rodata_addr(pool.str_newline);
    let nl_buf = b.add_imm(nl, 8);
    let one = b.iconst(1);
    b.call_void(syms.os_write_stdout, vec![nl_buf, one]);
    let zero = b.iconst(0);
    b.ret(Some(zero));
    b.finish()
}

fn build_rt_alloc(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_alloc, "__rt_alloc", Some(RegClass::Gpr));
    let req = b.param(RegClass::Gpr);

    // bytes = max((req + 7) & !7, 8)
    let seven = b.iconst(7);
    let mask = b.iconst(!7i64);
    let tmp = b.add(req, seven);
    let aligned = b.alu(LirAluOp::BitAnd, tmp, mask);
    let bytes = b.gpr();
    b.mov(bytes, aligned);
    let non_zero_blk = b.new_block();
    let zero = b.iconst(0);
    b.br_cmp(Cond::Above, bytes, zero, non_zero_blk);
    let eight = b.iconst(8);
    b.mov(bytes, eight);
    b.jmp(non_zero_blk);

    b.switch_to(non_zero_blk);
    let cur = b.gload(GlobalSlot::HeapCur);
    let end = b.gload(GlobalSlot::HeapEnd);
    let grow_blk = b.new_block();
    let fast_blk = b.new_block();
    b.br_if(cur, false, grow_blk);
    let next_cur = b.add(cur, bytes);
    // オーバーフローまたは end 超過で grow_blk へ
    b.br_cmp(Cond::Below, next_cur, cur, grow_blk);
    b.br_cmp(Cond::Above, next_cur, end, grow_blk);
    b.jmp(fast_blk);

    b.switch_to(fast_blk);
    b.gstore(GlobalSlot::HeapCur, next_cur);
    b.ret(Some(cur));

    b.switch_to(grow_blk);
    // arena_size = max((bytes + 4095) & !4095, 4 * 1024 * 1024)
    let p_add = b.iconst(4095);
    let p_mask = b.iconst(!4095i64);
    let page_aligned = b.alu(LirAluOp::BitAnd, b.add(bytes, p_add), p_mask);
    let min_chunk = b.iconst(4 * 1024 * 1024);
    let arena_sz = b.gpr();
    b.mov(arena_sz, min_chunk);
    let chk_done = b.new_block();
    b.br_cmp(Cond::BelowEq, page_aligned, min_chunk, chk_done);
    b.mov(arena_sz, page_aligned);
    b.jmp(chk_done);

    b.switch_to(chk_done);
    let ptr = b.call_gpr(syms.os_alloc_arena, vec![arena_sz]);
    let oom_blk = b.new_block();
    let ok_blk = b.new_block();
    b.br_if(ptr, true, ok_blk);
    b.jmp(oom_blk);

    b.switch_to(oom_blk);
    let oom_msg = b.rodata_addr(pool.msg_oom);
    let zline = b.iconst(0);
    b.call_void(syms.rt_fail, vec![oom_msg, zline]);
    b.emit(LirInst::TrapUnreachable);

    b.switch_to(ok_blk);
    let new_cur = b.add(ptr, bytes);
    let new_end = b.add(ptr, arena_sz);
    b.gstore(GlobalSlot::HeapCur, new_cur);
    b.gstore(GlobalSlot::HeapEnd, new_end);
    b.ret(Some(ptr));
    b.finish()
}

fn build_rt_memcpy(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_memcpy, "__rt_memcpy", None);
    let dst = b.param(RegClass::Gpr);
    let src = b.param(RegClass::Gpr);
    let len = b.param(RegClass::Gpr);

    let i = b.iconst(0);
    let cond_blk = b.new_block();
    let body_blk = b.new_block();
    let done_blk = b.new_block();
    b.jmp(cond_blk);

    b.switch_to(cond_blk);
    b.br_cmp(Cond::Below, i, len, body_blk);
    b.jmp(done_blk);

    b.switch_to(body_blk);
    let sp = b.add(src, i);
    let dp = b.add(dst, i);
    let byte = b.load(sp, 0, MemWidth::U8);
    b.store(dp, 0, byte, MemWidth::U8);
    let next_i = b.add_imm(i, 1);
    b.mov(i, next_i);
    b.jmp(cond_blk);

    b.switch_to(done_blk);
    b.ret(None);
    b.finish()
}

fn build_rt_str_from_raw(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_str_from_raw,
        "__rt_str_from_raw",
        Some(RegClass::Gpr),
    );
    let raw_ptr = b.param(RegClass::Gpr);
    let len = b.param(RegClass::Gpr);

    let total = b.add_imm(len, 8);
    let out = b.call_gpr(syms.rt_alloc, vec![total]);
    b.store(out, 0, len, MemWidth::U64);
    let dst = b.add_imm(out, 8);
    b.call_void(syms.rt_memcpy, vec![dst, raw_ptr, len]);
    b.ret(Some(out));
    b.finish()
}

fn build_rt_str_eq(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_str_eq, "__rt_str_eq", Some(RegClass::Gpr));
    let a = b.param(RegClass::Gpr);
    let c = b.param(RegClass::Gpr);

    let same_blk = b.new_block();
    let check_len = b.new_block();
    b.br_cmp(Cond::Eq, a, c, same_blk);
    b.jmp(check_len);

    b.switch_to(same_blk);
    let one = b.iconst(1);
    b.ret(Some(one));

    b.switch_to(check_len);
    let la = b.load(a, 0, MemWidth::U64);
    let lc = b.load(c, 0, MemWidth::U64);
    let diff_blk = b.new_block();
    let loop_cond = b.new_block();
    let loop_body = b.new_block();
    b.br_cmp(Cond::Ne, la, lc, diff_blk);
    let i = b.iconst(0);
    b.jmp(loop_cond);

    b.switch_to(loop_cond);
    b.br_cmp(Cond::Below, i, la, loop_body);
    b.jmp(same_blk);

    b.switch_to(loop_body);
    let pa = b.add(a, i);
    let pc = b.add(c, i);
    let ba = b.load(pa, 8, MemWidth::U8);
    let bc = b.load(pc, 8, MemWidth::U8);
    b.br_cmp(Cond::Ne, ba, bc, diff_blk);
    let ni = b.add_imm(i, 1);
    b.mov(i, ni);
    b.jmp(loop_cond);

    b.switch_to(diff_blk);
    let zero = b.iconst(0);
    b.ret(Some(zero));
    b.finish()
}

fn build_rt_str_cmp(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_str_cmp, "__rt_str_cmp", Some(RegClass::Gpr));
    let a = b.param(RegClass::Gpr);
    let c = b.param(RegClass::Gpr);

    let la = b.load(a, 0, MemWidth::U64);
    let lc = b.load(c, 0, MemWidth::U64);
    let min_l = b.gpr();
    b.mov(min_l, la);
    let min_done = b.new_block();
    b.br_cmp(Cond::BelowEq, la, lc, min_done);
    b.mov(min_l, lc);
    b.jmp(min_done);

    b.switch_to(min_done);
    let i = b.iconst(0);
    let cond_blk = b.new_block();
    let body_blk = b.new_block();
    let after_blk = b.new_block();
    let lt_blk = b.new_block();
    let gt_blk = b.new_block();
    b.jmp(cond_blk);

    b.switch_to(cond_blk);
    b.br_cmp(Cond::Below, i, min_l, body_blk);
    b.jmp(after_blk);

    b.switch_to(body_blk);
    let ba = b.load(b.add(a, i), 8, MemWidth::U8);
    let bc = b.load(b.add(c, i), 8, MemWidth::U8);
    b.br_cmp(Cond::Below, ba, bc, lt_blk);
    b.br_cmp(Cond::Above, ba, bc, gt_blk);
    let ni = b.add_imm(i, 1);
    b.mov(i, ni);
    b.jmp(cond_blk);

    b.switch_to(after_blk);
    b.br_cmp(Cond::Below, la, lc, lt_blk);
    b.br_cmp(Cond::Above, la, lc, gt_blk);
    let zero = b.iconst(0);
    b.ret(Some(zero));

    b.switch_to(lt_blk);
    let neg1 = b.iconst(-1);
    b.ret(Some(neg1));

    b.switch_to(gt_blk);
    let pos1 = b.iconst(1);
    b.ret(Some(pos1));
    b.finish()
}

fn build_rt_str_concat(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_str_concat, "__rt_str_concat", Some(RegClass::Gpr));
    let a = b.param(RegClass::Gpr);
    let c = b.param(RegClass::Gpr);

    let la = b.load(a, 0, MemWidth::U64);
    let lc = b.load(c, 0, MemWidth::U64);
    let tot_len = b.add(la, lc);
    let alloc_sz = b.add_imm(tot_len, 8);
    let out = b.call_gpr(syms.rt_alloc, vec![alloc_sz]);
    b.store(out, 0, tot_len, MemWidth::U64);
    let dst1 = b.add_imm(out, 8);
    let src1 = b.add_imm(a, 8);
    b.call_void(syms.rt_memcpy, vec![dst1, src1, la]);
    let dst2 = b.add(dst1, la);
    let src2 = b.add_imm(c, 8);
    b.call_void(syms.rt_memcpy, vec![dst2, src2, lc]);
    b.ret(Some(out));
    b.finish()
}

fn build_rt_str_starts_with(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_str_starts_with,
        "__rt_str_starts_with",
        Some(RegClass::Gpr),
    );
    let s = b.param(RegClass::Gpr);
    let pfx = b.param(RegClass::Gpr);

    let ls = b.load(s, 0, MemWidth::U64);
    let lp = b.load(pfx, 0, MemWidth::U64);
    let no_blk = b.new_block();
    let cond_blk = b.new_block();
    let body_blk = b.new_block();
    let yes_blk = b.new_block();
    b.br_cmp(Cond::Below, ls, lp, no_blk);
    let i = b.iconst(0);
    b.jmp(cond_blk);

    b.switch_to(cond_blk);
    b.br_cmp(Cond::Below, i, lp, body_blk);
    b.jmp(yes_blk);

    b.switch_to(body_blk);
    let bs = b.load(b.add(s, i), 8, MemWidth::U8);
    let bp = b.load(b.add(pfx, i), 8, MemWidth::U8);
    b.br_cmp(Cond::Ne, bs, bp, no_blk);
    let ni = b.add_imm(i, 1);
    b.mov(i, ni);
    b.jmp(cond_blk);

    b.switch_to(yes_blk);
    let one = b.iconst(1);
    b.ret(Some(one));

    b.switch_to(no_blk);
    let zero = b.iconst(0);
    b.ret(Some(zero));
    b.finish()
}

fn build_rt_str_len(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_str_len, "__rt_str_len", Some(RegClass::Gpr));
    let s = b.param(RegClass::Gpr);
    let blen = b.load(s, 0, MemWidth::U64);
    let i = b.iconst(0);
    let count = b.iconst(0);
    let mask_c0 = b.iconst(0xC0);
    let cont_80 = b.iconst(0x80);

    let cond_blk = b.new_block();
    let body_blk = b.new_block();
    let step_blk = b.new_block();
    let done_blk = b.new_block();
    b.jmp(cond_blk);

    b.switch_to(cond_blk);
    b.br_cmp(Cond::Below, i, blen, body_blk);
    b.jmp(done_blk);

    b.switch_to(body_blk);
    let byte = b.load(b.add(s, i), 8, MemWidth::U8);
    let masked = b.alu(LirAluOp::BitAnd, byte, mask_c0);
    b.br_cmp(Cond::Eq, masked, cont_80, step_blk);
    let nc = b.add_imm(count, 1);
    b.mov(count, nc);
    b.jmp(step_blk);

    b.switch_to(step_blk);
    let ni = b.add_imm(i, 1);
    b.mov(i, ni);
    b.jmp(cond_blk);

    b.switch_to(done_blk);
    b.ret(Some(count));
    b.finish()
}

fn build_rt_str_code(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_str_code, "__rt_str_code", Some(RegClass::Gpr));
    let s = b.param(RegClass::Gpr);
    let blen = b.load(s, 0, MemWidth::U64);
    let empty_blk = b.new_block();
    let non_empty = b.new_block();
    b.br_if(blen, false, empty_blk);
    b.jmp(non_empty);

    b.switch_to(empty_blk);
    let neg1 = b.iconst(-1);
    b.ret(Some(neg1));

    b.switch_to(non_empty);
    let b0 = b.load(s, 8, MemWidth::U8);
    let c80 = b.iconst(0x80);
    let ce0 = b.iconst(0xE0);
    let cf0 = b.iconst(0xF0);
    let len1_blk = b.new_block();
    let chk2_blk = b.new_block();
    let len2_blk = b.new_block();
    let chk3_blk = b.new_block();
    let len3_blk = b.new_block();
    let len4_blk = b.new_block();

    b.br_cmp(Cond::Below, b0, c80, len1_blk);
    b.jmp(chk2_blk);

    b.switch_to(len1_blk);
    b.ret(Some(b0));

    b.switch_to(chk2_blk);
    b.br_cmp(Cond::Below, b0, ce0, len2_blk);
    b.jmp(chk3_blk);

    b.switch_to(len2_blk);
    let b1 = b.load(s, 9, MemWidth::U8);
    let m1f = b.iconst(0x1F);
    let m3f = b.iconst(0x3F);
    let s6 = b.iconst(6);
    let p0 = b.alu(LirAluOp::Shl, b.alu(LirAluOp::BitAnd, b0, m1f), s6);
    let p1 = b.alu(LirAluOp::BitAnd, b1, m3f);
    b.ret(Some(b.alu(LirAluOp::BitOr, p0, p1)));

    b.switch_to(chk3_blk);
    b.br_cmp(Cond::Below, b0, cf0, len3_blk);
    b.jmp(len4_blk);

    b.switch_to(len3_blk);
    let b1_3 = b.load(s, 9, MemWidth::U8);
    let b2_3 = b.load(s, 10, MemWidth::U8);
    let m0f = b.iconst(0x0F);
    let m3f_3 = b.iconst(0x3F);
    let s12 = b.iconst(12);
    let s6_3 = b.iconst(6);
    let r3_0 = b.alu(LirAluOp::Shl, b.alu(LirAluOp::BitAnd, b0, m0f), s12);
    let r3_1 = b.alu(LirAluOp::Shl, b.alu(LirAluOp::BitAnd, b1_3, m3f_3), s6_3);
    let r3_2 = b.alu(LirAluOp::BitAnd, b2_3, m3f_3);
    b.ret(Some(b.alu(
        LirAluOp::BitOr,
        b.alu(LirAluOp::BitOr, r3_0, r3_1),
        r3_2,
    )));

    b.switch_to(len4_blk);
    let b1_4 = b.load(s, 9, MemWidth::U8);
    let b2_4 = b.load(s, 10, MemWidth::U8);
    let b3_4 = b.load(s, 11, MemWidth::U8);
    let m07 = b.iconst(0x07);
    let m3f_4 = b.iconst(0x3F);
    let s18 = b.iconst(18);
    let s12_4 = b.iconst(12);
    let s6_4 = b.iconst(6);
    let r4_0 = b.alu(LirAluOp::Shl, b.alu(LirAluOp::BitAnd, b0, m07), s18);
    let r4_1 = b.alu(LirAluOp::Shl, b.alu(LirAluOp::BitAnd, b1_4, m3f_4), s12_4);
    let r4_2 = b.alu(LirAluOp::Shl, b.alu(LirAluOp::BitAnd, b2_4, m3f_4), s6_4);
    let r4_3 = b.alu(LirAluOp::BitAnd, b3_4, m3f_4);
    b.ret(Some(b.alu(
        LirAluOp::BitOr,
        b.alu(LirAluOp::BitOr, r4_0, r4_1),
        b.alu(LirAluOp::BitOr, r4_2, r4_3),
    )));
    b.finish()
}

/// UTF-8 先頭バイトから 1 文字のバイト幅 (`1..=4`) を計算するインライン補助。
fn utf8_char_width(b: &LirBuilder, b0: VReg) -> VReg {
    let w = b.iconst(1);
    let c80 = b.iconst(0x80);
    let ce0 = b.iconst(0xE0);
    let cf0 = b.iconst(0xF0);
    let done = b.new_block();
    let ge80 = b.new_block();
    let gee0 = b.new_block();
    let gef0 = b.new_block();

    b.br_cmp(Cond::Below, b0, c80, done);
    b.jmp(ge80);

    b.switch_to(ge80);
    let two = b.iconst(2);
    b.mov(w, two);
    b.br_cmp(Cond::Below, b0, ce0, done);
    b.jmp(gee0);

    b.switch_to(gee0);
    let three = b.iconst(3);
    b.mov(w, three);
    b.br_cmp(Cond::Below, b0, cf0, done);
    b.jmp(gef0);

    b.switch_to(gef0);
    let four = b.iconst(4);
    b.mov(w, four);
    b.jmp(done);

    b.switch_to(done);
    w
}

fn build_rt_str_slice(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_str_slice, "__rt_str_slice", Some(RegClass::Gpr));
    let s = b.param(RegClass::Gpr);
    let start_c = b.param(RegClass::Gpr);
    let end_c = b.param(RegClass::Gpr);
    let line = b.param(RegClass::Gpr);

    let oob_blk = b.new_block();
    let ok_range = b.new_block();
    let zero = b.iconst(0);
    b.br_cmp(Cond::Lt, start_c, zero, oob_blk);
    b.br_cmp(Cond::Lt, end_c, start_c, oob_blk);
    b.jmp(ok_range);

    b.switch_to(ok_range);
    let blen = b.load(s, 0, MemWidth::U64);
    let byte_idx = b.iconst(0);
    let char_idx = b.iconst(0);
    let start_b = b.iconst(-1);
    let end_b = b.iconst(-1);

    let loop_cond = b.new_block();
    let chk_end = b.new_block();
    let step_char = b.new_block();
    let after_loop = b.new_block();
    let finish_blk = b.new_block();
    b.jmp(loop_cond);

    b.switch_to(loop_cond);
    let not_start = b.new_block();
    b.br_cmp(Cond::Ne, char_idx, start_c, not_start);
    b.mov(start_b, byte_idx);
    b.jmp(not_start);

    b.switch_to(not_start);
    b.br_cmp(Cond::Ne, char_idx, end_c, chk_end);
    b.mov(end_b, byte_idx);
    b.jmp(finish_blk);

    b.switch_to(chk_end);
    b.br_cmp(Cond::Below, byte_idx, blen, step_char);
    b.jmp(after_loop);

    b.switch_to(step_char);
    let b0 = b.load(b.add(s, byte_idx), 8, MemWidth::U8);
    let cw = utf8_char_width(&b, b0);
    let nb = b.add(byte_idx, cw);
    let nc = b.add_imm(char_idx, 1);
    b.mov(byte_idx, nb);
    b.mov(char_idx, nc);
    b.jmp(loop_cond);

    b.switch_to(after_loop);
    let neg1 = b.iconst(-1);
    b.br_cmp(Cond::Eq, start_b, neg1, oob_blk);
    b.br_cmp(Cond::Eq, end_b, neg1, oob_blk);
    b.jmp(finish_blk);

    b.switch_to(finish_blk);
    let raw = b.add(b.add_imm(s, 8), start_b);
    let slen = b.sub(end_b, start_b);
    let res = b.call_gpr(syms.rt_str_from_raw, vec![raw, slen]);
    b.ret(Some(res));

    b.switch_to(oob_blk);
    let msg = b.rodata_addr(pool.msg_slice_oob);
    b.call_void(syms.rt_fail, vec![msg, line]);
    b.emit(LirInst::TrapUnreachable);
    b.finish()
}

fn build_rt_str_chars(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_str_chars, "__rt_str_chars", Some(RegClass::Gpr));
    let s = b.param(RegClass::Gpr);
    let n = b.call_gpr(syms.rt_str_len, vec![s]);
    let data_bytes = b.mul_imm(n, 8);
    let data_ptr = b.call_gpr(syms.rt_alloc, vec![data_bytes]);
    let hdr_sz = b.iconst(24);
    let vec_ptr = b.call_gpr(syms.rt_alloc, vec![hdr_sz]);
    b.store(vec_ptr, 0, n, MemWidth::U64);
    b.store(vec_ptr, 8, n, MemWidth::U64);
    b.store(vec_ptr, 16, data_ptr, MemWidth::U64);

    let blen = b.load(s, 0, MemWidth::U64);
    let bi = b.iconst(0);
    let ci = b.iconst(0);
    let cond_blk = b.new_block();
    let body_blk = b.new_block();
    let done_blk = b.new_block();
    b.jmp(cond_blk);

    b.switch_to(cond_blk);
    b.br_cmp(Cond::Below, bi, blen, body_blk);
    b.jmp(done_blk);

    b.switch_to(body_blk);
    let raw_p = b.add(b.add_imm(s, 8), bi);
    let b0 = b.load(raw_p, 0, MemWidth::U8);
    let cw = utf8_char_width(&b, b0);
    let ch_str = b.call_gpr(syms.rt_str_from_raw, vec![raw_p, cw]);
    let slot = b.add(data_ptr, b.mul_imm(ci, 8));
    b.store(slot, 0, ch_str, MemWidth::U64);
    let nbi = b.add(bi, cw);
    let nci = b.add_imm(ci, 1);
    b.mov(bi, nbi);
    b.mov(ci, nci);
    b.jmp(cond_blk);

    b.switch_to(done_blk);
    b.ret(Some(vec_ptr));
    b.finish()
}

fn build_rt_str_split(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_str_split, "__rt_str_split", Some(RegClass::Gpr));
    let s = b.param(RegClass::Gpr);
    let sep = b.param(RegClass::Gpr);

    let sep_len = b.load(sep, 0, MemWidth::U64);
    let empty_sep = b.new_block();
    let non_empty_sep = b.new_block();
    b.br_if(sep_len, false, empty_sep);
    b.jmp(non_empty_sep);

    b.switch_to(empty_sep);
    let chars_vec = b.call_gpr(syms.rt_str_chars, vec![s]);
    b.ret(Some(chars_vec));

    b.switch_to(non_empty_sep);
    // 空 Vec<String> を確保し、一致ごとに rt_vec_push(vec, stride=8, part) で追加
    let hdr_sz = b.iconst(24);
    let vec_ptr = b.call_gpr(syms.rt_alloc, vec![hdr_sz]);
    let zero = b.iconst(0);
    b.store(vec_ptr, 0, zero, MemWidth::U64);
    b.store(vec_ptr, 8, zero, MemWidth::U64);
    b.store(vec_ptr, 16, zero, MemWidth::U64);

    let s_len = b.load(s, 0, MemWidth::U64);
    let s_raw = b.add_imm(s, 8);
    let sep_raw = b.add_imm(sep, 8);
    let seg_start = b.iconst(0);
    let pos = b.iconst(0);

    let outer_cond = b.new_block();
    let cmp_init = b.new_block();
    let cmp_cond = b.new_block();
    let cmp_body = b.new_block();
    let matched_blk = b.new_block();
    let no_match_blk = b.new_block();
    let finish_blk = b.new_block();
    b.jmp(outer_cond);

    b.switch_to(outer_cond);
    let rem = b.sub(s_len, pos);
    // pos <= s_len && s_len - pos >= sep_len (符号付き比較で pos > s_len も自動排除)
    b.br_cmp(Cond::Lt, rem, sep_len, finish_blk);
    b.jmp(cmp_init);

    b.switch_to(cmp_init);
    let k = b.iconst(0);
    b.jmp(cmp_cond);

    b.switch_to(cmp_cond);
    b.br_cmp(Cond::Below, k, sep_len, cmp_body);
    b.jmp(matched_blk);

    b.switch_to(cmp_body);
    let sb = b.load(b.add(s_raw, b.add(pos, k)), 0, MemWidth::U8);
    let pb = b.load(b.add(sep_raw, k), 0, MemWidth::U8);
    b.br_cmp(Cond::Ne, sb, pb, no_match_blk);
    let nk = b.add_imm(k, 1);
    b.mov(k, nk);
    b.jmp(cmp_cond);

    b.switch_to(matched_blk);
    let part_ptr = b.add(s_raw, seg_start);
    let part_len = b.sub(pos, seg_start);
    let part_s = b.call_gpr(syms.rt_str_from_raw, vec![part_ptr, part_len]);
    let stride8 = b.iconst(8);
    let nv1 = b.call_gpr(syms.rt_vec_push, vec![vec_ptr, stride8, part_s]);
    b.mov(vec_ptr, nv1);
    let npos = b.add(pos, sep_len);
    b.mov(pos, npos);
    b.mov(seg_start, npos);
    b.jmp(outer_cond);

    b.switch_to(no_match_blk);
    let npos1 = b.add_imm(pos, 1);
    b.mov(pos, npos1);
    b.jmp(outer_cond);

    b.switch_to(finish_blk);
    let tail_ptr = b.add(s_raw, seg_start);
    let tail_len = b.sub(s_len, seg_start);
    let tail_s = b.call_gpr(syms.rt_str_from_raw, vec![tail_ptr, tail_len]);
    let stride8_f = b.iconst(8);
    let nv2 = b.call_gpr(syms.rt_vec_push, vec![vec_ptr, stride8_f, tail_s]);
    b.mov(vec_ptr, nv2);
    b.ret(Some(vec_ptr));
    b.finish()
}

fn build_rt_vec_push(syms: &RuntimeSyms) -> LirFunc {
    // v0.2 Hibana の VecPush (`push(v, elem)`) は元の配列を変更せず新しい Vec を返す値意味論？
    // 待て: Eval の VecPush が in-place か copy-on-push か必ず一致させる!
    // (下のコメント参照: Eval は Rc<[Value]> を複製して新しい Vec を返す! in-place ではなく copy-on-push!)
    let b = LirBuilder::new(syms.rt_vec_push, "__rt_vec_push", Some(RegClass::Gpr));
    let v = b.param(RegClass::Gpr);
    let stride = b.param(RegClass::Gpr);
    let elem_bits = b.param(RegClass::Gpr);

    let old_len = b.load(v, 0, MemWidth::U64);
    let old_data = b.load(v, 16, MemWidth::U64);
    let new_len = b.add_imm(old_len, 1);
    let old_bytes = b.mul(old_len, stride);
    let new_bytes = b.mul(new_len, stride);
    let new_data = b.call_gpr(syms.rt_alloc, vec![new_bytes]);
    b.call_void(syms.rt_memcpy, vec![new_data, old_data, old_bytes]);

    let dst_slot = b.add(new_data, old_bytes);
    let one = b.iconst(1);
    let store1_blk = b.new_block();
    let store8_blk = b.new_block();
    let finish_blk = b.new_block();
    b.br_cmp(Cond::Eq, stride, one, store1_blk);
    b.jmp(store8_blk);

    b.switch_to(store1_blk);
    b.store(dst_slot, 0, elem_bits, MemWidth::U8);
    b.jmp(finish_blk);

    b.switch_to(store8_blk);
    b.store(dst_slot, 0, elem_bits, MemWidth::U64);
    b.jmp(finish_blk);

    b.switch_to(finish_blk);
    // 内部ビルダー（rt_str_split）でも新しいヘッダを返すだけでなく、ここでは新 Vec ヘッダを返し、
    // rt_str_split 側は戻り値を受け取るかヘッダを更新する! -> 新 Vec ヘッダを確保して返すのが最も安全!
    let hdr24 = b.iconst(24);
    let out_v = b.call_gpr(syms.rt_alloc, vec![hdr24]);
    b.store(out_v, 0, new_len, MemWidth::U64);
    b.store(out_v, 8, new_len, MemWidth::U64);
    b.store(out_v, 16, new_data, MemWidth::U64);
    // rt_str_split でもそのまま使えるよう、in-place ではなく戻り値を使う形に統一!
    // (rt_str_split の vec_ptr も out_v で上書きすれば両方 100% 整合する)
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
    let one = b.iconst(1);
    let s1 = b.new_block();
    let s8 = b.new_block();
    let fin = b.new_block();
    b.br_cmp(Cond::Eq, stride, one, s1);
    b.jmp(s8);

    b.switch_to(s1);
    b.store(dst_slot, 0, elem_bits, MemWidth::U8);
    b.jmp(fin);

    b.switch_to(s8);
    b.store(dst_slot, 0, elem_bits, MemWidth::U64);
    b.jmp(fin);

    b.switch_to(fin);
    let hdr24 = b.iconst(24);
    let out_v = b.call_gpr(syms.rt_alloc, vec![hdr24]);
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
    let z = b.iconst(0);
    b.ret(Some(z));
    b.finish()
}
