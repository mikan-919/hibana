//! Linux x86-64 静的 ELF64 用ソケット・乱数・時刻ランタイム（`os_linux_syscall` 経由の検証済み LIR 実装）。

use crate::layout::RodataPool;
use crate::lir::{Cond, LirAluOp, LirFunc, MemWidth, RegClass, VReg};
use crate::lir_build::LirBuilder;
use crate::os_entry::RuntimeSyms;

const SYS_READ: i64 = 0;
const SYS_CLOSE: i64 = 3;
const SYS_POLL: i64 = 7;
const SYS_SOCKET: i64 = 41;
const SYS_CONNECT: i64 = 42;
const SYS_SENDTO: i64 = 44;
const SYS_SETSOCKOPT: i64 = 54;
const SYS_GETSOCKOPT: i64 = 55;
const SYS_FCNTL: i64 = 72;
const SYS_CLOCK_GETTIME: i64 = 228;
const SYS_GETRANDOM: i64 = 318;

const AF_INET: i64 = 2;
const AF_INET6: i64 = 10;
const SOCK_STREAM_NB_CLOEXEC: i64 = 1 | 0x800 | 0x80000;
const SOCK_DGRAM_CLOEXEC: i64 = 2 | 0x80000;
const MSG_NOSIGNAL: i64 = 0x4000;
const SOL_SOCKET: i64 = 1;
const SO_ERROR: i64 = 4;
const SO_RCVTIMEO: i64 = 20;
const SO_SNDTIMEO: i64 = 21;
const IPPROTO_TCP: i64 = 6;
const TCP_NODELAY: i64 = 1;
const F_SETFL: i64 = 4;
const POLLIN: i64 = 0x0001;
const POLLOUT: i64 = 0x0004;
const NEG_EINTR: i64 = -4;
const NEG_EINPROGRESS: i64 = -115;

pub fn build_linux_net_runtime_funcs(
    syms: &RuntimeSyms,
    pool: &RodataPool,
    out: &mut Vec<LirFunc>,
) {
    out.push(build_rt_linux_getrandom(syms));
    out.push(build_rt_linux_unix_time(syms));
    out.push(build_rt_linux_read_file_opt(syms));
    out.push(build_rt_linux_udp_query(syms, pool));
    out.push(build_rt_linux_tcp_connect(syms, pool));
    out.push(build_rt_linux_tcp_write(syms, pool));
    out.push(build_rt_linux_tcp_read(syms, pool));
    out.push(build_rt_linux_tcp_close(syms));
}

fn lsys(b: &LirBuilder, syms: &RuntimeSyms, nr: i64, args: &[VReg]) -> VReg {
    let mut full = Vec::with_capacity(6);
    full.push(b.iconst(nr));
    for &a in args {
        full.push(a);
    }
    let zero = b.iconst(0);
    while full.len() < 6 {
        full.push(zero);
    }
    b.call_gpr(syms.os_linux_syscall, full)
}

fn alloc_byte_vec(b: &LirBuilder, syms: &RuntimeSyms, buf: VReg, len: VReg) -> VReg {
    let hdr = b.call_gpr(syms.rt_alloc, vec![b.iconst(24)]);
    b.store(hdr, 0, len, MemWidth::U64);
    b.store(hdr, 8, len, MemWidth::U64);
    b.store(hdr, 16, buf, MemWidth::U64);
    hdr
}

fn alloc_result(b: &LirBuilder, syms: &RuntimeSyms, tag: i64, payload: VReg) -> VReg {
    let p = b.call_gpr(syms.rt_alloc, vec![b.iconst(16)]);
    b.store(p, 0, b.iconst(tag), MemWidth::U64);
    b.store(p, 8, payload, MemWidth::U64);
    p
}

