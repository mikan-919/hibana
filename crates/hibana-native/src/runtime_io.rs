//! 純 Rust LIR で構築される ABI 非依存のホスト CLI / ファイル I/O ランタイム（`Env::args` / `Fs::*`）。

use crate::layout::RodataPool;
use crate::lir::{Cond, GlobalSlot, LirFunc, MemWidth, RegClass, VReg};
use crate::lir_build::LirBuilder;
use crate::os_entry::RuntimeSyms;

/// CLI 引数・テキスト／バイナリファイル I/O ランタイム `LirFunc` 群を生成して `out` に追記する。
pub fn build_io_runtime_funcs(syms: &RuntimeSyms, pool: &RodataPool, out: &mut Vec<LirFunc>) {
    out.push(build_rt_env_args(syms));
    out.push(build_rt_env_var(syms));
    out.push(build_rt_fs_read_text(syms, pool));
    out.push(build_rt_fs_read_bytes(syms, pool));
    out.push(build_rt_fs_write_text(syms, pool));
    out.push(build_rt_fs_write_bytes(syms, pool));
    out.push(build_rt_fs_exists(syms));
}

fn alloc_empty_vec(b: &LirBuilder, syms: &RuntimeSyms) -> VReg {
    let hdr = b.call_gpr(syms.rt_alloc, vec![b.iconst(24)]);
    let zero = b.iconst(0);
    b.store(hdr, 0, zero, MemWidth::U64);
    b.store(hdr, 8, zero, MemWidth::U64);
    b.store(hdr, 16, zero, MemWidth::U64);
    hdr
}

/// 16 バイトの `Result<T, E>` enum 値 `[tag: u64 @ +0][payload: u64 @ +8]` を割り当てて返す。
fn alloc_result_enum(b: &LirBuilder, syms: &RuntimeSyms, tag: i64, payload: VReg) -> VReg {
    let ptr = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(ptr, 0, b.iconst(tag), MemWidth::U64);
    b.store(ptr, 8, payload, MemWidth::U64);
    ptr
}

/// Hibana 文字列 `[len: u64][bytes...]` から NUL 終端 C 文字列バッファを確保して返す。
fn alloc_cstr_from_str(b: &LirBuilder, syms: &RuntimeSyms, s: VReg) -> VReg {
    let slen = b.load(s, 0, MemWidth::U64);
    let cbuf = b.call_gpr(syms.rt_alloc, vec![b.add_imm(slen, 1)]);
    b.call_void(syms.rt_memcpy, vec![cbuf, b.add_imm(s, 8), slen]);
    b.store(b.add(cbuf, slen), 0, b.iconst(0), MemWidth::U8);
    cbuf
}

