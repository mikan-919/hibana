//! ネイティブ内蔵 HTTP / TLS ランタイム用の低水準バッファ・OS システムコール LIR 降下。

use crate::lir::{Cond, MemWidth, VReg};
use crate::lower::LowerFnCtx;
use hibana_core::{Expr, NativeSysOp};
use hibana_span::R;

impl<'m, 'p> LowerFnCtx<'m, 'p> {
    pub(crate) fn lower_native_sys(
        &mut self,
        op: NativeSysOp,
        args: &[Expr],
        _line: u32,
    ) -> R<VReg> {
        let mut avs = Vec::with_capacity(args.len());
        for a in args {
            avs.push(self.lower_expr(a)?);
        }
        match op {
            NativeSysOp::BufU64New => {
                let bytes = self.b.mul_imm(avs[0], 8);
                Ok(self.b.call_gpr(self.m.syms.rt_alloc, vec![bytes]))
            }
            NativeSysOp::BufU64Get => {
                let addr = self.b.add(avs[0], self.b.mul_imm(avs[1], 8));
                Ok(self.b.load(addr, 0, MemWidth::U64))
            }
            NativeSysOp::BufU64Set => {
                let addr = self.b.add(avs[0], self.b.mul_imm(avs[1], 8));
                self.b.store(addr, 0, avs[2], MemWidth::U64);
                Ok(self.b.iconst(0))
            }
            NativeSysOp::BufU8New => Ok(self.b.call_gpr(self.m.syms.rt_alloc, vec![avs[0]])),
            NativeSysOp::BufU8Get => {
                let addr = self.b.add(avs[0], avs[1]);
                Ok(self.b.load(addr, 0, MemWidth::U8))
            }
            NativeSysOp::BufU8Set => {
                let addr = self.b.add(avs[0], avs[1]);
                self.b.store(addr, 0, avs[2], MemWidth::U8);
                Ok(self.b.iconst(0))
            }
            NativeSysOp::BufU8ToVec => {
                let hdr = self
                    .b
                    .call_gpr(self.m.syms.rt_alloc, vec![self.b.iconst(24)]);
                self.b.store(hdr, 0, avs[1], MemWidth::U64);
                self.b.store(hdr, 8, avs[1], MemWidth::U64);
                self.b.store(hdr, 16, avs[0], MemWidth::U64);
                Ok(hdr)
            }
            NativeSysOp::VecU8At => {
                let data = self.b.load(avs[0], 16, MemWidth::U64);
                let addr = self.b.add(data, avs[1]);
                Ok(self.b.load(addr, 0, MemWidth::U8))
            }
            NativeSysOp::VecU8Slice => {
                let src_len = self.b.load(avs[0], 0, MemWidth::U64);
                let src_data = self.b.load(avs[0], 16, MemWidth::U64);
                let zero = self.b.iconst(0);
                let st = self.b.gpr();
                self.b.mov(st, avs[1]);
                let st_ok = self.b.new_block();
                self.b.br_cmp(Cond::Ge, st, zero, st_ok);
                self.b.mov(st, zero);
                self.b.jmp(st_ok);
                self.b.switch_to(st_ok);

                let en = self.b.gpr();
                self.b.mov(en, avs[2]);
                let en_ok = self.b.new_block();
                self.b.br_cmp(Cond::Le, en, src_len, en_ok);
                self.b.mov(en, src_len);
                self.b.jmp(en_ok);
                self.b.switch_to(en_ok);

                let n = self.b.gpr();
                self.b.mov(n, zero);
                let dst_ptr = self.b.gpr();
                self.b.mov(dst_ptr, zero);
                let copy_blk = self.b.new_block();
                let make_hdr = self.b.new_block();
                self.b.br_cmp(Cond::Gt, en, st, copy_blk);
                self.b.jmp(make_hdr);

                self.b.switch_to(copy_blk);
                let diff = self.b.sub(en, st);
                self.b.mov(n, diff);
                let buf = self.b.call_gpr(self.m.syms.rt_alloc, vec![diff]);
                let from_ptr = self.b.add(src_data, st);
                self.b
                    .call_void(self.m.syms.rt_memcpy, vec![buf, from_ptr, diff]);
                self.b.mov(dst_ptr, buf);
                self.b.jmp(make_hdr);

                self.b.switch_to(make_hdr);
                let hdr = self
                    .b
                    .call_gpr(self.m.syms.rt_alloc, vec![self.b.iconst(24)]);
                self.b.store(hdr, 0, n, MemWidth::U64);
                self.b.store(hdr, 8, n, MemWidth::U64);
                self.b.store(hdr, 16, dst_ptr, MemWidth::U64);
                Ok(hdr)
            }
            NativeSysOp::VecU8Concat => {
                let la = self.b.load(avs[0], 0, MemWidth::U64);
                let da = self.b.load(avs[0], 16, MemWidth::U64);
                let lb = self.b.load(avs[1], 0, MemWidth::U64);
                let db = self.b.load(avs[1], 16, MemWidth::U64);
                let tot = self.b.add(la, lb);
                let buf = self.b.call_gpr(self.m.syms.rt_alloc, vec![tot]);
                self.b.call_void(self.m.syms.rt_memcpy, vec![buf, da, la]);
                let dst_b = self.b.add(buf, la);
                self.b.call_void(self.m.syms.rt_memcpy, vec![dst_b, db, lb]);
                let hdr = self
                    .b
                    .call_gpr(self.m.syms.rt_alloc, vec![self.b.iconst(24)]);
                self.b.store(hdr, 0, tot, MemWidth::U64);
                self.b.store(hdr, 8, tot, MemWidth::U64);
                self.b.store(hdr, 16, buf, MemWidth::U64);
                Ok(hdr)
            }
            NativeSysOp::LinuxGetRandom => Ok(self.b.call_gpr(self.m.syms.rt_linux_getrandom, avs)),
            NativeSysOp::LinuxUnixTime => Ok(self.b.call_gpr(self.m.syms.rt_linux_unix_time, avs)),
            NativeSysOp::LinuxReadFile => {
                Ok(self.b.call_gpr(self.m.syms.rt_linux_read_file_opt, avs))
            }
            NativeSysOp::LinuxEnvVar => Ok(self.b.call_gpr(self.m.syms.rt_env_var, avs)),
            NativeSysOp::LinuxUdpQuery => Ok(self.b.call_gpr(self.m.syms.rt_linux_udp_query, avs)),
            NativeSysOp::LinuxTcpConnect => {
                Ok(self.b.call_gpr(self.m.syms.rt_linux_tcp_connect, avs))
            }
            NativeSysOp::LinuxTcpWrite => Ok(self.b.call_gpr(self.m.syms.rt_linux_tcp_write, avs)),
            NativeSysOp::LinuxTcpRead => Ok(self.b.call_gpr(self.m.syms.rt_linux_tcp_read, avs)),
            NativeSysOp::LinuxTcpClose => Ok(self.b.call_gpr(self.m.syms.rt_linux_tcp_close, avs)),
            NativeSysOp::WinHttpRaw => Ok(self.b.call_gpr(self.m.syms.rt_winhttp_raw, avs)),
        }
    }
}
