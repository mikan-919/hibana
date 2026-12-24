//! Rideau & Leroy (2010) 流の独立レジスタ割り当て・ABI・フレーム整合性自己検算器。
//!
//! 機械語生成の直前に全 LIR 関数（ユーザー関数・サンク・ランタイム補助関数すべて）を検査し、
//! 1. 同時生存中の異なる仮想レジスタ間の物理レジスタ／スピルスロット衝突ゼロ、
//! 2. 呼び出し・`idiv`・可変シフト跨ぎでの caller-saved / 固定レジスタ破壊ゼロ、
//! 3. callee-saved 保存リストの完全性と `call` 直前の 16 バイトスタック整合、
//! 4. 全分岐ターゲットの存在と基本ブロック終端の妥当性
//!
//! を数学的に独立検証する。

use crate::lir::{Gpr, LirAluOp, LirFunc, LirInst, RegClass, TargetOs, VReg};
use crate::regalloc::{CfgLiveness, RegAllocResult, VRegLoc, compute_liveness};
use hibana_span::{Error, R};

/// 関数 1 本の自己検算統計。
#[derive(Debug, Clone, Copy, Default)]
pub struct VerifyStats {
    pub checked_functions: usize,
    pub checked_instructions: usize,
    pub checked_live_pairs: usize,
}

/// レジスタ割り当て結果とフレーム・分岐不変条件を独立検算する。
pub fn verify_allocation(
    func: &LirFunc,
    target: TargetOs,
    alloc: &RegAllocResult,
    stats: &mut VerifyStats,
) -> R<()> {
    let n = func.vreg_classes.len();
    if alloc.locs.len() != n {
        return Err(err(
            func,
            format!("割り当て長不一致: {} != {}", alloc.locs.len(), n),
        ));
    }

    // 1. 16 バイトスタック整合とスピル／バッファ／送出領域の非重複検査
    let pushed_bytes = alloc.frame.pushed_callee_gprs * 8;
    if alloc.frame.pushed_callee_gprs as usize != alloc.used_callee_gprs.len() {
        return Err(err(func, "pushed_callee_gprs と used_callee_gprs の不一致"));
    }
    let total_below_rbp = pushed_bytes + alloc.frame.sub_rsp_bytes;
    if !total_below_rbp.is_multiple_of(16) {
        return Err(err(
            func,
            format!(
                "16 バイトスタック境界違反: rbp 下 {} bytes",
                total_below_rbp
            ),
        ));
    }
    if alloc.has_calls && target == TargetOs::WindowsX64 && alloc.frame.outgoing_bytes < 32 {
        return Err(err(func, "Win64 32 バイト shadow space 未確保"));
    }
    let min_needed_below_rbp =
        (alloc.frame.stack_buf_bottom_off as u32) + alloc.frame.outgoing_bytes;
    if total_below_rbp < min_needed_below_rbp {
        return Err(err(
            func,
            format!(
                "スタックフレーム領域重複: 確保 {} < 必要 {}",
                total_below_rbp, min_needed_below_rbp
            ),
        ));
    }

    // 2. 各 VReg のレジスタクラス適合・予約レジスタ非侵害・スピル範囲検査
    let scratch_xmm = target.scratch_xmm();
    for (vi, &loc) in alloc.locs.iter().enumerate() {
        let cls = func.vreg_classes[vi];
        match (cls, loc) {
            (RegClass::Gpr, VRegLoc::Gpr(g)) => {
                if matches!(g, Gpr::Rsp | Gpr::Rbp | Gpr::R10 | Gpr::R11) {
                    return Err(err(
                        func,
                        format!("予約 GPR {:?} が VReg({}) に割り当てられた", g, vi),
                    ));
                }
                if target.is_callee_saved_gpr(g) && !alloc.used_callee_gprs.contains(&g) {
                    return Err(err(
                        func,
                        format!("callee-saved GPR {:?} が保存リストに未登録", g),
                    ));
                }
            }
            (RegClass::Xmm, VRegLoc::Xmm(x)) => {
                if x == scratch_xmm {
                    return Err(err(
                        func,
                        format!("予約 XMM {:?} が VReg({}) に割り当てられた", x, vi),
                    ));
                }
                if target.is_callee_saved_xmm(x) && !alloc.used_callee_xmms.contains(&x) {
                    return Err(err(
                        func,
                        format!("callee-saved XMM {:?} が保存リストに未登録", x),
                    ));
                }
            }
            (_, VRegLoc::Spill(slot)) => {
                if slot >= alloc.spill_count {
                    return Err(err(
                        func,
                        format!("スピルスロット範囲外: {} >= {}", slot, alloc.spill_count),
                    ));
                }
            }
            _ => {
                return Err(err(
                    func,
                    format!(
                        "VReg({}) のレジスタクラス {:?} と {:?} が不一致",
                        vi, cls, loc
                    ),
                ));
            }
        }
    }

    // 3. 独立に再計算した CFG 生存集合による全命令衝突・ABI clobber 検算
    let lv = compute_liveness(func);

    // 入口パラメータ同士および Block 0 live_in との非衝突検査
    let mut entry_set: Vec<VReg> = func.params.clone();
    collect_live_vregs(&lv.block_live_in[0], n, &mut entry_set);
    entry_set.sort_unstable();
    entry_set.dedup();
    check_no_loc_collision(func, &alloc.locs, &entry_set, "entry", stats)?;

    let num_blocks = func.blocks.len();
    let mut live_vec = Vec::with_capacity(32);
    let mut targets = Vec::new();

    for (bi, blk) in func.blocks.iter().enumerate() {
        let first = lv.block_first_inst[bi];
        if blk.insts.is_empty() && bi + 1 == num_blocks {
            return Err(err(func, format!("末尾ブロック Block({}) が空", bi)));
        }

        for (off, inst) in blk.insts.iter().enumerate() {
            let k = first + off;
            stats.checked_instructions += 1;

            // 分岐先ブロック番号の存在検証
            targets.clear();
            inst.branch_targets(&mut targets);
            for &t in &targets {
                if (t.0 as usize) >= num_blocks {
                    return Err(err(
                        func,
                        format!("命令 #{} の分岐先 Block({}) が範囲外", k, t.0),
                    ));
                }
            }

            // (a) 命令直前 live_in 内の相互非衝突
            live_vec.clear();
            collect_live_vregs(&lv.inst_live_in[k], n, &mut live_vec);
            check_no_loc_collision(func, &alloc.locs, &live_vec, "live_in", stats)?;

            // (b) 命令直後 live_out ∪ def(k) 内の相互非衝突（dead def が生存変数を潰さないことも検証）
            live_vec.clear();
            collect_live_vregs(&lv.inst_live_out[k], n, &mut live_vec);
            if let Some(d) = inst.def()
                && !live_vec.contains(&d)
            {
                live_vec.push(d);
            }
            check_no_loc_collision(func, &alloc.locs, &live_vec, "live_out+def", stats)?;

            // (c) 命令固有のハードウェア破壊（Call / IntDivRem / 可変シフト）に対する生存保護検証
            let def_v = inst.def();
            for vi in 0..n {
                let v = VReg(vi as u32);
                if Some(v) == def_v {
                    continue;
                }
                if !CfgLiveness::is_live(&lv.inst_live_in[k], v)
                    || !CfgLiveness::is_live(&lv.inst_live_out[k], v)
                {
                    continue;
                }
                // v は命令 k の実行前後を跨いで生存している
                match inst {
                    LirInst::CallSym { .. } | LirInst::CallIndirect { .. } => {
                        match alloc.locs[vi] {
                            VRegLoc::Gpr(g) if !target.is_callee_saved_gpr(g) => {
                                return Err(err(
                                    func,
                                    format!(
                                        "命令 #{}: 呼び出しを跨いで生存する VReg({}) が volatile GPR {:?} に割り当てられた",
                                        k, vi, g
                                    ),
                                ));
                            }
                            VRegLoc::Xmm(x) if !target.is_callee_saved_xmm(x) => {
                                return Err(err(
                                    func,
                                    format!(
                                        "命令 #{}: 呼び出しを跨いで生存する VReg({}) が volatile XMM {:?} に割り当てられた",
                                        k, vi, x
                                    ),
                                ));
                            }
                            _ => {}
                        }
                    }
                    LirInst::IntDivRem { .. }
                        if matches!(alloc.locs[vi], VRegLoc::Gpr(Gpr::Rax | Gpr::Rdx)) =>
                    {
                        return Err(err(
                            func,
                            format!(
                                "命令 #{}: idiv を跨いで生存する VReg({}) が Rax/Rdx に割り当てられた",
                                k, vi
                            ),
                        ));
                    }
                    LirInst::IntAlu {
                        op: LirAluOp::Shl | LirAluOp::ShrU | LirAluOp::Sar,
                        ..
                    } if alloc.locs[vi] == VRegLoc::Gpr(Gpr::Rcx) => {
                        return Err(err(
                            func,
                            format!(
                                "命令 #{}: シフトを跨いで生存する VReg({}) が Rcx に割り当てられた",
                                k, vi
                            ),
                        ));
                    }
                    _ => {}
                }
            }
        }
    }

    stats.checked_functions += 1;
    Ok(())
}

