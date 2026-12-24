//! レジスタ割り当て・自己検算済み `LirFunc` から x86-64 機械語への変換（循環安全並列ムーブ解決付き）。

use crate::lir::{
    AbiArgLoc, Gpr, LirAluOp, LirF64Op, LirFunc, LirInst, MemWidth, RegClass, TargetOs, VReg, Xmm,
};
use crate::regalloc::{RegAllocResult, VRegLoc};
use crate::x86::{Cc, CodeBuf, RelocTarget};
use hibana_core::CmpOp;

/// 並列ムーブの物理オペランド位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhysOp {
    Gpr(Gpr),
    Xmm(Xmm),
    RbpMem(i32),
    RspMem(i32),
}

/// 検算済み `LirFunc` を `CodeBuf` へアセンブルする。
pub fn emit_function(code: &mut CodeBuf, func: &LirFunc, target: TargetOs, alloc: &RegAllocResult) {
    code.align16();
    code.define_sym(func.sym);
    code.begin_func_blocks(func.blocks.len());

    // 1. Prologue
    code.push(Gpr::Rbp);
    code.mov_rr(Gpr::Rbp, Gpr::Rsp);
    for &g in &alloc.used_callee_gprs {
        code.push(g);
    }
    if alloc.frame.sub_rsp_bytes > 0 {
        code.sub_imm32(Gpr::Rsp, alloc.frame.sub_rsp_bytes as i32);
    }
    for (idx, &x) in alloc.used_callee_xmms.iter().enumerate() {
        let disp = -(alloc.frame.xmm_save_top_off + (idx as i32) * 16);
        code.store_xmm128(Gpr::Rbp, disp, x);
    }

    // 2. ABI 引数位置 -> 割り当て先への並列ムーブ
    let param_classes: Vec<RegClass> = func.params.iter().map(|&p| func.vreg_class(p)).collect();
    let (abi_locs, _) = target.classify_args(&param_classes);
    let shadow = target.shadow_space_bytes() as i32;
    let mut entry_moves = Vec::with_capacity(func.params.len());
    for (&pv, abi) in func.params.iter().zip(abi_locs) {
        let dst = vreg_to_phys_op(alloc, pv);
        let src = match abi {
            AbiArgLoc::Gpr(g) => PhysOp::Gpr(g),
            AbiArgLoc::Xmm(x) => PhysOp::Xmm(x),
            AbiArgLoc::StackSlot(slot) => PhysOp::RbpMem(16 + shadow + (slot as i32) * 8),
        };
        entry_moves.push((func.vreg_class(pv), dst, src));
    }
    emit_parallel_moves(code, target, &mut entry_moves);

    // 3. 基本ブロックと命令列の出力
    let scratch_xmm = target.scratch_xmm();
    for (bi, blk) in func.blocks.iter().enumerate() {
        code.bind_block(blk.id);
        for inst in &blk.insts {
            emit_inst(code, func, target, alloc, scratch_xmm, inst);
        }
        let _ = bi;
    }

    code.finish_func_blocks();
}

fn vreg_to_phys_op(alloc: &RegAllocResult, v: VReg) -> PhysOp {
    match alloc.locs[v.0 as usize] {
        VRegLoc::Gpr(g) => PhysOp::Gpr(g),
        VRegLoc::Xmm(x) => PhysOp::Xmm(x),
        VRegLoc::Spill(slot) => PhysOp::RbpMem(alloc.frame.spill_rbp_disp(slot)),
    }
}

fn load_gpr(code: &mut CodeBuf, alloc: &RegAllocResult, v: VReg, scratch: Gpr) -> Gpr {
    match alloc.locs[v.0 as usize] {
        VRegLoc::Gpr(g) => g,
        VRegLoc::Spill(slot) => {
            code.load_u64(scratch, Gpr::Rbp, alloc.frame.spill_rbp_disp(slot));
            scratch
        }
        VRegLoc::Xmm(_) => unreachable!("expected GPR"),
    }
}

