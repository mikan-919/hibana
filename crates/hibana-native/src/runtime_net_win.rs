//! Windows x86-64 `WINHTTP.dll` ネイティブ HTTP / HTTPS クライアントランタイム（検証済み LIR 実装）。

use crate::layout::RodataPool;
use crate::lir::{Cond, LirAluOp, LirFunc, MemWidth, RegClass, VReg};
use crate::lir_build::LirBuilder;
use crate::os_entry::RuntimeSyms;

const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: i64 = 0;
const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: i64 = 4;
const WINHTTP_FLAG_SECURE: i64 = 0x0080_0000;
const WINHTTP_OPTION_SECURITY_FLAGS: i64 = 31;
const WINHTTP_OPTION_DISABLE_FEATURE: i64 = 63;
const WINHTTP_OPTION_SECURE_PROTOCOLS: i64 = 84;
const WINHTTP_DISABLE_COOKIES_AND_REDIRECTS: i64 = 3;
const WINHTTP_FLAG_SECURE_TLS12_TLS13: i64 = 0x0000_2800;
const SECURITY_FLAG_IGNORE_ALL_CERT: i64 = 0x0000_3300;
const WINHTTP_QUERY_STATUS_CODE_NUM: i64 = 0x2000_0013;
const WINHTTP_QUERY_RAW_HEADERS_CRLF: i64 = 22;

pub fn build_win_net_runtime_funcs(syms: &RuntimeSyms, pool: &RodataPool, out: &mut Vec<LirFunc>) {
    out.push(build_rt_winhttp_raw(syms, pool));
}

fn alloc_result(b: &LirBuilder, syms: &RuntimeSyms, tag: i64, payload: VReg) -> VReg {
    let p = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(p, 0, b.iconst(tag), MemWidth::U64);
    b.store(p, 8, payload, MemWidth::U64);
    p
}

fn nz_bool32(b: &LirBuilder, v: VReg) -> VReg {
    b.alu(LirAluOp::BitAnd, v, b.iconst(0xFFFF_FFFF))
}

