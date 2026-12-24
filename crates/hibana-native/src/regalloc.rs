//! Poletto & Sarkar (1999) 1-Pass Linear Scan レジスタ割り当て器。
//!
//! - CFG 上の後向きデータフロー生存解析で厳密な生存ビット集合を求め、
//!   命令番号 `2*k`（use 位相）・`2*k + 1`（def / clobber 位相）に基づく生存区間を構築する。
//! - 関数呼び出しを跨ぐ区間は ABI の callee-saved レジスタのみ（枯渇時は最遠終端スピル）を割り当て、
//!   呼び出し前後の caller-save 退避トラフィックをゼロにする。

use crate::lir::{BlockId, Gpr, LirAluOp, LirFunc, LirInst, RegClass, TargetOs, VReg, Xmm};

/// 仮想レジスタの物理割り当て結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VRegLoc {
    Gpr(Gpr),
    Xmm(Xmm),
    /// スタックフレーム内の 8 バイトスピルスロット番号 `0..spill_count`。
    Spill(u32),
}

/// 16 バイト境界整合済みの関数スタックフレームレイアウト（`rbp` 基準）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameLayout {
    /// `push rbp` 後に `push` される callee-saved GPR 数。
    pub pushed_callee_gprs: u32,
    /// `push` 群の直後に `sub rsp, sub_rsp_bytes` するバイト数。
    /// `(16 + pushed_callee_gprs * 8 + sub_rsp_bytes) % 16 == 0` を常に満たす。
    pub sub_rsp_bytes: u32,
    /// Win64 callee-saved XMM 保存領域の先頭 `[rbp - xmm_save_top_off]`（1 スロット 16B）。
    pub xmm_save_top_off: i32,
    /// スピルスロット `s` のアドレスは `[rbp - spill_base_off - 8 * s]`。
    pub spill_base_off: i32,
    /// 関数固有スタックバッファの先頭（最下位アドレス）は `[rbp - stack_buf_bottom_off]`。
    pub stack_buf_bottom_off: i32,
    /// 呼び出し用領域（`[rsp + 0 .. rsp + outgoing_bytes]`）のバイト数。
    pub outgoing_bytes: u32,
}

impl FrameLayout {
    /// スピルスロット `slot` の `rbp` 相対負変位（`[rbp + disp]`）。
    pub fn spill_rbp_disp(&self, slot: u32) -> i32 {
        -(self.spill_base_off + (slot as i32) * 8)
    }

    /// スタックバッファ内オフセット `off` の `rbp` 相対変位（`[rbp + disp]`）。
    pub fn stack_buf_rbp_disp(&self, off: u32) -> i32 {
        -self.stack_buf_bottom_off + (off as i32)
    }
}

/// 関数 1 本に対するレジスタ割り当て結果。
#[derive(Debug, Clone)]
pub struct RegAllocResult {
    pub locs: Vec<VRegLoc>,
    pub used_callee_gprs: Vec<Gpr>,
    pub used_callee_xmms: Vec<Xmm>,
    pub spill_count: u32,
    pub max_call_stack_args: u32,
    pub has_calls: bool,
    pub frame: FrameLayout,
}

/// CFG ブロックごとの命令平坦化インデックスと後向き生存ビット集合。
pub(crate) struct CfgLiveness {
    pub num_vregs: usize,
    pub words_per_set: usize,
    /// 各ブロックの先頭命令番号（`1` 始まり。`0` は関数入口パラメータ定義用）。
    pub block_first_inst: Vec<usize>,
    /// 命令 `k` (`1..=total_insts`) の直前・直後の生存ビット集合。
    pub inst_live_in: Vec<Vec<u64>>,
    pub inst_live_out: Vec<Vec<u64>>,
    pub block_live_in: Vec<Vec<u64>>,
}

impl CfgLiveness {
    pub fn is_live(bits: &[u64], v: VReg) -> bool {
        let idx = v.0 as usize;
        (bits[idx >> 6] >> (idx & 63)) & 1 != 0
    }

    fn set_bit(bits: &mut [u64], v: VReg) {
        let idx = v.0 as usize;
        bits[idx >> 6] |= 1u64 << (idx & 63);
    }