fn store_gpr(code: &mut CodeBuf, alloc: &RegAllocResult, dst: VReg, src_reg: Gpr) {
    match alloc.locs[dst.0 as usize] {
        VRegLoc::Gpr(g) => code.mov_rr(g, src_reg),
        VRegLoc::Spill(slot) => {
            code.store_u64(Gpr::Rbp, alloc.frame.spill_rbp_disp(slot), src_reg);
        }
        VRegLoc::Xmm(_) => unreachable!("expected GPR"),
    }
}

fn load_xmm(code: &mut CodeBuf, alloc: &RegAllocResult, v: VReg, scratch: Xmm) -> Xmm {
    match alloc.locs[v.0 as usize] {
        VRegLoc::Xmm(x) => x,
        VRegLoc::Spill(slot) => {
            code.load_f64(scratch, Gpr::Rbp, alloc.frame.spill_rbp_disp(slot));
            scratch
        }
        VRegLoc::Gpr(_) => unreachable!("expected XMM"),
    }
}

fn store_xmm(code: &mut CodeBuf, alloc: &RegAllocResult, dst: VReg, src_reg: Xmm) {
    match alloc.locs[dst.0 as usize] {
        VRegLoc::Xmm(x) => code.movsd_xx(x, src_reg),
        VRegLoc::Spill(slot) => {
            code.store_f64(Gpr::Rbp, alloc.frame.spill_rbp_disp(slot), src_reg);
        }
        VRegLoc::Gpr(_) => unreachable!("expected XMM"),
    }
}

fn emit_epilogue(code: &mut CodeBuf, alloc: &RegAllocResult) {
    for (idx, &x) in alloc.used_callee_xmms.iter().enumerate() {
        let disp = -(alloc.frame.xmm_save_top_off + (idx as i32) * 16);
        code.load_xmm128(x, Gpr::Rbp, disp);
    }
    if alloc.frame.sub_rsp_bytes > 0 {
        code.add_imm32(Gpr::Rsp, alloc.frame.sub_rsp_bytes as i32);
    }
    for &g in alloc.used_callee_gprs.iter().rev() {
        code.pop(g);
    }
    code.pop(Gpr::Rbp);
    code.ret();
}

/// 任意のレジスタ置換サイクルおよびメモリ転送を `R10` / `scratch_xmm` で安全に解決する。
fn emit_parallel_moves(
    code: &mut CodeBuf,
    target: TargetOs,
    moves: &mut Vec<(RegClass, PhysOp, PhysOp)>,
) {
    moves.retain(|&(_, dst, src)| dst != src);
    let sxmm = target.scratch_xmm();

    while !moves.is_empty() {
        // 他の未実行ムーブの `src` として参照されていない `dst` を探す
        let ready = (0..moves.len()).find(|&i| {
            let dst = moves[i].1;
            !(0..moves.len()).any(|j| j != i && moves[j].2 == dst)
        });

        if let Some(idx) = ready {
            let (cls, dst, src) = moves.swap_remove(idx);
            emit_single_phys_move(code, cls, dst, src, Gpr::R10, sxmm);
        } else {
            // 残りはすべて純粋なレジスタサイクル: 先頭ムーブの src をスクラッチに退避してサイクルを切断
            let (cls, _, cycle_src) = moves[0];
            let tmp = match cls {
                RegClass::Gpr => PhysOp::Gpr(Gpr::R10),
                RegClass::Xmm => PhysOp::Xmm(sxmm),
            };
            emit_single_phys_move(code, cls, tmp, cycle_src, Gpr::R10, sxmm);
            for m in moves.iter_mut() {
                if m.2 == cycle_src {
                    m.2 = tmp;
                }
            }
        }
    }
}