fn build_rt_env_args(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_env_args, "__rt_env_args", Some(RegClass::Gpr));
    let out_vec = alloc_empty_vec(&b, syms);
    let stride8 = b.iconst(8);

    let cmdline = b.call_gpr(syms.os_get_cmdline, vec![]);
    let win_blk = b.new_block();
    let linux_blk = b.new_block();
    b.br_if(cmdline, true, win_blk);
    b.jmp(linux_blk);

    // ---- Linux: GlobalSlot::LinuxArgc / LinuxArgv の argv[1..argc] を UTF-8 String 配列化 ----
    b.switch_to(linux_blk);
    let argc = b.gload(GlobalSlot::LinuxArgc);
    let argv = b.gload(GlobalSlot::LinuxArgv);
    let idx = b.iconst(1);
    let l_cond = b.new_block();
    let l_body = b.new_block();
    let l_slen_cond = b.new_block();
    let l_slen_step = b.new_block();
    let l_push = b.new_block();
    let done_blk = b.new_block();
    b.jmp(l_cond);

    b.switch_to(l_cond);
    b.br_cmp(Cond::Lt, idx, argc, l_body);
    b.jmp(done_blk);

    b.switch_to(l_body);
    let cptr = b.load(b.add(argv, b.mul_imm(idx, 8)), 0, MemWidth::U64);
    let clen = b.iconst(0);
    b.jmp(l_slen_cond);

    b.switch_to(l_slen_cond);
    let ch = b.load(b.add(cptr, clen), 0, MemWidth::U8);
    b.br_if(ch, true, l_slen_step);
    b.jmp(l_push);

    b.switch_to(l_slen_step);
    b.mov(clen, b.add_imm(clen, 1));
    b.jmp(l_slen_cond);

    b.switch_to(l_push);
    let arg_s = b.call_gpr(syms.rt_str_from_raw, vec![cptr, clen]);
    let nv = b.call_gpr(syms.rt_vec_push, vec![out_vec, stride8, arg_s]);
    b.mov(out_vec, nv);
    b.mov(idx, b.add_imm(idx, 1));
    b.jmp(l_cond);

    // ---- Windows: GetCommandLineA() のトークン分割（先頭プログラム名 argv[0] をスキップ） ----
    b.switch_to(win_blk);
    let p = b.gpr();
    b.mov(p, cmdline);
    let tok_idx = b.iconst(0);
    let sp32 = b.iconst(32);
    let dq34 = b.iconst(34);

    // CommandLine の長さを上限とする作業バッファを 1 本確保
    let tot_cap = b.iconst(0);
    let w_len_c = b.new_block();
    let w_len_s = b.new_block();
    let w_alloc = b.new_block();
    b.jmp(w_len_c);

    b.switch_to(w_len_c);
    let lb = b.load(b.add(p, tot_cap), 0, MemWidth::U8);
    b.br_if(lb, true, w_len_s);
    b.jmp(w_alloc);

    b.switch_to(w_len_s);
    b.mov(tot_cap, b.add_imm(tot_cap, 1));
    b.jmp(w_len_c);

    b.switch_to(w_alloc);
    let scratch = b.call_gpr(syms.rt_alloc, vec![b.add_imm(tot_cap, 1)]);
    let w_skip_ws = b.new_block();
    let w_chk_ws = b.new_block();
    let w_step_ws = b.new_block();
    let w_start_tok = b.new_block();
    let w_tok_loop = b.new_block();
    let w_chk_dq = b.new_block();
    let w_toggle_dq = b.new_block();
    let w_chk_end_sp = b.new_block();
    let w_append_ch = b.new_block();
    let w_emit_tok = b.new_block();
    let w_push_tok = b.new_block();
    let w_after_tok = b.new_block();
    b.jmp(w_skip_ws);

    b.switch_to(w_skip_ws);
    let c0 = b.load(p, 0, MemWidth::U8);
    b.br_if(c0, false, done_blk);
    b.jmp(w_chk_ws);

    b.switch_to(w_chk_ws);
    b.br_cmp(Cond::BelowEq, c0, sp32, w_step_ws);
    b.jmp(w_start_tok);

    b.switch_to(w_step_ws);
    b.mov(p, b.add_imm(p, 1));
    b.jmp(w_skip_ws);

    b.switch_to(w_start_tok);
    let in_q = b.iconst(0);
    let tlen = b.iconst(0);
    b.jmp(w_tok_loop);

    b.switch_to(w_tok_loop);
    let tc = b.load(p, 0, MemWidth::U8);
    b.br_if(tc, false, w_emit_tok);
    b.jmp(w_chk_dq);

    b.switch_to(w_chk_dq);
    b.br_cmp(Cond::Eq, tc, dq34, w_toggle_dq);
    b.jmp(w_chk_end_sp);

    b.switch_to(w_toggle_dq);
    b.mov(in_q, b.sub(b.iconst(1), in_q));
    b.mov(p, b.add_imm(p, 1));
    b.jmp(w_tok_loop);

    b.switch_to(w_chk_end_sp);
    b.br_if(in_q, true, w_append_ch);
    b.br_cmp(Cond::BelowEq, tc, sp32, w_emit_tok);
    b.jmp(w_append_ch);

    b.switch_to(w_append_ch);
    b.store(b.add(scratch, tlen), 0, tc, MemWidth::U8);
    b.mov(tlen, b.add_imm(tlen, 1));
    b.mov(p, b.add_imm(p, 1));
    b.jmp(w_tok_loop);

    b.switch_to(w_emit_tok);
    b.br_if(tok_idx, true, w_push_tok);
    b.jmp(w_after_tok);

    b.switch_to(w_push_tok);
    let ws_str = b.call_gpr(syms.rt_str_from_raw, vec![scratch, tlen]);
    let wnv = b.call_gpr(syms.rt_vec_push, vec![out_vec, stride8, ws_str]);
    b.mov(out_vec, wnv);
    b.jmp(w_after_tok);

    b.switch_to(w_after_tok);
    b.mov(tok_idx, b.add_imm(tok_idx, 1));
    b.jmp(w_skip_ws);

    b.switch_to(done_blk);
    b.ret(Some(out_vec));
    b.finish()
}