fn build_rt_winhttp_raw(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_winhttp_raw, "__rt_winhttp_raw", Some(RegClass::Gpr));
    let host_w = b.param(RegClass::Gpr);
    let port = b.param(RegClass::Gpr);
    let flags = b.param(RegClass::Gpr);
    let timeout_ms = b.param(RegClass::Gpr);
    let method_w = b.param(RegClass::Gpr);
    let path_w = b.param(RegClass::Gpr);
    let headers_w = b.param(RegClass::Gpr);
    let body_vec = b.param(RegClass::Gpr);

    // stack: [0..4] opt_dword, [4..8] status_dword, [8..12] hdr_len_dword, [12..16] nread_dword
    b.set_stack_buf_bytes(24);
    let opt_p = b.stack_addr(0);
    let status_p = b.stack_addr(4);
    let hlen_p = b.stack_addr(8);
    let nread_p = b.stack_addr(12);
    let zero = b.iconst(0);

    let h_sess = b.iconst(0);
    let h_conn = b.iconst(0);
    let h_req = b.iconst(0);

    let ua_w = b.rodata_addr(pool.str_winhttp_ua_w);
    let open_fallback = b.new_block();
    let check_sess = b.new_block();
    let after_sess = b.new_block();
    let sec_opt_blk = b.new_block();
    let send_blk = b.new_block();
    let read_init = b.new_block();
    let read_loop = b.new_block();
    let grow_blk = b.new_block();
    let do_read = b.new_block();
    let pack_out = b.new_block();
    let cleanup_fail = b.new_block();
    let close_conn_f = b.new_block();
    let close_sess_f = b.new_block();
    let ret_fail = b.new_block();

    let s1 = b.call_gpr(
        syms.os_winhttp_open,
        vec![
            ua_w,
            b.iconst(WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY),
            zero,
            zero,
            zero,
        ],
    );
    b.mov(h_sess, s1);
    b.br_if(h_sess, true, after_sess);
    b.jmp(open_fallback);

    b.switch_to(open_fallback);
    let s2 = b.call_gpr(
        syms.os_winhttp_open,
        vec![
            ua_w,
            b.iconst(WINHTTP_ACCESS_TYPE_DEFAULT_PROXY),
            zero,
            zero,
            zero,
        ],
    );
    b.mov(h_sess, s2);
    b.jmp(check_sess);

    b.switch_to(check_sess);
    b.br_if(h_sess, false, ret_fail);
    b.jmp(after_sess);

    b.switch_to(after_sess);
    let tmo = b.gpr();
    b.mov(tmo, timeout_ms);
    let tmo_ok = b.new_block();
    b.br_cmp(Cond::Gt, tmo, zero, tmo_ok);
    b.mov(tmo, b.iconst(30_000));
    b.jmp(tmo_ok);

    b.switch_to(tmo_ok);
    let _ = b.call_gpr(
        syms.os_winhttp_set_timeouts,
        vec![h_sess, tmo, tmo, tmo, tmo],
    );
    b.store(
        opt_p,
        0,
        b.iconst(WINHTTP_FLAG_SECURE_TLS12_TLS13),
        MemWidth::U32,
    );
    let _ = b.call_gpr(
        syms.os_winhttp_set_option,
        vec![
            h_sess,
            b.iconst(WINHTTP_OPTION_SECURE_PROTOCOLS),
            opt_p,
            b.iconst(4),
        ],
    );

    let host_ptr = b.load(host_w, 16, MemWidth::U64);
    let conn = b.call_gpr(syms.os_winhttp_connect, vec![h_sess, host_ptr, port, zero]);
    b.mov(h_conn, conn);
    b.br_if(h_conn, false, cleanup_fail);

    let is_https = b.alu(LirAluOp::BitAnd, flags, b.iconst(1));
    let req_flags = b.mul_imm(is_https, WINHTTP_FLAG_SECURE);
    let method_ptr = b.load(method_w, 16, MemWidth::U64);
    let path_ptr = b.load(path_w, 16, MemWidth::U64);
    let req = b.call_gpr(
        syms.os_winhttp_open_request,
        vec![h_conn, method_ptr, path_ptr, zero, zero, zero, req_flags],
    );
    b.mov(h_req, req);
    b.br_if(h_req, false, cleanup_fail);

    // Disable automatic cookies & redirects so win_rt.hb handles redirects & cross-origin credential stripping identically
    b.store(
        opt_p,
        0,
        b.iconst(WINHTTP_DISABLE_COOKIES_AND_REDIRECTS),
        MemWidth::U32,
    );
    let _ = b.call_gpr(
        syms.os_winhttp_set_option,
        vec![
            h_req,
            b.iconst(WINHTTP_OPTION_DISABLE_FEATURE),
            opt_p,
            b.iconst(4),
        ],
    );

    let skip_v = b.alu(LirAluOp::BitAnd, flags, b.iconst(2));
    b.br_if(skip_v, true, sec_opt_blk);
    b.jmp(send_blk);

    b.switch_to(sec_opt_blk);
    b.store(
        opt_p,
        0,
        b.iconst(SECURITY_FLAG_IGNORE_ALL_CERT),
        MemWidth::U32,
    );
    let _ = b.call_gpr(
        syms.os_winhttp_set_option,
        vec![
            h_req,
            b.iconst(WINHTTP_OPTION_SECURITY_FLAGS),
            opt_p,
            b.iconst(4),
        ],
    );
    b.jmp(send_blk);

    b.switch_to(send_blk);
    let hdr_ptr = b.load(headers_w, 16, MemWidth::U64);
    let body_len = b.load(body_vec, 0, MemWidth::U64);
    let body_ptr = b.load(body_vec, 16, MemWidth::U64);
    let sr = b.call_gpr(
        syms.os_winhttp_send_request,
        vec![
            h_req,
            hdr_ptr,
            b.iconst(0xFFFF_FFFF),
            body_ptr,
            body_len,
            body_len,
            zero,
        ],
    );
    b.br_if(nz_bool32(&b, sr), false, cleanup_fail);

    let rr = b.call_gpr(syms.os_winhttp_receive_response, vec![h_req, zero]);
    b.br_if(nz_bool32(&b, rr), false, cleanup_fail);

    // Status code (DWORD)
    b.store(status_p, 0, zero, MemWidth::U32);
    b.store(opt_p, 0, b.iconst(4), MemWidth::U32);
    let qs = b.call_gpr(
        syms.os_winhttp_query_headers,
        vec![
            h_req,
            b.iconst(WINHTTP_QUERY_STATUS_CODE_NUM),
            zero,
            status_p,
            opt_p,
            zero,
        ],
    );
    b.br_if(nz_bool32(&b, qs), false, cleanup_fail);

    // Raw response headers size query -> buffer allocation -> second query
    b.store(hlen_p, 0, zero, MemWidth::U32);
    let _ = b.call_gpr(
        syms.os_winhttp_query_headers,
        vec![
            h_req,
            b.iconst(WINHTTP_QUERY_RAW_HEADERS_CRLF),
            zero,
            zero,
            hlen_p,
            zero,
        ],
    );
    let raw_hlen = b.load(hlen_p, 0, MemWidth::U32);
    let raw_hbuf = b.call_gpr(syms.rt_alloc, vec![b.add_imm(raw_hlen, 4)]);
    let qh_blk = b.new_block();
    b.br_if(raw_hlen, true, qh_blk);
    b.jmp(read_init);

    b.switch_to(qh_blk);
    let qh2 = b.call_gpr(
        syms.os_winhttp_query_headers,
        vec![
            h_req,
            b.iconst(WINHTTP_QUERY_RAW_HEADERS_CRLF),
            zero,
            raw_hbuf,
            hlen_p,
            zero,
        ],
    );
    b.br_if(nz_bool32(&b, qh2), false, cleanup_fail);
    b.jmp(read_init);

    b.switch_to(read_init);
    let final_hlen = b.load(hlen_p, 0, MemWidth::U32);
    let cap = b.iconst(8192);
    let blen = b.iconst(0);
    let bbuf = b.call_gpr(syms.rt_alloc, vec![cap]);
    b.jmp(read_loop);

    b.switch_to(read_loop);
    let avail = b.sub(cap, blen);
    b.br_cmp(Cond::Ge, avail, b.iconst(4096), do_read);
    b.jmp(grow_blk);

    b.switch_to(grow_blk);
    let ncap = b.mul_imm(cap, 2);
    let nbuf = b.call_gpr(syms.rt_alloc, vec![ncap]);
    b.call_void(syms.rt_memcpy, vec![nbuf, bbuf, blen]);
    b.mov(bbuf, nbuf);
    b.mov(cap, ncap);
    b.jmp(do_read);

    b.switch_to(do_read);
    b.store(nread_p, 0, zero, MemWidth::U32);
    let dst_p = b.add(bbuf, blen);
    let rem_cap = b.sub(cap, blen);
    let rd = b.call_gpr(
        syms.os_winhttp_read_data,
        vec![h_req, dst_p, rem_cap, nread_p],
    );
    b.br_if(nz_bool32(&b, rd), false, cleanup_fail);
    let nr = b.load(nread_p, 0, MemWidth::U32);
    b.br_if(nr, false, pack_out);
    b.mov(blen, b.add(blen, nr));
    b.jmp(read_loop);

    b.switch_to(pack_out);
    let _ = b.call_gpr(syms.os_winhttp_close_handle, vec![h_req]);
    let _ = b.call_gpr(syms.os_winhttp_close_handle, vec![h_conn]);
    let _ = b.call_gpr(syms.os_winhttp_close_handle, vec![h_sess]);

    let st_code = b.load(status_p, 0, MemWidth::U32);
    let tot_len = b.add(b.add_imm(final_hlen, 8), blen);
    let out_buf = b.call_gpr(syms.rt_alloc, vec![b.add_imm(tot_len, 1)]);
    b.store(out_buf, 0, st_code, MemWidth::U32);
    b.store(out_buf, 4, final_hlen, MemWidth::U32);
    b.call_void(
        syms.rt_memcpy,
        vec![b.add_imm(out_buf, 8), raw_hbuf, final_hlen],
    );
    b.call_void(
        syms.rt_memcpy,
        vec![b.add(b.add_imm(out_buf, 8), final_hlen), bbuf, blen],
    );
    let vec_hdr = b.call_gpr(syms.rt_alloc, vec![b.iconst(24)]);
    b.store(vec_hdr, 0, tot_len, MemWidth::U64);
    b.store(vec_hdr, 8, tot_len, MemWidth::U64);
    b.store(vec_hdr, 16, out_buf, MemWidth::U64);
    b.ret(Some(alloc_result(&b, syms, 0, vec_hdr)));

    b.switch_to(cleanup_fail);
    let skip_req = b.new_block();
    b.br_if(h_req, false, skip_req);
    let _ = b.call_gpr(syms.os_winhttp_close_handle, vec![h_req]);
    b.jmp(skip_req);

    b.switch_to(skip_req);
    b.br_if(h_conn, true, close_conn_f);
    b.jmp(close_sess_f);

    b.switch_to(close_conn_f);
    let _ = b.call_gpr(syms.os_winhttp_close_handle, vec![h_conn]);
    b.jmp(close_sess_f);

    b.switch_to(close_sess_f);
    b.br_if(h_sess, false, ret_fail);
    let _ = b.call_gpr(syms.os_winhttp_close_handle, vec![h_sess]);
    b.jmp(ret_fail);

    b.switch_to(ret_fail);
    let emsg = b.rodata_addr(pool.msg_winhttp);
    b.ret(Some(alloc_result(&b, syms, 1, emsg)));
    b.finish()
}