fn collect_live_vregs(bits: &[u64], n: usize, out: &mut Vec<VReg>) {
    for (w, &word) in bits.iter().enumerate() {
        let mut b = word;
        while b != 0 {
            let tz = b.trailing_zeros() as usize;
            let vi = w * 64 + tz;
            if vi < n {
                out.push(VReg(vi as u32));
            }
            b &= b - 1;
        }
    }
}

fn check_no_loc_collision(
    func: &LirFunc,
    locs: &[VRegLoc],
    vregs: &[VReg],
    phase: &str,
    stats: &mut VerifyStats,
) -> R<()> {
    let mut gpr_seen = 0u16;
    let mut xmm_seen = 0u16;
    for (i, &v) in vregs.iter().enumerate() {
        let loc = locs[v.0 as usize];
        match loc {
            VRegLoc::Gpr(g) => {
                let bit = 1u16 << g.hw();
                if (gpr_seen & bit) != 0 {
                    return Err(err(
                        func,
                        format!("{phase}: 物理 GPR {:?} が同時生存 VReg で衝突", g),
                    ));
                }
                gpr_seen |= bit;
            }
            VRegLoc::Xmm(x) => {
                let bit = 1u16 << x.hw();
                if (xmm_seen & bit) != 0 {
                    return Err(err(
                        func,
                        format!("{phase}: 物理 XMM {:?} が同時生存 VReg で衝突", x),
                    ));
                }
                xmm_seen |= bit;
            }
            VRegLoc::Spill(s) => {
                for &other in &vregs[..i] {
                    if locs[other.0 as usize] == VRegLoc::Spill(s) {
                        return Err(err(
                            func,
                            format!("{phase}: スピルスロット {} が同時生存 VReg で衝突", s),
                        ));
                    }
                }
            }
        }
        stats.checked_live_pairs += i;
    }
    Ok(())
}

fn err(func: &LirFunc, detail: impl AsRef<str>) -> Error {
    Error::new(format!(
        "ネイティブ自己検算失敗 (関数 `{}`): {}",
        func.name,
        detail.as_ref()
    ))
}