fn build_rt_fs_read_text(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_fs_read_text,
        "__rt_fs_read_text",
        Some(RegClass::Gpr),
    );
    let path_s = b.param(RegClass::Gpr);
    let _line = b.param(RegClass::Gpr);

    // path == "-" なら stdin (fd/handle = 0, need_close = 0)
    let dash_s = b.rodata_addr(pool.str_minus);
    let is_dash = b.call_gpr(syms.rt_str_eq, vec![path_s, dash_s]);
    let fd = b.iconst(0);
    let need_close = b.iconst(0);

    let open_blk = b.new_block();
    let check_open = b.new_block();
    let fail_blk = b.new_block();
    let init_buf_blk = b.new_block();
    b.br_if(is_dash, true, init_buf_blk);
    b.jmp(open_blk);

    b.switch_to(open_blk);
    let cstr = alloc_cstr_from_str(&b, syms, path_s);
    let opened = b.call_gpr(syms.os_open_read, vec![cstr]);
    b.mov(fd, opened);
    b.mov(need_close, b.iconst(1));
    b.jmp(check_open);

    b.switch_to(check_open);
    b.br_cmp(Cond::Eq, fd, b.iconst(-1), fail_blk);
    b.jmp(init_buf_blk);

    b.switch_to(init_buf_blk);
    let cap = b.iconst(4096);
    let len = b.iconst(0);
    let buf = b.call_gpr(syms.rt_alloc, vec![cap]);

    let read_loop = b.new_block();
    let grow_chk = b.new_block();
    let do_read = b.new_block();
    let after_read = b.new_block();
    let close_chk = b.new_block();
    let do_close = b.new_block();
    let ret_blk = b.new_block();
    b.jmp(read_loop);

    b.switch_to(read_loop);
    let rem = b.sub(cap, len);
    b.br_cmp(Cond::Above, rem, b.iconst(0), do_read);
    b.jmp(grow_chk);

    b.switch_to(grow_chk);
    let new_cap = b.mul_imm(cap, 2);
    let new_buf = b.call_gpr(syms.rt_alloc, vec![new_cap]);
    b.call_void(syms.rt_memcpy, vec![new_buf, buf, len]);
    b.mov(buf, new_buf);
    b.mov(cap, new_cap);
    b.jmp(do_read);

    b.switch_to(do_read);
    let dst_p = b.add(buf, len);
    let avail = b.sub(cap, len);
    let n = b.call_gpr(syms.os_read_fd, vec![fd, dst_p, avail]);
    b.br_cmp(Cond::Lt, n, b.iconst(0), fail_blk);
    b.br_if(n, false, close_chk);
    b.jmp(after_read);

    b.switch_to(after_read);
    b.mov(len, b.add(len, n));
    b.jmp(read_loop);

    b.switch_to(close_chk);
    b.br_if(need_close, true, do_close);
    b.jmp(ret_blk);

    b.switch_to(do_close);
    let _ = b.call_gpr(syms.os_close_fd, vec![fd]);
    b.jmp(ret_blk);

    b.switch_to(ret_blk);
    let out_s = b.call_gpr(syms.rt_str_from_raw, vec![buf, len]);
    let ok_res = alloc_result_enum(&b, syms, 0, out_s);
    b.ret(Some(ok_res));

    b.switch_to(fail_blk);
    let msg = b.rodata_addr(pool.msg_io_read);
    let err_res = alloc_result_enum(&b, syms, 1, msg);
    b.ret(Some(err_res));
    b.finish()
}