    fn clear_bit(bits: &mut [u64], v: VReg) {
        let idx = v.0 as usize;
        bits[idx >> 6] &= !(1u64 << (idx & 63));
    }
}

/// CFG と命令単位の後向き生存集合を不動点反復で厳密計算する。
pub(crate) fn compute_liveness(func: &LirFunc) -> CfgLiveness {
    let num_blocks = func.blocks.len();
    let num_vregs = func.vreg_classes.len();
    let words = num_vregs.div_ceil(64).max(1);

    let mut block_first_inst = Vec::with_capacity(num_blocks);
    let mut succs = vec![Vec::new(); num_blocks];
    let mut cur_inst = 1usize;

    for (bi, blk) in func.blocks.iter().enumerate() {
        block_first_inst.push(cur_inst);
        cur_inst += blk.insts.len();

        let mut targets = Vec::new();
        for inst in &blk.insts {
            inst.branch_targets(&mut targets);
        }
        let falls_through = blk
            .insts
            .last()
            .map(|last| !last.is_terminator())
            .unwrap_or(true);
        if falls_through && bi + 1 < num_blocks {
            targets.push(BlockId((bi + 1) as u32));
        }
        targets.sort_unstable();
        targets.dedup();
        succs[bi] = targets;
    }
    let total_insts = cur_inst - 1;

    // ブロック単位の upward-exposed uses (`ue_use`) と `def_kill` を前計算
    let mut ue_use = vec![vec![0u64; words]; num_blocks];
    let mut def_kill = vec![vec![0u64; words]; num_blocks];
    let mut use_scratch = Vec::with_capacity(8);

    for (bi, blk) in func.blocks.iter().enumerate() {
        for inst in &blk.insts {
            use_scratch.clear();
            inst.collect_uses(&mut use_scratch);
            for &u in &use_scratch {
                if !CfgLiveness::is_live(&def_kill[bi], u) {
                    CfgLiveness::set_bit(&mut ue_use[bi], u);
                }
            }
            if let Some(d) = inst.def() {
                CfgLiveness::set_bit(&mut def_kill[bi], d);
            }
        }
    }

    let mut block_live_in = ue_use.clone();
    let mut block_live_out = vec![vec![0u64; words]; num_blocks];

    let mut changed = true;
    while changed {
        changed = false;
        for bi in (0..num_blocks).rev() {
            for &succ in &succs[bi] {
                let si = succ.0 as usize;
                if si < num_blocks {
                    for w in 0..words {
                        block_live_out[bi][w] |= block_live_in[si][w];
                    }
                }
            }
            for w in 0..words {
                let new_in = ue_use[bi][w] | (block_live_out[bi][w] & !def_kill[bi][w]);
                if new_in != block_live_in[bi][w] {
                    block_live_in[bi][w] = new_in;
                    changed = true;
                }
            }
        }
    }

    // 命令単位の live_in / live_out を逆順スイープで確定
    let mut inst_live_in = vec![vec![0u64; words]; total_insts + 1];
    let mut inst_live_out = vec![vec![0u64; words]; total_insts + 1];

    for (bi, blk) in func.blocks.iter().enumerate() {
        let first = block_first_inst[bi];
        let mut live = block_live_out[bi].clone();
        for (offset, inst) in blk.insts.iter().enumerate().rev() {
            let k = first + offset;
            // 命令途中の例外分岐 (`trap_ovf`, `BrIf`, `BrCmp`) 先の live_in も直後生存に含める
            let mut mid_targets = Vec::new();
            inst.branch_targets(&mut mid_targets);
            for t in mid_targets {
                let ti = t.0 as usize;
                if ti < num_blocks {
                    for w in 0..words {
                        live[w] |= block_live_in[ti][w];
                    }
                }
            }
            inst_live_out[k].clone_from(&live);

            if let Some(d) = inst.def() {
                CfgLiveness::clear_bit(&mut live, d);
            }
            use_scratch.clear();
            inst.collect_uses(&mut use_scratch);
            for &u in &use_scratch {
                CfgLiveness::set_bit(&mut live, u);
            }
            inst_live_in[k].clone_from(&live);
        }
    }

    CfgLiveness {
        num_vregs,
        words_per_set: words,
        block_first_inst,
        inst_live_in,
        inst_live_out,
        block_live_in,
    }
}