fn build_rt_linux_getrandom(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_linux_getrandom,
        "__rt_linux_getrandom",
        Some(RegClass::Gpr),
    );
    let req_len = b.param(RegClass::Gpr);
    let zero = b.iconst(0);
    let n = b.gpr();
    b.mov(n, req_len);
    let pos_ok = b.new_block();
    b.br_cmp(Cond::Ge, n, zero, pos_ok);
    b.mov(n, zero);
    b.jmp(pos_ok);

    b.switch_to(pos_ok);
    let buf = b.call_gpr(syms.rt_alloc, vec![b.add_imm(n, 1)]);
    let off = b.iconst(0);
    let loop_c = b.new_block();
    let loop_b = b.new_block();
    let chk_r = b.new_block();
    let adv = b.new_block();
    let done = b.new_block();
    b.jmp(loop_c);

    b.switch_to(loop_c);
    b.br_cmp(Cond::Lt, off, n, loop_b);
    b.jmp(done);

    b.switch_to(loop_b);
    let p = b.add(buf, off);
    let rem = b.sub(n, off);
    let r = lsys(&b, syms, SYS_GETRANDOM, &[p, rem, zero]);
    b.br_cmp(Cond::Eq, r, b.iconst(NEG_EINTR), loop_b);
    b.jmp(chk_r);

    b.switch_to(chk_r);
    b.br_cmp(Cond::Le, r, zero, done);
    b.jmp(adv);

    b.switch_to(adv);
    b.mov(off, b.add(off, r));
    b.jmp(loop_c);

    b.switch_to(done);
    let vec_hdr = alloc_byte_vec(&b, syms, buf, n);
    b.ret(Some(vec_hdr));
    b.finish()
}

fn build_rt_linux_unix_time(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_linux_unix_time,
        "__rt_linux_unix_time",
        Some(RegClass::Gpr),
    );
    b.set_stack_buf_bytes(16);
    let ts = b.stack_addr(0);
    let zero = b.iconst(0);
    b.store(ts, 0, zero, MemWidth::U64);
    b.store(ts, 8, zero, MemWidth::U64);
    let _ = lsys(&b, syms, SYS_CLOCK_GETTIME, &[zero, ts]);
    let sec = b.load(ts, 0, MemWidth::U64);
    b.ret(Some(sec));
    b.finish()
}

fn build_rt_linux_read_file_opt(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_linux_read_file_opt,
        "__rt_linux_read_file_opt",
        Some(RegClass::Gpr),
    );
    let path_s = b.param(RegClass::Gpr);
    let res = b.call_gpr(syms.rt_fs_read_bytes, vec![path_s, b.iconst(0)]);
    let tag = b.load(res, 0, MemWidth::U64);
    let ok_blk = b.new_block();
    let err_blk = b.new_block();
    b.br_if(tag, false, ok_blk);
    b.jmp(err_blk);

    b.switch_to(ok_blk);
    let vec_p = b.load(res, 8, MemWidth::U64);
    let some_p = alloc_result(&b, syms, 1, vec_p);
    b.ret(Some(some_p));

    b.switch_to(err_blk);
    let none_p = b.call_gpr(syms.rt_alloc, vec![b.iconst(8)]);
    b.store(none_p, 0, b.iconst(0), MemWidth::U64);
    b.ret(Some(none_p));
    b.finish()
}