fn build_rt_fs_write_text(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_fs_write_text,
        "__rt_fs_write_text",
        Some(RegClass::Gpr),
    );
    let path_s = b.param(RegClass::Gpr);
    let text_s = b.param(RegClass::Gpr);
    let _line = b.param(RegClass::Gpr);

    let cstr = alloc_cstr_from_str(&b, syms, path_s);
    let fd = b.call_gpr(syms.os_open_write_trunc, vec![cstr]);
    let fail_blk = b.new_block();
    let write_blk = b.new_block();
    let ok_blk = b.new_block();
    b.br_cmp(Cond::Eq, fd, b.iconst(-1), fail_blk);
    b.jmp(write_blk);

    b.switch_to(write_blk);
    let tlen = b.load(text_s, 0, MemWidth::U64);
    let tbuf = b.add_imm(text_s, 8);
    let st = b.call_gpr(syms.os_write_fd, vec![fd, tbuf, tlen]);
    let _ = b.call_gpr(syms.os_close_fd, vec![fd]);
    b.br_cmp(Cond::Lt, st, b.iconst(0), fail_blk);
    b.jmp(ok_blk);

    b.switch_to(ok_blk);
    let ok_res = alloc_result_enum(&b, syms, 0, b.iconst(0));
    b.ret(Some(ok_res));

    b.switch_to(fail_blk);
    let msg = b.rodata_addr(pool.msg_io_write);
    let err_res = alloc_result_enum(&b, syms, 1, msg);
    b.ret(Some(err_res));
    b.finish()
}

fn build_rt_fs_write_bytes(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_fs_write_bytes,
        "__rt_fs_write_bytes",
        Some(RegClass::Gpr),
    );
    let path_s = b.param(RegClass::Gpr);
    let vec_p = b.param(RegClass::Gpr);
    let stride = b.param(RegClass::Gpr);
    let _line = b.param(RegClass::Gpr);

    let blen = b.load(vec_p, 0, MemWidth::U64);
    let vdata = b.load(vec_p, 16, MemWidth::U64);
    let raw_buf = b.gpr();
    b.mov(raw_buf, vdata);

    let pack_blk = b.new_block();
    let p_cond = b.new_block();
    let p_body = b.new_block();
    let p_store = b.new_block();
    let bad_byte_blk = b.new_block();
    let open_blk = b.new_block();
    let write_blk = b.new_block();
    let fail_blk = b.new_block();
    let ok_blk = b.new_block();

    // stride == 1 (Vec<Byte>) はそのまま書き込み、stride == 8 (Vec<int>) は 0..=255 検査付きで 1B 配列へパック
    b.br_cmp(Cond::Eq, stride, b.iconst(1), open_blk);
    b.jmp(pack_blk);

    b.switch_to(pack_blk);
    let packed = b.call_gpr(syms.rt_alloc, vec![b.add_imm(blen, 1)]);
    b.mov(raw_buf, packed);
    let i = b.iconst(0);
    b.jmp(p_cond);

    b.switch_to(p_cond);
    b.br_cmp(Cond::Below, i, blen, p_body);
    b.jmp(open_blk);

    b.switch_to(p_body);
    let elem = b.load(b.add(vdata, b.mul_imm(i, 8)), 0, MemWidth::U64);
    b.br_cmp(Cond::Lt, elem, b.iconst(0), bad_byte_blk);
    b.br_cmp(Cond::Gt, elem, b.iconst(255), bad_byte_blk);
    b.jmp(p_store);

    b.switch_to(p_store);
    b.store(b.add(packed, i), 0, elem, MemWidth::U8);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(p_cond);

    b.switch_to(bad_byte_blk);
    let bmsg = b.rodata_addr(pool.msg_bad_byte);
    let berr_res = alloc_result_enum(&b, syms, 1, bmsg);
    b.ret(Some(berr_res));

    b.switch_to(open_blk);
    let cstr = alloc_cstr_from_str(&b, syms, path_s);
    let fd = b.call_gpr(syms.os_open_write_trunc, vec![cstr]);
    b.br_cmp(Cond::Eq, fd, b.iconst(-1), fail_blk);
    b.jmp(write_blk);

    b.switch_to(write_blk);
    let st = b.call_gpr(syms.os_write_fd, vec![fd, raw_buf, blen]);
    let _ = b.call_gpr(syms.os_close_fd, vec![fd]);
    b.br_cmp(Cond::Lt, st, b.iconst(0), fail_blk);
    b.jmp(ok_blk);

    b.switch_to(ok_blk);
    let ok_res = alloc_result_enum(&b, syms, 0, b.iconst(0));
    b.ret(Some(ok_res));

    b.switch_to(fail_blk);
    let msg = b.rodata_addr(pool.msg_io_write);
    let err_res = alloc_result_enum(&b, syms, 1, msg);
    b.ret(Some(err_res));
    b.finish()
}