fn emit_single_phys_move(
    code: &mut CodeBuf,
    cls: RegClass,
    dst: PhysOp,
    src: PhysOp,
    sgpr: Gpr,
    sxmm: Xmm,
) {
    if dst == src {
        return;
    }
    match cls {
        RegClass::Gpr => match (dst, src) {
            (PhysOp::Gpr(d), PhysOp::Gpr(s)) => code.mov_rr(d, s),
            (PhysOp::Gpr(d), PhysOp::RbpMem(off)) => code.load_u64(d, Gpr::Rbp, off),
            (PhysOp::Gpr(d), PhysOp::RspMem(off)) => code.load_u64(d, Gpr::Rsp, off),
            (PhysOp::RbpMem(off), PhysOp::Gpr(s)) => code.store_u64(Gpr::Rbp, off, s),
            (PhysOp::RspMem(off), PhysOp::Gpr(s)) => code.store_u64(Gpr::Rsp, off, s),
            (PhysOp::RbpMem(doff), PhysOp::RbpMem(soff)) => {
                code.load_u64(sgpr, Gpr::Rbp, soff);
                code.store_u64(Gpr::Rbp, doff, sgpr);
            }
            (PhysOp::RspMem(doff), PhysOp::RbpMem(soff)) => {
                code.load_u64(sgpr, Gpr::Rbp, soff);
                code.store_u64(Gpr::Rsp, doff, sgpr);
            }
            (PhysOp::RbpMem(doff), PhysOp::RspMem(soff)) => {
                code.load_u64(sgpr, Gpr::Rsp, soff);
                code.store_u64(Gpr::Rbp, doff, sgpr);
            }
            _ => unreachable!("invalid GPR move: {dst:?} <- {src:?}"),
        },
        RegClass::Xmm => match (dst, src) {
            (PhysOp::Xmm(d), PhysOp::Xmm(s)) => code.movsd_xx(d, s),
            (PhysOp::Xmm(d), PhysOp::RbpMem(off)) => code.load_f64(d, Gpr::Rbp, off),
            (PhysOp::Xmm(d), PhysOp::RspMem(off)) => code.load_f64(d, Gpr::Rsp, off),
            (PhysOp::RbpMem(off), PhysOp::Xmm(s)) => code.store_f64(Gpr::Rbp, off, s),
            (PhysOp::RspMem(off), PhysOp::Xmm(s)) => code.store_f64(Gpr::Rsp, off, s),
            (PhysOp::RbpMem(doff), PhysOp::RbpMem(soff)) => {
                code.load_f64(sxmm, Gpr::Rbp, soff);
                code.store_f64(Gpr::Rbp, doff, sxmm);
            }
            (PhysOp::RspMem(doff), PhysOp::RbpMem(soff)) => {
                code.load_f64(sxmm, Gpr::Rbp, soff);
                code.store_f64(Gpr::Rsp, doff, sxmm);
            }
            (PhysOp::RbpMem(doff), PhysOp::RspMem(soff)) => {
                code.load_f64(sxmm, Gpr::Rsp, soff);
                code.store_f64(Gpr::Rbp, doff, sxmm);
            }
            _ => unreachable!("invalid XMM move: {dst:?} <- {src:?}"),
        },
    }
}