#[derive(Debug, Clone)]
struct LiveInterval {
    vreg: VReg,
    cls: RegClass,
    start: u32,
    end: u32,
    crosses_call: bool,
    forbidden_gprs: u16,
}

#[derive(Debug, Clone, Copy)]
struct ActiveItem {
    vreg: VReg,
    cls: RegClass,
    end: u32,
    hw: u8,
}

/// Poletto & Sarkar 1-Pass Linear Scan で全仮想レジスタを物理レジスタまたはスピルスロットへ割り当てる。
pub fn allocate_registers(func: &LirFunc, target: TargetOs) -> RegAllocResult {
    let lv = compute_liveness(func);
    let n = lv.num_vregs;

    let mut starts = vec![u32::MAX; n];
    let mut ends = vec![0u32; n];

    let mut touch = |v: VReg, pt: u32| {
        let i = v.0 as usize;
        if pt < starts[i] {
            starts[i] = pt;
        }
        if pt > ends[i] {
            ends[i] = pt;
        }
    };

    // 関数パラメータは入口点 1 で定義される
    for &p in &func.params {
        touch(p, 1);
    }
    for vi in 0..n {
        if CfgLiveness::is_live(&lv.block_live_in[0], VReg(vi as u32)) {
            touch(VReg(vi as u32), 1);
        }
    }

    let mut call_points = Vec::new();
    let mut idiv_points = Vec::new();
    let mut shift_points = Vec::new();
    let mut has_calls = false;
    let mut max_call_stack_args = 0u32;
    let mut uses_buf = Vec::with_capacity(8);

    for (bi, blk) in func.blocks.iter().enumerate() {
        let first = lv.block_first_inst[bi];
        for (off, inst) in blk.insts.iter().enumerate() {
            let k = first + off;
            let use_pt = (2 * k) as u32;
            let def_pt = (2 * k + 1) as u32;

            for w in 0..lv.words_per_set {
                let mut bits_in = lv.inst_live_in[k][w];
                while bits_in != 0 {
                    let tz = bits_in.trailing_zeros() as usize;
                    let vi = w * 64 + tz;
                    if vi < n {
                        touch(VReg(vi as u32), use_pt);
                    }
                    bits_in &= bits_in - 1;
                }
                let mut bits_out = lv.inst_live_out[k][w];
                while bits_out != 0 {
                    let tz = bits_out.trailing_zeros() as usize;
                    let vi = w * 64 + tz;
                    if vi < n {
                        touch(VReg(vi as u32), def_pt);
                    }
                    bits_out &= bits_out - 1;
                }
            }

            uses_buf.clear();
            inst.collect_uses(&mut uses_buf);
            for &u in &uses_buf {
                touch(u, use_pt);
            }
            if let Some(d) = inst.def() {
                touch(d, def_pt);
            }

            match inst {
                LirInst::CallSym { args, .. } | LirInst::CallIndirect { args, .. } => {
                    has_calls = true;
                    call_points.push(use_pt);
                    let arg_classes: Vec<RegClass> =
                        args.iter().map(|&a| func.vreg_class(a)).collect();
                    let (_, stk) = target.classify_args(&arg_classes);
                    if stk > max_call_stack_args {
                        max_call_stack_args = stk;
                    }
                }
                LirInst::IntDivRem { .. } => idiv_points.push(use_pt),
                LirInst::IntAlu {
                    op: LirAluOp::Shl | LirAluOp::ShrU | LirAluOp::Sar,
                    ..
                } => shift_points.push(use_pt),
                _ => {}
            }
        }
    }

    let mut intervals = Vec::with_capacity(n);
    for vi in 0..n {
        let v = VReg(vi as u32);
        let cls = func.vreg_class(v);
        if starts[vi] == u32::MAX {
            // 完全未使用 VReg にもダミー点 0 を与えて妥当な割り当てを持たせる
            starts[vi] = 0;
            ends[vi] = 0;
        }
        let s = starts[vi];
        let e = ends[vi];

        // use_pt <= p かつ p + 1 <= e なら命令 k を真に跨いでいる
        let crosses_at = |pts: &[u32]| -> bool {
            let idx = pts.partition_point(|&p| p < s);
            idx < pts.len() && pts[idx] < e
        };

        let crosses_call = crosses_at(&call_points);
        let mut forbidden_gprs = 0u16;
        if cls == RegClass::Gpr {
            if crosses_at(&idiv_points) {
                forbidden_gprs |= (1u16 << Gpr::Rax.hw()) | (1u16 << Gpr::Rdx.hw());
            }
            if crosses_at(&shift_points) {
                forbidden_gprs |= 1u16 << Gpr::Rcx.hw();
            }
        }

        intervals.push(LiveInterval {
            vreg: v,
            cls,
            start: s,
            end: e,
            crosses_call,
            forbidden_gprs,
        });
    }

    intervals.sort_by_key(|iv| (iv.start, iv.vreg.0));

    let gpr_pool = target.allocatable_gprs();
    let xmm_pool = target.allocatable_xmms();

    let mut all_gpr_mask = 0u16;
    let mut callee_gpr_mask = 0u16;
    for &g in gpr_pool {
        all_gpr_mask |= 1u16 << g.hw();
        if target.is_callee_saved_gpr(g) {
            callee_gpr_mask |= 1u16 << g.hw();
        }
    }

    let mut all_xmm_mask = 0u16;
    let mut callee_xmm_mask = 0u16;
    for &x in xmm_pool {
        all_xmm_mask |= 1u16 << x.hw();
        if target.is_callee_saved_xmm(x) {
            callee_xmm_mask |= 1u16 << x.hw();
        }
    }

    let mut locs = vec![VRegLoc::Spill(0); n];
    let mut active: Vec<ActiveItem> = Vec::with_capacity(28);
    let mut spill_count = 0u32;
    let mut used_gpr_bits = 0u16;
    let mut used_xmm_bits = 0u16;

    for iv in &intervals {
        // ExpireOldIntervals
        active.retain(|item| item.end >= iv.start);

        let mut busy_mask = 0u16;
        for item in &active {
            if item.cls == iv.cls {
                busy_mask |= 1u16 << item.hw;
            }
        }

        let allowed_mask = match iv.cls {
            RegClass::Gpr => {
                let base = if iv.crosses_call {
                    callee_gpr_mask
                } else {
                    all_gpr_mask
                };
                base & !iv.forbidden_gprs
            }
            RegClass::Xmm => {
                if iv.crosses_call {
                    callee_xmm_mask
                } else {
                    all_xmm_mask
                }
            }
        };

        let avail_mask = allowed_mask & !busy_mask;
        let chosen_hw = match iv.cls {
            RegClass::Gpr => gpr_pool
                .iter()
                .copied()
                .find(|g| (avail_mask >> g.hw()) & 1 != 0)
                .map(Gpr::hw),
            RegClass::Xmm => xmm_pool
                .iter()
                .copied()
                .find(|x| (avail_mask >> x.hw()) & 1 != 0)
                .map(Xmm::hw),
        };

        if let Some(hw) = chosen_hw {
            assign_phys(
                &mut locs,
                iv.vreg,
                iv.cls,
                hw,
                &mut used_gpr_bits,
                &mut used_xmm_bits,
            );
            active.push(ActiveItem {
                vreg: iv.vreg,
                cls: iv.cls,
                end: iv.end,
                hw,
            });
        } else {
            // SpillAtInterval: allowed_mask 内のレジスタを持つ active のうち最遠終端を探す
            let mut best_idx: Option<usize> = None;
            for (idx, item) in active.iter().enumerate() {
                if item.cls == iv.cls
                    && ((allowed_mask >> item.hw) & 1 != 0)
                    && best_idx.is_none_or(|bi| item.end > active[bi].end)
                {
                    best_idx = Some(idx);
                }
            }
            if let Some(bi) = best_idx
                && active[bi].end > iv.end
            {
                let stolen_hw = active[bi].hw;
                let evicted_vreg = active[bi].vreg;
                locs[evicted_vreg.0 as usize] = VRegLoc::Spill(spill_count);
                spill_count += 1;
                active.swap_remove(bi);

                assign_phys(
                    &mut locs,
                    iv.vreg,
                    iv.cls,
                    stolen_hw,
                    &mut used_gpr_bits,
                    &mut used_xmm_bits,
                );
                active.push(ActiveItem {
                    vreg: iv.vreg,
                    cls: iv.cls,
                    end: iv.end,
                    hw: stolen_hw,
                });
            } else {
                locs[iv.vreg.0 as usize] = VRegLoc::Spill(spill_count);
                spill_count += 1;
            }
        }
    }

    let mut used_callee_gprs = Vec::new();
    for &g in gpr_pool {
        if target.is_callee_saved_gpr(g) && ((used_gpr_bits >> g.hw()) & 1 != 0) {
            used_callee_gprs.push(g);
        }
    }
    let mut used_callee_xmms = Vec::new();
    for &x in xmm_pool {
        if target.is_callee_saved_xmm(x) && ((used_xmm_bits >> x.hw()) & 1 != 0) {
            used_callee_xmms.push(x);
        }
    }

    let frame = compute_frame_layout(
        target,
        used_callee_gprs.len() as u32,
        used_callee_xmms.len() as u32,
        spill_count,
        func.stack_buf_bytes,
        has_calls,
        max_call_stack_args,
    );

    RegAllocResult {
        locs,
        used_callee_gprs,
        used_callee_xmms,
        spill_count,
        max_call_stack_args,
        has_calls,
        frame,
    }
}