fn build_rt_fs_exists(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_fs_exists, "__rt_fs_exists", Some(RegClass::Gpr));
    let path_s = b.param(RegClass::Gpr);
    let cstr = alloc_cstr_from_str(&b, syms, path_s);
    let ok = b.call_gpr(syms.os_file_exists, vec![cstr]);
    b.ret(Some(ok));
    b.finish()
}

fn build_rt_fs_read_bytes(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_fs_read_bytes,
        "__rt_fs_read_bytes",
        Some(RegClass::Gpr),
    );
    let path_s = b.param(RegClass::Gpr);
    let _line = b.param(RegClass::Gpr);

    let dash_s = b.rodata_addr(pool.str_minus);
    let is_dash = b.call_gpr(syms.rt_str_eq, vec![path_s, dash_s]);
    let fd = b.iconst(0);
    let need_close = b.iconst(0);

    let open_blk = b.new_block();
    let check_open = b.new_block();
    let fail_blk = b.new_block();
    let init_buf_blk = b.new_block();
    b.br_if(is_dash, true, init_buf_blk);
    b.jmp(open_blk);

    b.switch_to(open_blk);
    let cstr = alloc_cstr_from_str(&b, syms, path_s);
    let opened = b.call_gpr(syms.os_open_read, vec![cstr]);
    b.mov(fd, opened);
    b.mov(need_close, b.iconst(1));
    b.jmp(check_open);

    b.switch_to(check_open);
    b.br_cmp(Cond::Eq, fd, b.iconst(-1), fail_blk);
    b.jmp(init_buf_blk);

    b.switch_to(init_buf_blk);
    let cap = b.iconst(4096);
    let len = b.iconst(0);
    let buf = b.call_gpr(syms.rt_alloc, vec![cap]);

    let read_loop = b.new_block();
    let grow_chk = b.new_block();
    let do_read = b.new_block();
    let after_read = b.new_block();
    let close_chk = b.new_block();
    let do_close = b.new_block();
    let ret_blk = b.new_block();
    b.jmp(read_loop);

    b.switch_to(read_loop);
    let rem = b.sub(cap, len);
    b.br_cmp(Cond::Above, rem, b.iconst(0), do_read);
    b.jmp(grow_chk);

    b.switch_to(grow_chk);
    let new_cap = b.mul_imm(cap, 2);
    let new_buf = b.call_gpr(syms.rt_alloc, vec![new_cap]);
    b.call_void(syms.rt_memcpy, vec![new_buf, buf, len]);
    b.mov(buf, new_buf);
    b.mov(cap, new_cap);
    b.jmp(do_read);

    b.switch_to(do_read);
    let dst_p = b.add(buf, len);
    let avail = b.sub(cap, len);
    let n = b.call_gpr(syms.os_read_fd, vec![fd, dst_p, avail]);
    b.br_cmp(Cond::Lt, n, b.iconst(0), fail_blk);
    b.br_if(n, false, close_chk);
    b.jmp(after_read);

    b.switch_to(after_read);
    b.mov(len, b.add(len, n));
    b.jmp(read_loop);

    b.switch_to(close_chk);
    b.br_if(need_close, true, do_close);
    b.jmp(ret_blk);

    b.switch_to(do_close);
    let _ = b.call_gpr(syms.os_close_fd, vec![fd]);
    b.jmp(ret_blk);

    b.switch_to(ret_blk);
    let hdr = b.call_gpr(syms.rt_alloc, vec![b.iconst(24)]);
    b.store(hdr, 0, len, MemWidth::U64);
    b.store(hdr, 8, len, MemWidth::U64);
    b.store(hdr, 16, buf, MemWidth::U64);
    let ok_res = alloc_result_enum(&b, syms, 0, hdr);
    b.ret(Some(ok_res));

    b.switch_to(fail_blk);
    let msg = b.rodata_addr(pool.msg_io_read);
    let err_res = alloc_result_enum(&b, syms, 1, msg);
    b.ret(Some(err_res));
    b.finish()
}

