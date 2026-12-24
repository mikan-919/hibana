//! `LirFunc` を簡潔に構築するビルダ補助（ランタイム補助関数および Core IR ロワリング共通）。
//!
//! `RefCell` / `Cell` による内部可変性（`&self` メソッド）を採用することで、
//! `b.load(b.add(base, off), 0, MemWidth::U64)` のようなネストした左→右の評価順序を
//! 一時変数なしで自然に記述できる。

use crate::lir::{
    BlockId, Cond, GlobalSlot, LirAluOp, LirF64Op, LirFunc, LirInst, MemWidth, RegClass, SymId,
    VReg,
};
use hibana_core::CmpOp;
use std::cell::{Cell, RefCell};

pub struct LirBuilder {
    func: RefCell<LirFunc>,
    cur: Cell<BlockId>,
}

impl LirBuilder {
    pub fn new(sym: SymId, name: impl Into<String>, ret_class: Option<RegClass>) -> Self {
        Self {
            func: RefCell::new(LirFunc::new(sym, name, ret_class)),
            cur: Cell::new(BlockId(0)),
        }
    }

    pub fn set_stack_buf_bytes(&self, bytes: u32) {
        self.func.borrow_mut().stack_buf_bytes = bytes;
    }

    pub fn new_vreg(&self, cls: RegClass) -> VReg {
        self.func.borrow_mut().new_vreg(cls)
    }

    pub fn param(&self, cls: RegClass) -> VReg {
        self.func.borrow_mut().add_param(cls)
    }

    pub fn gpr(&self) -> VReg {
        self.new_vreg(RegClass::Gpr)
    }

    pub fn xmm(&self) -> VReg {
        self.new_vreg(RegClass::Xmm)
    }

    pub fn new_block(&self) -> BlockId {
        self.func.borrow_mut().new_block()
    }

    pub fn switch_to(&self, blk: BlockId) {
        self.cur.set(blk);
    }

    pub fn is_terminated(&self) -> bool {
        let f = self.func.borrow();
        f.blocks[self.cur.get().0 as usize]
            .insts
            .last()
            .is_some_and(LirInst::is_terminator)
    }

    pub fn emit(&self, inst: LirInst) {
        let mut f = self.func.borrow_mut();
        let blk = &mut f.blocks[self.cur.get().0 as usize];
        if !blk.insts.last().is_some_and(LirInst::is_terminator) {
            blk.insts.push(inst);
        }
    }

    pub fn iconst(&self, imm: i64) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::MovImm { dst: d, imm });
        d
    }

    pub fn fconst(&self, val: f64) -> VReg {
        let d = self.xmm();
        self.emit(LirInst::MovF64Bits {
            dst: d,
            bits: val.to_bits(),
        });
        d
    }

    pub fn mov(&self, dst: VReg, src: VReg) {
        self.emit(LirInst::Mov { dst, src });
    }

    pub fn rodata_addr(&self, off: u32) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::LeaRodata { dst: d, off });
        d
    }

    pub fn sym_addr(&self, sym: SymId) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::LeaSym { dst: d, sym });
        d
    }

    pub fn stack_addr(&self, off: u32) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::StackAddr { dst: d, off });
        d
    }

    pub fn gload(&self, slot: GlobalSlot) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::GlobalLoad { dst: d, slot });
        d
    }

    pub fn gstore(&self, slot: GlobalSlot, src: VReg) {
        self.emit(LirInst::GlobalStore { slot, src });
    }

    pub fn load(&self, base: VReg, disp: i32, width: MemWidth) -> VReg {
        let cls = match width {
            MemWidth::F64 => RegClass::Xmm,
            _ => RegClass::Gpr,
        };
        let d = self.new_vreg(cls);
        self.emit(LirInst::Load {
            dst: d,
            base,
            disp,
            width,
        });
        d
    }

    pub fn store(&self, base: VReg, disp: i32, src: VReg, width: MemWidth) {
        self.emit(LirInst::Store {
            base,
            disp,
            src,
            width,
        });
    }

    pub fn alu(&self, op: LirAluOp, lhs: VReg, rhs: VReg) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::IntAlu {
            op,
            dst: d,
            lhs,
            rhs,
            trap_ovf: None,
        });
        d
    }

    pub fn alu_ovf(&self, op: LirAluOp, lhs: VReg, rhs: VReg, ovf: Option<BlockId>) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::IntAlu {
            op,
            dst: d,
            lhs,
            rhs,
            trap_ovf: ovf,
        });
        d
    }

    pub fn add(&self, lhs: VReg, rhs: VReg) -> VReg {
        self.alu(LirAluOp::Add, lhs, rhs)
    }

    pub fn add_imm(&self, lhs: VReg, imm: i64) -> VReg {
        let c = self.iconst(imm);
        self.add(lhs, c)
    }

    pub fn sub(&self, lhs: VReg, rhs: VReg) -> VReg {
        self.alu(LirAluOp::Sub, lhs, rhs)
    }

    pub fn mul(&self, lhs: VReg, rhs: VReg) -> VReg {
        self.alu(LirAluOp::Imul, lhs, rhs)
    }

    pub fn mul_imm(&self, lhs: VReg, imm: i64) -> VReg {
        let c = self.iconst(imm);
        self.mul(lhs, c)
    }

    pub fn sdiv(&self, lhs: VReg, rhs: VReg) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::IntDivRem {
            is_rem: false,
            dst: d,
            lhs,
            rhs,
        });
        d
    }

    pub fn srem(&self, lhs: VReg, rhs: VReg) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::IntDivRem {
            is_rem: true,
            dst: d,
            lhs,
            rhs,
        });
        d
    }

    pub fn icmp(&self, cond: Cond, lhs: VReg, rhs: VReg) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::IntCmpSet {
            cond,
            dst: d,
            lhs,
            rhs,
        });
        d
    }

    pub fn falu(&self, op: LirF64Op, lhs: VReg, rhs: VReg) -> VReg {
        let d = self.xmm();
        self.emit(LirInst::FloatAlu {
            op,
            dst: d,
            lhs,
            rhs,
        });
        d
    }

    pub fn fcmp(&self, op: CmpOp, lhs: VReg, rhs: VReg) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::FloatCmpSet {
            op,
            dst: d,
            lhs,
            rhs,
        });
        d
    }

    pub fn call_void(&self, sym: SymId, args: Vec<VReg>) {
        self.emit(LirInst::CallSym {
            dst: None,
            sym,
            args,
        });
    }

    pub fn call_gpr(&self, sym: SymId, args: Vec<VReg>) -> VReg {
        let d = self.gpr();
        self.emit(LirInst::CallSym {
            dst: Some(d),
            sym,
            args,
        });
        d
    }

    pub fn call_xmm(&self, sym: SymId, args: Vec<VReg>) -> VReg {
        let d = self.xmm();
        self.emit(LirInst::CallSym {
            dst: Some(d),
            sym,
            args,
        });
        d
    }

    pub fn br_if(&self, cond: VReg, nz: bool, target: BlockId) {
        self.emit(LirInst::BrIf { cond, nz, target });
    }

    pub fn br_cmp(&self, cond: Cond, lhs: VReg, rhs: VReg, target: BlockId) {
        self.emit(LirInst::BrCmp {
            cond,
            lhs,
            rhs,
            target,
        });
    }

    pub fn jmp(&self, target: BlockId) {
        self.emit(LirInst::Jmp { target });
    }

    pub fn ret(&self, val: Option<VReg>) {
        self.emit(LirInst::Ret { val });
    }

    pub fn finish(self) -> LirFunc {
        self.func.into_inner()
    }
}