fn build_rt_linux_udp_query(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_linux_udp_query,
        "__rt_linux_udp_query",
        Some(RegClass::Gpr),
    );
    let ipv4_be = b.param(RegClass::Gpr);
    let port = b.param(RegClass::Gpr);
    let pkt_vec = b.param(RegClass::Gpr);
    let timeout_ms = b.param(RegClass::Gpr);

    // stack: [0..16] sockaddr_in, [16..24] pollfd
    b.set_stack_buf_bytes(24);
    let sa = b.stack_addr(0);
    let pfd = b.stack_addr(16);
    let zero = b.iconst(0);

    let fail_no_fd = b.new_block();
    let setup_sa = b.new_block();
    let poll_loop = b.new_block();
    let chk_poll = b.new_block();
    let alloc_rbuf = b.new_block();
    let read_loop = b.new_block();
    let chk_read = b.new_block();
    let fail_close = b.new_block();
    let timeout_close = b.new_block();

    let fd = lsys(
        &b,
        syms,
        SYS_SOCKET,
        &[b.iconst(AF_INET), b.iconst(SOCK_DGRAM_CLOEXEC), zero],
    );
    b.br_cmp(Cond::Lt, fd, zero, fail_no_fd);
    b.jmp(setup_sa);

    b.switch_to(setup_sa);
    b.store(sa, 0, zero, MemWidth::U64);
    b.store(sa, 8, zero, MemWidth::U64);
    b.store(sa, 0, b.iconst(AF_INET), MemWidth::U8);
    let p_hi = b.alu(LirAluOp::ShrU, port, b.iconst(8));
    b.store(sa, 2, p_hi, MemWidth::U8);
    b.store(sa, 3, port, MemWidth::U8);
    b.store(
        sa,
        4,
        b.alu(LirAluOp::ShrU, ipv4_be, b.iconst(24)),
        MemWidth::U8,
    );
    b.store(
        sa,
        5,
        b.alu(LirAluOp::ShrU, ipv4_be, b.iconst(16)),
        MemWidth::U8,
    );
    b.store(
        sa,
        6,
        b.alu(LirAluOp::ShrU, ipv4_be, b.iconst(8)),
        MemWidth::U8,
    );
    b.store(sa, 7, ipv4_be, MemWidth::U8);

    let rc = lsys(&b, syms, SYS_CONNECT, &[fd, sa, b.iconst(16)]);
    b.br_cmp(Cond::Lt, rc, zero, fail_close);

    let plen = b.load(pkt_vec, 0, MemWidth::U64);
    let pdata = b.load(pkt_vec, 16, MemWidth::U64);
    let sc = lsys(
        &b,
        syms,
        SYS_SENDTO,
        &[fd, pdata, plen, b.iconst(MSG_NOSIGNAL), zero],
    );
    b.br_cmp(Cond::Lt, sc, zero, fail_close);
    b.jmp(poll_loop);

    b.switch_to(poll_loop);
    b.store(pfd, 0, zero, MemWidth::U64);
    b.store(pfd, 0, fd, MemWidth::U32);
    b.store(pfd, 4, b.iconst(POLLIN), MemWidth::U8);
    let pr = lsys(&b, syms, SYS_POLL, &[pfd, b.iconst(1), timeout_ms]);
    b.br_cmp(Cond::Eq, pr, b.iconst(NEG_EINTR), poll_loop);
    b.jmp(chk_poll);

    b.switch_to(chk_poll);
    b.br_cmp(Cond::Eq, pr, zero, timeout_close);
    b.br_cmp(Cond::Lt, pr, zero, fail_close);
    b.jmp(alloc_rbuf);

    b.switch_to(alloc_rbuf);
    let rbuf = b.call_gpr(syms.rt_alloc, vec![b.iconst(4096)]);
    b.jmp(read_loop);

    b.switch_to(read_loop);
    let nr = lsys(&b, syms, SYS_READ, &[fd, rbuf, b.iconst(4096)]);
    b.br_cmp(Cond::Eq, nr, b.iconst(NEG_EINTR), read_loop);
    b.jmp(chk_read);

    b.switch_to(chk_read);
    let _ = lsys(&b, syms, SYS_CLOSE, &[fd]);
    b.br_cmp(Cond::Le, nr, zero, fail_no_fd);
    let out_v = alloc_byte_vec(&b, syms, rbuf, nr);
    let ok_res = alloc_result(&b, syms, 0, out_v);
    b.ret(Some(ok_res));

    b.switch_to(timeout_close);
    let _ = lsys(&b, syms, SYS_CLOSE, &[fd]);
    let tmsg = b.rodata_addr(pool.msg_net_timeout);
    b.ret(Some(alloc_result(&b, syms, 1, tmsg)));

    b.switch_to(fail_close);
    let _ = lsys(&b, syms, SYS_CLOSE, &[fd]);
    b.jmp(fail_no_fd);

    b.switch_to(fail_no_fd);
    let emsg = b.rodata_addr(pool.msg_net_io);
    b.ret(Some(alloc_result(&b, syms, 1, emsg)));
    b.finish()
}