fn build_rt_env_var(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_env_var, "__rt_env_var", Some(RegClass::Gpr));
    let key_s = b.param(RegClass::Gpr);

    let klen = b.load(key_s, 0, MemWidth::U64);
    let kraw = b.add_imm(key_s, 8);

    let ret_none = b.new_block();
    let validate_key_init = b.new_block();
    let validate_key_cond = b.new_block();
    let validate_key_body = b.new_block();
    let validate_key_step = b.new_block();
    let dispatch_os = b.new_block();
    let linux_blk = b.new_block();
    let l_outer = b.new_block();
    let l_cmp_cond = b.new_block();
    let l_cmp_body = b.new_block();
    let l_cmp_step = b.new_block();
    let l_chk_eq = b.new_block();
    let l_next_entry = b.new_block();
    let l_found_init = b.new_block();
    let l_vlen_cond = b.new_block();
    let l_vlen_step = b.new_block();
    let l_ret_some = b.new_block();
    let win_blk = b.new_block();
    let w_outer = b.new_block();
    let w_cmp_init = b.new_block();
    let w_cmp_cond = b.new_block();
    let w_cmp_body = b.new_block();
    let w_cmp_step = b.new_block();
    let w_chk_eq = b.new_block();
    let w_skip_cond = b.new_block();
    let w_skip_step = b.new_block();
    let w_next_entry = b.new_block();
    let w_found_init = b.new_block();
    let w_vlen_cond = b.new_block();
    let w_vlen_step = b.new_block();
    let w_ret_some = b.new_block();
    let w_ret_none = b.new_block();

    b.br_if(klen, false, ret_none);
    b.jmp(validate_key_init);

    b.switch_to(validate_key_init);
    let ki = b.iconst(0);
    b.jmp(validate_key_cond);

    b.switch_to(validate_key_cond);
    b.br_cmp(Cond::Below, ki, klen, validate_key_body);
    b.jmp(dispatch_os);

    b.switch_to(validate_key_body);
    let kb = b.load(b.add(kraw, ki), 0, MemWidth::U8);
    b.br_if(kb, false, ret_none);
    b.br_cmp(Cond::Eq, kb, b.iconst(i64::from(b'=')), ret_none);
    b.jmp(validate_key_step);

    b.switch_to(validate_key_step);
    b.mov(ki, b.add_imm(ki, 1));
    b.jmp(validate_key_cond);

    b.switch_to(dispatch_os);
    let env_blk = b.call_gpr(syms.os_get_env_block, vec![]);
    b.br_if(env_blk, true, win_blk);
    b.jmp(linux_blk);

    // ---- Linux: GlobalSlot::LinuxEnvp の NULL 終端 char** 走査 ----
    b.switch_to(linux_blk);
    let envp = b.gload(GlobalSlot::LinuxEnvp);
    b.br_if(envp, false, ret_none);
    let idx = b.iconst(0);
    let entry = b.iconst(0);
    let j = b.iconst(0);
    let vptr = b.iconst(0);
    let vlen = b.iconst(0);
    b.jmp(l_outer);

    b.switch_to(l_outer);
    b.mov(
        entry,
        b.load(b.add(envp, b.mul_imm(idx, 8)), 0, MemWidth::U64),
    );
    b.br_if(entry, false, ret_none);
    b.mov(j, b.iconst(0));
    b.jmp(l_cmp_cond);

    b.switch_to(l_cmp_cond);
    b.br_cmp(Cond::Below, j, klen, l_cmp_body);
    b.jmp(l_chk_eq);

    b.switch_to(l_cmp_body);
    let eb = b.load(b.add(entry, j), 0, MemWidth::U8);
    let rk = b.load(b.add(kraw, j), 0, MemWidth::U8);
    b.br_cmp(Cond::Ne, eb, rk, l_next_entry);
    b.jmp(l_cmp_step);

    b.switch_to(l_cmp_step);
    b.mov(j, b.add_imm(j, 1));
    b.jmp(l_cmp_cond);

    b.switch_to(l_chk_eq);
    let eqb = b.load(b.add(entry, klen), 0, MemWidth::U8);
    b.br_cmp(Cond::Eq, eqb, b.iconst(i64::from(b'=')), l_found_init);
    b.jmp(l_next_entry);

    b.switch_to(l_next_entry);
    b.mov(idx, b.add_imm(idx, 1));
    b.jmp(l_outer);

    b.switch_to(l_found_init);
    b.mov(vptr, b.add_imm(b.add(entry, klen), 1));
    b.mov(vlen, b.iconst(0));
    b.jmp(l_vlen_cond);

    b.switch_to(l_vlen_cond);
    let vb = b.load(b.add(vptr, vlen), 0, MemWidth::U8);
    b.br_if(vb, true, l_vlen_step);
    b.jmp(l_ret_some);

    b.switch_to(l_vlen_step);
    b.mov(vlen, b.add_imm(vlen, 1));
    b.jmp(l_vlen_cond);

    b.switch_to(l_ret_some);
    let val_s = b.call_gpr(syms.rt_str_from_raw, vec![vptr, vlen]);
    let some_res = alloc_result_enum(&b, syms, 1, val_s);
    b.ret(Some(some_res));

    // ---- Windows: GetEnvironmentStringsA 二重 NUL 終端ブロック走査 ----
    b.switch_to(win_blk);
    let wp = b.gpr();
    b.mov(wp, env_blk);
    let wj = b.iconst(0);
    let wvptr = b.iconst(0);
    let wvlen = b.iconst(0);
    b.jmp(w_outer);

    b.switch_to(w_outer);
    let wf = b.load(wp, 0, MemWidth::U8);
    b.br_if(wf, false, w_ret_none);
    b.jmp(w_cmp_init);

    b.switch_to(w_cmp_init);
    b.mov(wj, b.iconst(0));
    b.jmp(w_cmp_cond);

    b.switch_to(w_cmp_cond);
    b.br_cmp(Cond::Below, wj, klen, w_cmp_body);
    b.jmp(w_chk_eq);

    b.switch_to(w_cmp_body);
    let web = b.load(b.add(wp, wj), 0, MemWidth::U8);
    let wrk = b.load(b.add(kraw, wj), 0, MemWidth::U8);
    b.br_cmp(Cond::Ne, web, wrk, w_skip_cond);
    b.jmp(w_cmp_step);

    b.switch_to(w_cmp_step);
    b.mov(wj, b.add_imm(wj, 1));
    b.jmp(w_cmp_cond);

    b.switch_to(w_chk_eq);
    let weqb = b.load(b.add(wp, klen), 0, MemWidth::U8);
    b.br_cmp(Cond::Eq, weqb, b.iconst(i64::from(b'=')), w_found_init);
    b.jmp(w_skip_cond);

    b.switch_to(w_skip_cond);
    let wsb = b.load(wp, 0, MemWidth::U8);
    b.br_if(wsb, true, w_skip_step);
    b.jmp(w_next_entry);

    b.switch_to(w_skip_step);
    b.mov(wp, b.add_imm(wp, 1));
    b.jmp(w_skip_cond);

    b.switch_to(w_next_entry);
    b.mov(wp, b.add_imm(wp, 1));
    b.jmp(w_outer);

    b.switch_to(w_found_init);
    b.mov(wvptr, b.add_imm(b.add(wp, klen), 1));
    b.mov(wvlen, b.iconst(0));
    b.jmp(w_vlen_cond);

    b.switch_to(w_vlen_cond);
    let wvb = b.load(b.add(wvptr, wvlen), 0, MemWidth::U8);
    b.br_if(wvb, true, w_vlen_step);
    b.jmp(w_ret_some);

    b.switch_to(w_vlen_step);
    b.mov(wvlen, b.add_imm(wvlen, 1));
    b.jmp(w_vlen_cond);

    b.switch_to(w_ret_some);
    let wval_s = b.call_gpr(syms.rt_str_from_raw, vec![wvptr, wvlen]);
    let _ = b.call_gpr(syms.os_free_env_block, vec![env_blk]);
    let wsome_res = alloc_result_enum(&b, syms, 1, wval_s);
    b.ret(Some(wsome_res));

    b.switch_to(w_ret_none);
    let _ = b.call_gpr(syms.os_free_env_block, vec![env_blk]);
    b.jmp(ret_none);

    b.switch_to(ret_none);
    let none_p = b.call_gpr(syms.rt_alloc, vec![b.iconst(8)]);
    b.store(none_p, 0, b.iconst(0), MemWidth::U64);
    b.ret(Some(none_p));
    b.finish()
}