fn emit_inst(
    code: &mut CodeBuf,
    func: &LirFunc,
    target: TargetOs,
    alloc: &RegAllocResult,
    sxmm: Xmm,
    inst: &LirInst,
) {
    match inst {
        LirInst::Mov { dst, src } => match func.vreg_class(*dst) {
            RegClass::Gpr => {
                let s = load_gpr(code, alloc, *src, Gpr::R10);
                store_gpr(code, alloc, *dst, s);
            }
            RegClass::Xmm => {
                let s = load_xmm(code, alloc, *src, sxmm);
                store_xmm(code, alloc, *dst, s);
            }
        },
        LirInst::MovImm { dst, imm } => match alloc.locs[dst.0 as usize] {
            VRegLoc::Gpr(g) => code.mov_imm64(g, *imm),
            VRegLoc::Spill(_) => {
                code.mov_imm64(Gpr::R10, *imm);
                store_gpr(code, alloc, *dst, Gpr::R10);
            }
            VRegLoc::Xmm(_) => unreachable!(),
        },
        LirInst::MovF64Bits { dst, bits } => {
            code.mov_imm64(Gpr::R10, *bits as i64);
            let target_xmm = match alloc.locs[dst.0 as usize] {
                VRegLoc::Xmm(x) => x,
                _ => sxmm,
            };
            code.movq_xg(target_xmm, Gpr::R10);
            store_xmm(code, alloc, *dst, target_xmm);
        }
        LirInst::BitcastGprToXmm { dst, src } => {
            let g = load_gpr(code, alloc, *src, Gpr::R10);
            let tx = match alloc.locs[dst.0 as usize] {
                VRegLoc::Xmm(x) => x,
                _ => sxmm,
            };
            code.movq_xg(tx, g);
            store_xmm(code, alloc, *dst, tx);
        }
        LirInst::BitcastXmmToGpr { dst, src } => {
            let x = load_xmm(code, alloc, *src, sxmm);
            let tg = match alloc.locs[dst.0 as usize] {
                VRegLoc::Gpr(g) => g,
                _ => Gpr::R10,
            };
            code.movq_gx(tg, x);
            store_gpr(code, alloc, *dst, tg);
        }
        LirInst::CvtI64ToF64 { dst, src } => {
            let g = load_gpr(code, alloc, *src, Gpr::R10);
            let tx = match alloc.locs[dst.0 as usize] {
                VRegLoc::Xmm(x) => x,
                _ => sxmm,
            };
            code.cvtsi2sd(tx, g);
            store_xmm(code, alloc, *dst, tx);
        }
        LirInst::CvtF64ToI64Trunc { dst, src } => {
            let x = load_xmm(code, alloc, *src, sxmm);
            let tg = match alloc.locs[dst.0 as usize] {
                VRegLoc::Gpr(g) => g,
                _ => Gpr::R10,
            };
            code.cvttsd2si(tg, x);
            store_gpr(code, alloc, *dst, tg);
        }
        LirInst::LeaRodata { dst, off } => {
            let tg = match alloc.locs[dst.0 as usize] {
                VRegLoc::Gpr(g) => g,
                _ => Gpr::R10,
            };
            code.lea_rip(tg, RelocTarget::Rodata(*off));
            store_gpr(code, alloc, *dst, tg);
        }
        LirInst::LeaSym { dst, sym } => {
            let tg = match alloc.locs[dst.0 as usize] {
                VRegLoc::Gpr(g) => g,
                _ => Gpr::R10,
            };
            code.lea_rip(tg, RelocTarget::Sym(*sym));
            store_gpr(code, alloc, *dst, tg);
        }
        LirInst::StackAddr { dst, off } => {
            let tg = match alloc.locs[dst.0 as usize] {
                VRegLoc::Gpr(g) => g,
                _ => Gpr::R10,
            };
            let disp = alloc.frame.stack_buf_rbp_disp(*off);
            code.lea_mem(tg, Gpr::Rbp, disp);
            store_gpr(code, alloc, *dst, tg);
        }
        LirInst::GlobalLoad { dst, slot } => {
            let tg = match alloc.locs[dst.0 as usize] {
                VRegLoc::Gpr(g) => g,
                _ => Gpr::R10,
            };
            code.load_rip_u64(tg, RelocTarget::Data(slot.offset()));
            store_gpr(code, alloc, *dst, tg);
        }
        LirInst::GlobalStore { slot, src } => {
            let sg = load_gpr(code, alloc, *src, Gpr::R10);
            code.store_rip_u64(RelocTarget::Data(slot.offset()), sg);
        }
        LirInst::Load {
            dst,
            base,
            disp,
            width,
        } => {
            let bg = load_gpr(code, alloc, *base, Gpr::R10);
            match width {
                MemWidth::F64 => {
                    let tx = match alloc.locs[dst.0 as usize] {
                        VRegLoc::Xmm(x) => x,
                        _ => sxmm,
                    };
                    code.load_f64(tx, bg, *disp);
                    store_xmm(code, alloc, *dst, tx);
                }
                MemWidth::U8 => {
                    let tg = match alloc.locs[dst.0 as usize] {
                        VRegLoc::Gpr(g) => g,
                        _ => Gpr::R11,
                    };
                    code.load_u8(tg, bg, *disp);
                    store_gpr(code, alloc, *dst, tg);
                }
                MemWidth::U32 => {
                    let tg = match alloc.locs[dst.0 as usize] {
                        VRegLoc::Gpr(g) => g,
                        _ => Gpr::R11,
                    };
                    code.load_u32(tg, bg, *disp);
                    store_gpr(code, alloc, *dst, tg);
                }
                MemWidth::I32 => {
                    let tg = match alloc.locs[dst.0 as usize] {
                        VRegLoc::Gpr(g) => g,
                        _ => Gpr::R11,
                    };
                    code.load_i32(tg, bg, *disp);
                    store_gpr(code, alloc, *dst, tg);
                }
                MemWidth::U64 => {
                    let tg = match alloc.locs[dst.0 as usize] {
                        VRegLoc::Gpr(g) => g,
                        _ => Gpr::R11,
                    };
                    code.load_u64(tg, bg, *disp);
                    store_gpr(code, alloc, *dst, tg);
                }
            }
        }
        LirInst::Store {
            base,
            disp,
            src,
            width,
        } => {
            let bg = load_gpr(code, alloc, *base, Gpr::R10);
            match width {
                MemWidth::F64 => {
                    let sx = load_xmm(code, alloc, *src, sxmm);
                    code.store_f64(bg, *disp, sx);
                }
                MemWidth::U8 => {
                    let sg = load_gpr(code, alloc, *src, Gpr::R11);
                    code.store_u8(bg, *disp, sg);
                }
                MemWidth::U32 | MemWidth::I32 => {
                    let sg = load_gpr(code, alloc, *src, Gpr::R11);
                    code.store_u32(bg, *disp, sg);
                }
                MemWidth::U64 => {
                    let sg = load_gpr(code, alloc, *src, Gpr::R11);
                    code.store_u64(bg, *disp, sg);
                }
            }
        }
        LirInst::IntAlu {
            op,
            dst,
            lhs,
            rhs,
            trap_ovf,
        } => {
            if matches!(op, LirAluOp::Shl | LirAluOp::ShrU | LirAluOp::Sar) {
                // シフト量は Rcx (cl) にロードし、被シフト値は R10 上で計算して dst に格納
                let lg = load_gpr(code, alloc, *lhs, Gpr::R10);
                code.mov_rr(Gpr::R10, lg);
                let rg = load_gpr(code, alloc, *rhs, Gpr::R11);
                code.mov_rr(Gpr::Rcx, rg);
                match op {
                    LirAluOp::Shl => code.shl_cl(Gpr::R10),
                    LirAluOp::ShrU => code.shr_cl(Gpr::R10),
                    LirAluOp::Sar => code.sar_cl(Gpr::R10),
                    _ => unreachable!(),
                }
                store_gpr(code, alloc, *dst, Gpr::R10);
            } else {
                let lg = load_gpr(code, alloc, *lhs, Gpr::R10);
                let rg = load_gpr(code, alloc, *rhs, Gpr::R11);
                // dst が物理レジスタかつ rg と衝突しない場合は直接その物理レジスタ上で演算（ゼロ余剰ムーブ）
                let out_g = match alloc.locs[dst.0 as usize] {
                    VRegLoc::Gpr(dg) if dg != rg => {
                        code.mov_rr(dg, lg);
                        dg
                    }
                    _ => {
                        code.mov_rr(Gpr::R10, lg);
                        Gpr::R10
                    }
                };
                match op {
                    LirAluOp::Add => code.add_rr(out_g, rg),
                    LirAluOp::Sub => code.sub_rr(out_g, rg),
                    LirAluOp::Imul => code.imul_rr(out_g, rg),
                    LirAluOp::BitAnd => code.and_rr(out_g, rg),
                    LirAluOp::BitOr => code.or_rr(out_g, rg),
                    LirAluOp::BitXor => code.xor_rr(out_g, rg),
                    _ => unreachable!(),
                }
                if let Some(ovf_blk) = trap_ovf {
                    code.jcc_block(Cc::O, *ovf_blk);
                }
                store_gpr(code, alloc, *dst, out_g);
            }
        }
        LirInst::IntNeg { dst, src, trap_ovf } => {
            let sg = load_gpr(code, alloc, *src, Gpr::R10);
            let out_g = match alloc.locs[dst.0 as usize] {
                VRegLoc::Gpr(dg) => {
                    code.mov_rr(dg, sg);
                    dg
                }
                _ => {
                    code.mov_rr(Gpr::R10, sg);
                    Gpr::R10
                }
            };
            code.neg_r(out_g);
            if let Some(ovf_blk) = trap_ovf {
                code.jcc_block(Cc::O, *ovf_blk);
            }
            store_gpr(code, alloc, *dst, out_g);
        }
        LirInst::IntDivRem {
            is_rem,
            dst,
            lhs,
            rhs,
        } => {
            // rhs を先に R11 へ退避してから Rax/Rdx を設定（rhs が Rax や Rdx に割り当てられていても安全）
            let rg = load_gpr(code, alloc, *rhs, Gpr::R11);
            code.mov_rr(Gpr::R11, rg);
            let lg = load_gpr(code, alloc, *lhs, Gpr::R10);
            code.mov_rr(Gpr::Rax, lg);
            code.cqo();
            code.idiv_r(Gpr::R11);
            let res_g = if *is_rem { Gpr::Rdx } else { Gpr::Rax };
            store_gpr(code, alloc, *dst, res_g);
        }
        LirInst::IntCmpSet {
            cond,
            dst,
            lhs,
            rhs,
        } => {
            let lg = load_gpr(code, alloc, *lhs, Gpr::R10);
            let rg = load_gpr(code, alloc, *rhs, Gpr::R11);
            code.cmp_rr(lg, rg);
            let out_g = match alloc.locs[dst.0 as usize] {
                VRegLoc::Gpr(dg) => dg,
                _ => Gpr::R10,
            };
            code.setcc_u64(Cc::from_cond(*cond), out_g);
            store_gpr(code, alloc, *dst, out_g);
        }
        LirInst::FloatAlu { op, dst, lhs, rhs } => {
            // lhs を先に R10 へビット退避し、rhs を予約スクラッチ sxmm へ集約することで
            // スピルオペランドや dx == rx の全組み合わせでレジスタ上書きを完全に排除する
            let lx = load_xmm(code, alloc, *lhs, sxmm);
            code.movq_gx(Gpr::R10, lx);
            let rx = load_xmm(code, alloc, *rhs, sxmm);
            code.movsd_xx(sxmm, rx);
            match alloc.locs[dst.0 as usize] {
                VRegLoc::Xmm(dx) => {
                    code.movq_xg(dx, Gpr::R10);
                    emit_f64_op(code, *op, dx, sxmm);
                }
                VRegLoc::Spill(_) => {
                    code.movq_gx(Gpr::R11, Xmm::Xmm0);
                    code.movq_xg(Xmm::Xmm0, Gpr::R10);
                    emit_f64_op(code, *op, Xmm::Xmm0, sxmm);
                    store_xmm(code, alloc, *dst, Xmm::Xmm0);
                    code.movq_xg(Xmm::Xmm0, Gpr::R11);
                }
                VRegLoc::Gpr(_) => unreachable!(),
            }
        }
        LirInst::FloatNeg { dst, src } => {
            let sx = load_xmm(code, alloc, *src, sxmm);
            code.movq_gx(Gpr::R10, sx);
            code.mov_imm64(Gpr::R11, i64::MIN);
            code.xor_rr(Gpr::R10, Gpr::R11);
            let tx = match alloc.locs[dst.0 as usize] {
                VRegLoc::Xmm(x) => x,
                _ => sxmm,
            };
            code.movq_xg(tx, Gpr::R10);
            store_xmm(code, alloc, *dst, tx);
        }
        LirInst::FloatSqrt { dst, src } => {
            let sx = load_xmm(code, alloc, *src, sxmm);
            let tx = match alloc.locs[dst.0 as usize] {
                VRegLoc::Xmm(x) => x,
                _ => sxmm,
            };
            code.sqrtsd(tx, sx);
            store_xmm(code, alloc, *dst, tx);
        }
        LirInst::FloatIsFinite { dst, src } => {
            // ((bits >> 52) & 0x7FF) != 0x7FF
            let sx = load_xmm(code, alloc, *src, sxmm);
            code.movq_gx(Gpr::R10, sx);
            code.shr_imm(Gpr::R10, 52);
            code.mov_imm64(Gpr::R11, 0x7FF);
            code.and_rr(Gpr::R10, Gpr::R11);
            code.cmp_rr(Gpr::R10, Gpr::R11);
            let tg = match alloc.locs[dst.0 as usize] {
                VRegLoc::Gpr(g) => g,
                _ => Gpr::R10,
            };
            code.setcc_u64(Cc::Ne, tg);
            store_gpr(code, alloc, *dst, tg);
        }
        LirInst::FloatCmpSet { op, dst, lhs, rhs } => {
            let lx = load_xmm(code, alloc, *lhs, sxmm);
            code.movq_gx(Gpr::R10, lx);
            let rx = load_xmm(code, alloc, *rhs, sxmm);
            let (lx_final, rx_final) = if rx == sxmm {
                // sxmm に rhs が居る場合は Xmm0 を一時退避するか swap するより、op を反転できる!
                (None, rx)
            } else {
                (Some(lx), rx)
            };

            let out_g = match alloc.locs[dst.0 as usize] {
                VRegLoc::Gpr(dg) => dg,
                _ => Gpr::R10,
            };

            if let Some(lreg) = lx_final {
                emit_ucomisd_cmp(code, *op, out_g, lreg, rx_final);
            } else {
                // lhs ビットは R10、rhs は sxmm。Xmm0 を R11 に一時退避して比較
                code.movq_gx(Gpr::R11, Xmm::Xmm0);
                code.movq_xg(Xmm::Xmm0, Gpr::R10);
                // emit_ucomisd_cmp は R11 を一時利用するため、先に ucomisd だけ実行して Xmm0 を復元!
                let swapped = matches!(op, CmpOp::Lt | CmpOp::Le);
                if swapped {
                    code.ucomisd(sxmm, Xmm::Xmm0);
                } else {
                    code.ucomisd(Xmm::Xmm0, sxmm);
                }
                code.movq_xg(Xmm::Xmm0, Gpr::R11); // movq は EFLAGS を一切変更しない!
                emit_ucomisd_flags_to_gpr(code, *op, out_g);
            }
            store_gpr(code, alloc, *dst, out_g);
        }
        LirInst::CallSym { dst, sym, args } => {
            emit_call_args(code, func, target, alloc, args, None);
            code.call_sym(*sym);
            if let Some(d) = dst {
                match func.vreg_class(*d) {
                    RegClass::Gpr => store_gpr(code, alloc, *d, Gpr::Rax),
                    RegClass::Xmm => store_xmm(code, alloc, *d, Xmm::Xmm0),
                }
            }
        }
        LirInst::CallIndirect { dst, callee, args } => {
            emit_call_args(code, func, target, alloc, args, Some(*callee));
            code.call_reg(Gpr::R11);
            if let Some(d) = dst {
                match func.vreg_class(*d) {
                    RegClass::Gpr => store_gpr(code, alloc, *d, Gpr::Rax),
                    RegClass::Xmm => store_xmm(code, alloc, *d, Xmm::Xmm0),
                }
            }
        }
        LirInst::BrIf { cond, nz, target } => {
            let cg = load_gpr(code, alloc, *cond, Gpr::R10);
            code.test_rr(cg, cg);
            code.jcc_block(if *nz { Cc::Ne } else { Cc::E }, *target);
        }
        LirInst::BrCmp {
            cond,
            lhs,
            rhs,
            target,
        } => {
            let lg = load_gpr(code, alloc, *lhs, Gpr::R10);
            let rg = load_gpr(code, alloc, *rhs, Gpr::R11);
            code.cmp_rr(lg, rg);
            code.jcc_block(Cc::from_cond(*cond), *target);
        }
        LirInst::Jmp { target } => code.jmp_block(*target),
        LirInst::Ret { val } => {
            if let Some(v) = val {
                match func.vreg_class(*v) {
                    RegClass::Gpr => {
                        let g = load_gpr(code, alloc, *v, Gpr::Rax);
                        code.mov_rr(Gpr::Rax, g);
                    }
                    RegClass::Xmm => {
                        let x = load_xmm(code, alloc, *v, Xmm::Xmm0);
                        code.movsd_xx(Xmm::Xmm0, x);
                    }
                }
            }
            emit_epilogue(code, alloc);
        }
        LirInst::TrapUnreachable => code.ud2(),
    }
}