fn build_rt_linux_tcp_connect(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_linux_tcp_connect,
        "__rt_linux_tcp_connect",
        Some(RegClass::Gpr),
    );
    let ip_vec = b.param(RegClass::Gpr);
    let port = b.param(RegClass::Gpr);
    let timeout_ms = b.param(RegClass::Gpr);

    // stack: [0..32] sockaddr_in / sockaddr_in6, [32..40] pollfd, [40..56] timeval, [56..64] so_err/optlen
    b.set_stack_buf_bytes(64);
    let sa = b.stack_addr(0);
    let pfd = b.stack_addr(32);
    let tv = b.stack_addr(40);
    let opt_slot = b.stack_addr(56);
    let zero = b.iconst(0);

    b.store(sa, 0, zero, MemWidth::U64);
    b.store(sa, 8, zero, MemWidth::U64);
    b.store(sa, 16, zero, MemWidth::U64);
    b.store(sa, 24, zero, MemWidth::U64);

    let ip_len = b.load(ip_vec, 0, MemWidth::U64);
    let ip_ptr = b.load(ip_vec, 16, MemWidth::U64);
    let domain = b.iconst(AF_INET);
    let salen = b.iconst(16);

    let v4_blk = b.new_block();
    let v6_blk = b.new_block();
    let fail_no_fd = b.new_block();
    let do_sock = b.new_block();
    let do_conn = b.new_block();
    let chk_einprog = b.new_block();
    let poll_loop = b.new_block();
    let chk_poll = b.new_block();
    let chk_soerr = b.new_block();
    let finalize_sock = b.new_block();
    let timeout_close = b.new_block();
    let fail_close = b.new_block();

    b.br_cmp(Cond::Eq, ip_len, b.iconst(4), v4_blk);
    b.br_cmp(Cond::Eq, ip_len, b.iconst(16), v6_blk);
    b.jmp(fail_no_fd);

    b.switch_to(v4_blk);
    b.store(sa, 0, b.iconst(AF_INET), MemWidth::U8);
    b.store(
        sa,
        2,
        b.alu(LirAluOp::ShrU, port, b.iconst(8)),
        MemWidth::U8,
    );
    b.store(sa, 3, port, MemWidth::U8);
    b.call_void(syms.rt_memcpy, vec![b.add_imm(sa, 4), ip_ptr, b.iconst(4)]);
    b.jmp(do_sock);

    b.switch_to(v6_blk);
    b.mov(domain, b.iconst(AF_INET6));
    b.mov(salen, b.iconst(28));
    b.store(sa, 0, b.iconst(AF_INET6), MemWidth::U8);
    b.store(
        sa,
        2,
        b.alu(LirAluOp::ShrU, port, b.iconst(8)),
        MemWidth::U8,
    );
    b.store(sa, 3, port, MemWidth::U8);
    b.call_void(syms.rt_memcpy, vec![b.add_imm(sa, 8), ip_ptr, b.iconst(16)]);
    b.jmp(do_sock);

    b.switch_to(do_sock);
    let fd = lsys(
        &b,
        syms,
        SYS_SOCKET,
        &[domain, b.iconst(SOCK_STREAM_NB_CLOEXEC), zero],
    );
    b.br_cmp(Cond::Lt, fd, zero, fail_no_fd);
    b.jmp(do_conn);

    b.switch_to(do_conn);
    let cr = lsys(&b, syms, SYS_CONNECT, &[fd, sa, salen]);
    b.br_if(cr, false, finalize_sock);
    b.jmp(chk_einprog);

    b.switch_to(chk_einprog);
    b.br_cmp(Cond::Eq, cr, b.iconst(NEG_EINPROGRESS), poll_loop);
    b.br_cmp(Cond::Eq, cr, b.iconst(NEG_EINTR), poll_loop);
    b.jmp(fail_close);

    b.switch_to(poll_loop);
    b.store(pfd, 0, zero, MemWidth::U64);
    b.store(pfd, 0, fd, MemWidth::U32);
    b.store(pfd, 4, b.iconst(POLLOUT), MemWidth::U8);
    let pr = lsys(&b, syms, SYS_POLL, &[pfd, b.iconst(1), timeout_ms]);
    b.br_cmp(Cond::Eq, pr, b.iconst(NEG_EINTR), poll_loop);
    b.jmp(chk_poll);

    b.switch_to(chk_poll);
    b.br_cmp(Cond::Eq, pr, zero, timeout_close);
    b.br_cmp(Cond::Lt, pr, zero, fail_close);
    b.jmp(chk_soerr);

    b.switch_to(chk_soerr);
    b.store(opt_slot, 0, zero, MemWidth::U32);
    b.store(opt_slot, 4, b.iconst(4), MemWidth::U32);
    let gr = lsys(
        &b,
        syms,
        SYS_GETSOCKOPT,
        &[
            fd,
            b.iconst(SOL_SOCKET),
            b.iconst(SO_ERROR),
            opt_slot,
            b.add_imm(opt_slot, 4),
        ],
    );
    b.br_cmp(Cond::Lt, gr, zero, fail_close);
    let so_err = b.load(opt_slot, 0, MemWidth::U32);
    b.br_if(so_err, true, fail_close);
    b.jmp(finalize_sock);

    b.switch_to(finalize_sock);
    let _ = lsys(&b, syms, SYS_FCNTL, &[fd, b.iconst(F_SETFL), zero]);
    let eff_ms = b.gpr();
    b.mov(eff_ms, timeout_ms);
    let has_tmo = b.new_block();
    b.br_cmp(Cond::Gt, eff_ms, zero, has_tmo);
    b.mov(eff_ms, b.iconst(30_000));
    b.jmp(has_tmo);

    b.switch_to(has_tmo);
    let k1000 = b.iconst(1000);
    let sec = b.sdiv(eff_ms, k1000);
    let usec = b.mul(b.srem(eff_ms, k1000), k1000);
    b.store(tv, 0, sec, MemWidth::U64);
    b.store(tv, 8, usec, MemWidth::U64);
    let _ = lsys(
        &b,
        syms,
        SYS_SETSOCKOPT,
        &[
            fd,
            b.iconst(SOL_SOCKET),
            b.iconst(SO_RCVTIMEO),
            tv,
            b.iconst(16),
        ],
    );
    let _ = lsys(
        &b,
        syms,
        SYS_SETSOCKOPT,
        &[
            fd,
            b.iconst(SOL_SOCKET),
            b.iconst(SO_SNDTIMEO),
            tv,
            b.iconst(16),
        ],
    );
    b.store(opt_slot, 0, b.iconst(1), MemWidth::U32);
    let _ = lsys(
        &b,
        syms,
        SYS_SETSOCKOPT,
        &[
            fd,
            b.iconst(IPPROTO_TCP),
            b.iconst(TCP_NODELAY),
            opt_slot,
            b.iconst(4),
        ],
    );
    b.ret(Some(alloc_result(&b, syms, 0, fd)));

    b.switch_to(timeout_close);
    let _ = lsys(&b, syms, SYS_CLOSE, &[fd]);
    let tmsg = b.rodata_addr(pool.msg_net_timeout);
    b.ret(Some(alloc_result(&b, syms, 1, tmsg)));

    b.switch_to(fail_close);
    let _ = lsys(&b, syms, SYS_CLOSE, &[fd]);
    b.jmp(fail_no_fd);

    b.switch_to(fail_no_fd);
    let emsg = b.rodata_addr(pool.msg_net_io);
    b.ret(Some(alloc_result(&b, syms, 1, emsg)));
    b.finish()
}