fn assign_phys(
    locs: &mut [VRegLoc],
    vreg: VReg,
    cls: RegClass,
    hw: u8,
    used_gpr_bits: &mut u16,
    used_xmm_bits: &mut u16,
) {
    match cls {
        RegClass::Gpr => {
            *used_gpr_bits |= 1u16 << hw;
            locs[vreg.0 as usize] = VRegLoc::Gpr(Gpr::from_hw(hw));
        }
        RegClass::Xmm => {
            *used_xmm_bits |= 1u16 << hw;
            locs[vreg.0 as usize] = VRegLoc::Xmm(Xmm::from_hw(hw));
        }
    }
}

fn align_up(v: u32, align: u32) -> u32 {
    (v + align - 1) & !(align - 1)
}

fn compute_frame_layout(
    target: TargetOs,
    pushed_callee_gprs: u32,
    saved_callee_xmms: u32,
    spill_count: u32,
    stack_buf_bytes: u32,
    has_calls: bool,
    max_call_stack_args: u32,
) -> FrameLayout {
    let pushed_bytes = pushed_callee_gprs * 8;
    // XMM 保存領域は 16B アライン
    let xmm_top = if saved_callee_xmms > 0 {
        align_up(pushed_bytes, 16)
    } else {
        pushed_bytes
    };
    let after_xmm = xmm_top + saved_callee_xmms * 16;

    // スピル領域（各 8B）: スロット 0 は `[rbp - (after_xmm + 8)]`
    let spill_base_off = (after_xmm + 8) as i32;
    let after_spills = after_xmm + spill_count * 8;

    // 関数固有スタックバッファ（8B アライン）
    let buf_bytes = align_up(stack_buf_bytes, 8);
    let stack_buf_bottom = after_spills + buf_bytes;

    // 呼び出し送出領域（Win64 shadow 32B + stack args）
    let outgoing_bytes = if has_calls {
        target.shadow_space_bytes() + max_call_stack_args * 8
    } else {
        0
    };

    // rbp は 16B アライン済みなので、rbp からの総フレーム長を 16 の倍数に切り上げる
    let total_below_rbp = align_up(stack_buf_bottom + outgoing_bytes, 16);
    let sub_rsp_bytes = total_below_rbp - pushed_bytes;

    FrameLayout {
        pushed_callee_gprs,
        sub_rsp_bytes,
        xmm_save_top_off: (xmm_top + 16) as i32,
        spill_base_off,
        stack_buf_bottom_off: stack_buf_bottom as i32,
        outgoing_bytes,
    }
}