fn emit_f64_op(code: &mut CodeBuf, op: LirF64Op, dst: Xmm, rhs: Xmm) {
    match op {
        LirF64Op::Add => code.addsd(dst, rhs),
        LirF64Op::Sub => code.subsd(dst, rhs),
        LirF64Op::Mul => code.mulsd(dst, rhs),
        LirF64Op::Div => code.divsd(dst, rhs),
    }
}

fn emit_ucomisd_cmp(code: &mut CodeBuf, op: CmpOp, dst: Gpr, lhs: Xmm, rhs: Xmm) {
    match op {
        CmpOp::Lt | CmpOp::Le => code.ucomisd(rhs, lhs),
        _ => code.ucomisd(lhs, rhs),
    }
    emit_ucomisd_flags_to_gpr(code, op, dst);
}

fn emit_ucomisd_flags_to_gpr(code: &mut CodeBuf, op: CmpOp, dst: Gpr) {
    let tmp = if dst == Gpr::R11 { Gpr::R10 } else { Gpr::R11 };
    match op {
        CmpOp::Gt | CmpOp::Lt => code.setcc_u64(Cc::A, dst),
        CmpOp::Ge | CmpOp::Le => code.setcc_u64(Cc::Ae, dst),
        CmpOp::Eq => {
            code.setcc_u64(Cc::E, dst);
            code.setcc_u64(Cc::Np, tmp);
            code.and_rr(dst, tmp);
        }
        CmpOp::Ne => {
            code.setcc_u64(Cc::Ne, dst);
            code.setcc_u64(Cc::P, tmp);
            code.or_rr(dst, tmp);
        }
    }
}