fn build_rt_linux_tcp_write(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_linux_tcp_write,
        "__rt_linux_tcp_write",
        Some(RegClass::Gpr),
    );
    let fd = b.param(RegClass::Gpr);
    let vec_p = b.param(RegClass::Gpr);

    let total = b.load(vec_p, 0, MemWidth::U64);
    let data = b.load(vec_p, 16, MemWidth::U64);
    let off = b.iconst(0);
    let zero = b.iconst(0);

    let loop_c = b.new_block();
    let loop_b = b.new_block();
    let chk_r = b.new_block();
    let adv = b.new_block();
    let ok_blk = b.new_block();
    let fail_blk = b.new_block();
    b.jmp(loop_c);

    b.switch_to(loop_c);
    b.br_cmp(Cond::Lt, off, total, loop_b);
    b.jmp(ok_blk);

    b.switch_to(loop_b);
    let p = b.add(data, off);
    let rem = b.sub(total, off);
    let nw = lsys(
        &b,
        syms,
        SYS_SENDTO,
        &[fd, p, rem, b.iconst(MSG_NOSIGNAL), zero],
    );
    b.br_cmp(Cond::Eq, nw, b.iconst(NEG_EINTR), loop_b);
    b.jmp(chk_r);

    b.switch_to(chk_r);
    b.br_cmp(Cond::Le, nw, zero, fail_blk);
    b.jmp(adv);

    b.switch_to(adv);
    b.mov(off, b.add(off, nw));
    b.jmp(loop_c);

    b.switch_to(ok_blk);
    b.ret(Some(alloc_result(&b, syms, 0, zero)));

    b.switch_to(fail_blk);
    let emsg = b.rodata_addr(pool.msg_net_io);
    b.ret(Some(alloc_result(&b, syms, 1, emsg)));
    b.finish()
}