fn emit_call_args(
    code: &mut CodeBuf,
    func: &LirFunc,
    target: TargetOs,
    alloc: &RegAllocResult,
    args: &[VReg],
    indirect_callee: Option<VReg>,
) {
    let arg_classes: Vec<RegClass> = args.iter().map(|&a| func.vreg_class(a)).collect();
    let (abi_locs, _) = target.classify_args(&arg_classes);
    let shadow = target.shadow_space_bytes() as i32;

    let mut moves = Vec::with_capacity(args.len() + 1);
    if let Some(cv) = indirect_callee {
        moves.push((
            RegClass::Gpr,
            PhysOp::Gpr(Gpr::R11),
            vreg_to_phys_op(alloc, cv),
        ));
    }
    for (&av, abi) in args.iter().zip(abi_locs) {
        let src = vreg_to_phys_op(alloc, av);
        let dst = match abi {
            AbiArgLoc::Gpr(g) => PhysOp::Gpr(g),
            AbiArgLoc::Xmm(x) => PhysOp::Xmm(x),
            AbiArgLoc::StackSlot(slot) => PhysOp::RspMem(shadow + (slot as i32) * 8),
        };
        moves.push((func.vreg_class(av), dst, src));
    }
    emit_parallel_moves(code, target, &mut moves);
}