fn build_rt_linux_tcp_read(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_linux_tcp_read,
        "__rt_linux_tcp_read",
        Some(RegClass::Gpr),
    );
    let fd = b.param(RegClass::Gpr);
    let max_b = b.param(RegClass::Gpr);
    let zero = b.iconst(0);

    let cap = b.gpr();
    b.mov(cap, max_b);
    let min_ok = b.new_block();
    b.br_cmp(Cond::Gt, cap, zero, min_ok);
    b.mov(cap, b.iconst(1));
    b.jmp(min_ok);

    b.switch_to(min_ok);
    let max_ok = b.new_block();
    let lim = b.iconst(65536);
    b.br_cmp(Cond::Le, cap, lim, max_ok);
    b.mov(cap, lim);
    b.jmp(max_ok);

    b.switch_to(max_ok);
    let buf = b.call_gpr(syms.rt_alloc, vec![cap]);
    let read_loop = b.new_block();
    let chk_r = b.new_block();
    let ok_blk = b.new_block();
    let fail_blk = b.new_block();
    b.jmp(read_loop);

    b.switch_to(read_loop);
    let nr = lsys(&b, syms, SYS_READ, &[fd, buf, cap]);
    b.br_cmp(Cond::Eq, nr, b.iconst(NEG_EINTR), read_loop);
    b.jmp(chk_r);

    b.switch_to(chk_r);
    b.br_cmp(Cond::Lt, nr, zero, fail_blk);
    b.jmp(ok_blk);

    b.switch_to(ok_blk);
    let v = alloc_byte_vec(&b, syms, buf, nr);
    b.ret(Some(alloc_result(&b, syms, 0, v)));

    b.switch_to(fail_blk);
    let emsg = b.rodata_addr(pool.msg_net_io);
    b.ret(Some(alloc_result(&b, syms, 1, emsg)));
    b.finish()
}

fn build_rt_linux_tcp_close(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(
        syms.rt_linux_tcp_close,
        "__rt_linux_tcp_close",
        Some(RegClass::Gpr),
    );
    let fd = b.param(RegClass::Gpr);
    let _ = lsys(&b, syms, SYS_CLOSE, &[fd]);
    b.ret(Some(b.iconst(0)));
    b.finish()
}
