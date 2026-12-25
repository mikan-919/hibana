//! x86-64 ネイティブバックエンド用フラット仮想レジスタ LIR（Low-level IR）と ABI 定義。

use hibana_core::CmpOp;

/// 出力対象のネイティブ OS / バイナリ形式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetOs {
    /// Linux x86-64 静的 ELF64 (`ET_EXEC`, System V AMD64 ABI)。
    LinuxX64,
    /// Windows x86-64 スタンドアロン PE32+ (`.exe`, Microsoft x64 Calling Convention)。
    WindowsX64,
}

impl TargetOs {
    /// ホスト環境に適合する既定ターゲットを返す。
    pub fn host() -> Self {
        if cfg!(target_os = "windows") {
            Self::WindowsX64
        } else {
            Self::LinuxX64
        }
    }

    /// 呼び出し側が確保すべきシャドウスペース（Win64 は 32 バイト、SysV は 0）。
    pub fn shadow_space_bytes(self) -> u32 {
        match self {
            Self::LinuxX64 => 0,
            Self::WindowsX64 => 32,
        }
    }

    /// 汎用物理レジスタが callee-saved（不揮発）か。
    pub fn is_callee_saved_gpr(self, g: Gpr) -> bool {
        match self {
            Self::LinuxX64 => matches!(
                g,
                Gpr::Rbx | Gpr::Rbp | Gpr::R12 | Gpr::R13 | Gpr::R14 | Gpr::R15
            ),
            Self::WindowsX64 => matches!(
                g,
                Gpr::Rbx
                    | Gpr::Rbp
                    | Gpr::Rdi
                    | Gpr::Rsi
                    | Gpr::R12
                    | Gpr::R13
                    | Gpr::R14
                    | Gpr::R15
            ),
        }
    }

    /// XMM 物理レジスタが callee-saved（不揮発）か。
    pub fn is_callee_saved_xmm(self, x: Xmm) -> bool {
        match self {
            Self::LinuxX64 => false,
            Self::WindowsX64 => x.hw() >= 6,
        }
    }

    /// Linear Scan が割り当て可能な GPR 一覧（`rsp`, `rbp`, およびスクラッチ `r10`, `r11` を除く 12 本）。
    pub fn allocatable_gprs(self) -> &'static [Gpr] {
        match self {
            Self::LinuxX64 => &[
                // caller-saved 先頭優先（リーフ関数の保存コスト 0）
                Gpr::Rax,
                Gpr::Rcx,
                Gpr::Rdx,
                Gpr::Rsi,
                Gpr::Rdi,
                Gpr::R8,
                Gpr::R9,
                // callee-saved
                Gpr::Rbx,
                Gpr::R12,
                Gpr::R13,
                Gpr::R14,
                Gpr::R15,
            ],
            Self::WindowsX64 => &[
                // caller-saved
                Gpr::Rax,
                Gpr::Rcx,
                Gpr::Rdx,
                Gpr::R8,
                Gpr::R9,
                // callee-saved
                Gpr::Rbx,
                Gpr::Rdi,
                Gpr::Rsi,
                Gpr::R12,
                Gpr::R13,
                Gpr::R14,
                Gpr::R15,
            ],
        }
    }

    /// Linear Scan が割り当て可能な XMM 一覧（スクラッチ XMM 1 本を除く 15 本）。
    pub fn allocatable_xmms(self) -> &'static [Xmm] {
        match self {
            Self::LinuxX64 => &[
                Xmm::Xmm0,
                Xmm::Xmm1,
                Xmm::Xmm2,
                Xmm::Xmm3,
                Xmm::Xmm4,
                Xmm::Xmm5,
                Xmm::Xmm6,
                Xmm::Xmm7,
                Xmm::Xmm8,
                Xmm::Xmm9,
                Xmm::Xmm10,
                Xmm::Xmm11,
                Xmm::Xmm12,
                Xmm::Xmm13,
                Xmm::Xmm14,
            ],
            Self::WindowsX64 => &[
                // caller-saved (Xmm5 はスクラッチ予約)
                Xmm::Xmm0,
                Xmm::Xmm1,
                Xmm::Xmm2,
                Xmm::Xmm3,
                Xmm::Xmm4,
                // callee-saved
                Xmm::Xmm6,
                Xmm::Xmm7,
                Xmm::Xmm8,
                Xmm::Xmm9,
                Xmm::Xmm10,
                Xmm::Xmm11,
                Xmm::Xmm12,
                Xmm::Xmm13,
                Xmm::Xmm14,
                Xmm::Xmm15,
            ],
        }
    }

    /// スクラッチ用 XMM レジスタ（どちらの ABI でも volatile かつ引数レジスタ外）。
    pub fn scratch_xmm(self) -> Xmm {
        match self {
            Self::LinuxX64 => Xmm::Xmm15,
            Self::WindowsX64 => Xmm::Xmm5,
        }
    }

    /// 引数列の ABI 受け渡し位置を計算する。戻り値は `(各引数の ABI 位置, 必要スタック引数スロット数)`。
    pub fn classify_args(self, classes: &[RegClass]) -> (Vec<AbiArgLoc>, u32) {
        let mut out = Vec::with_capacity(classes.len());
        let mut stack_slots = 0u32;
        match self {
            Self::LinuxX64 => {
                const GPRS: [Gpr; 6] = [Gpr::Rdi, Gpr::Rsi, Gpr::Rdx, Gpr::Rcx, Gpr::R8, Gpr::R9];
                const XMMS: [Xmm; 8] = [
                    Xmm::Xmm0,
                    Xmm::Xmm1,
                    Xmm::Xmm2,
                    Xmm::Xmm3,
                    Xmm::Xmm4,
                    Xmm::Xmm5,
                    Xmm::Xmm6,
                    Xmm::Xmm7,
                ];
                let mut gi = 0usize;
                let mut xi = 0usize;
                for &cls in classes {
                    match cls {
                        RegClass::Gpr => {
                            if gi < GPRS.len() {
                                out.push(AbiArgLoc::Gpr(GPRS[gi]));
                                gi += 1;
                            } else {
                                out.push(AbiArgLoc::StackSlot(stack_slots));
                                stack_slots += 1;
                            }
                        }
                        RegClass::Xmm => {
                            if xi < XMMS.len() {
                                out.push(AbiArgLoc::Xmm(XMMS[xi]));
                                xi += 1;
                            } else {
                                out.push(AbiArgLoc::StackSlot(stack_slots));
                                stack_slots += 1;
                            }
                        }
                    }
                }
            }
            Self::WindowsX64 => {
                const GPRS: [Gpr; 4] = [Gpr::Rcx, Gpr::Rdx, Gpr::R8, Gpr::R9];
                const XMMS: [Xmm; 4] = [Xmm::Xmm0, Xmm::Xmm1, Xmm::Xmm2, Xmm::Xmm3];
                for (i, &cls) in classes.iter().enumerate() {
                    if i < 4 {
                        match cls {
                            RegClass::Gpr => out.push(AbiArgLoc::Gpr(GPRS[i])),
                            RegClass::Xmm => out.push(AbiArgLoc::Xmm(XMMS[i])),
                        }
                    } else {
                        let slot = (i - 4) as u32;
                        out.push(AbiArgLoc::StackSlot(slot));
                        stack_slots = slot + 1;
                    }
                }
            }
        }
        (out, stack_slots)
    }
}

/// 関数引数の ABI 上の受け渡し場所。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiArgLoc {
    Gpr(Gpr),
    Xmm(Xmm),
    /// 呼び出し側 `[rsp + shadow + 8 * slot]`、被呼び出し側 `[rbp + 16 + shadow + 8 * slot]`。
    StackSlot(u32),
}

/// x86-64 汎用レジスタ（ハードウェア符号化番号 `0..=15` と完全一致）。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Gpr {
    Rax = 0,
    Rcx = 1,
    Rdx = 2,
    Rbx = 3,
    Rsp = 4,
    Rbp = 5,
    Rsi = 6,
    Rdi = 7,
    R8 = 8,
    R9 = 9,
    R10 = 10,
    R11 = 11,
    R12 = 12,
    R13 = 13,
    R14 = 14,
    R15 = 15,
}

impl Gpr {
    pub const fn hw(self) -> u8 {
        self as u8
    }

    pub const fn from_hw(hw: u8) -> Self {
        match hw & 15 {
            0 => Self::Rax,
            1 => Self::Rcx,
            2 => Self::Rdx,
            3 => Self::Rbx,
            4 => Self::Rsp,
            5 => Self::Rbp,
            6 => Self::Rsi,
            7 => Self::Rdi,
            8 => Self::R8,
            9 => Self::R9,
            10 => Self::R10,
            11 => Self::R11,
            12 => Self::R12,
            13 => Self::R13,
            14 => Self::R14,
            _ => Self::R15,
        }
    }
}

/// x86-64 SSE2 XMM レジスタ（`0..=15`）。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Xmm {
    Xmm0 = 0,
    Xmm1 = 1,
    Xmm2 = 2,
    Xmm3 = 3,
    Xmm4 = 4,
    Xmm5 = 5,
    Xmm6 = 6,
    Xmm7 = 7,
    Xmm8 = 8,
    Xmm9 = 9,
    Xmm10 = 10,
    Xmm11 = 11,
    Xmm12 = 12,
    Xmm13 = 13,
    Xmm14 = 14,
    Xmm15 = 15,
}

impl Xmm {
    pub const fn hw(self) -> u8 {
        self as u8
    }

    pub const fn from_hw(hw: u8) -> Self {
        match hw & 15 {
            0 => Self::Xmm0,
            1 => Self::Xmm1,
            2 => Self::Xmm2,
            3 => Self::Xmm3,
            4 => Self::Xmm4,
            5 => Self::Xmm5,
            6 => Self::Xmm6,
            7 => Self::Xmm7,
            8 => Self::Xmm8,
            9 => Self::Xmm9,
            10 => Self::Xmm10,
            11 => Self::Xmm11,
            12 => Self::Xmm12,
            13 => Self::Xmm13,
            14 => Self::Xmm14,
            _ => Self::Xmm15,
        }
    }
}

/// レジスタクラス。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RegClass {
    Gpr,
    Xmm,
}

/// 仮想レジスタ識別子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VReg(pub u32);

/// 基本ブロック識別子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

/// `.text` 内関数シンボル識別子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymId(pub u32);

/// `.data` セクションの固定グローバル変数オフセット（各 8 バイト）。
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlobalSlot {
    HeapCur = 0,
    HeapEnd = 8,
    UnwindActive = 16,
    UnwindHid = 24,
    UnwindVal = 32,
    WinStdout = 40,
    WinStderr = 48,
    WinStdin = 56,
    LinuxArgc = 64,
    LinuxArgv = 72,
    LinuxEnvp = 80,
}

impl GlobalSlot {
    pub const DATA_SECTION_SIZE: usize = 88;

    pub const fn offset(self) -> u32 {
        self as u32
    }
}

/// メモリアクセス幅。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemWidth {
    /// 1 バイトゼロ拡張（`u8` <-> `Gpr`）。
    U8,
    /// 4 バイトゼロ拡張（`u32` <-> `Gpr`）。
    U32,
    /// 4 バイト符号拡張（`i32` -> `Gpr`）。
    I32,
    /// 8 バイト整数・ポインタ（`u64` <-> `Gpr`）。
    U64,
    /// 8 バイト IEEE 754 倍精度浮動小数点（`f64` <-> `Xmm`）。
    F64,
}

/// 整数条件コード。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    Eq,
    Ne,
    /// 符号付き `<`
    Lt,
    /// 符号付き `<=`
    Le,
    /// 符号付き `>`
    Gt,
    /// 符号付き `>=`
    Ge,
    /// 符号なし `<` (`jb`)
    Below,
    /// 符号なし `<=` (`jbe`)
    BelowEq,
    /// 符号なし `>` (`ja`)
    Above,
    /// 符号なし `>=` (`jae`)
    AboveEq,
}

/// 整数 ALU 演算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LirAluOp {
    Add,
    Sub,
    Imul,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    ShrU,
    Sar,
}

/// 浮動小数点 SSE2 二項演算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LirF64Op {
    Add,
    Sub,
    Mul,
    Div,
}

/// LIR 命令（非ネスト・明示的仮想レジスタオペランド）。
#[derive(Debug, Clone)]
pub enum LirInst {
    Mov {
        dst: VReg,
        src: VReg,
    },
    MovImm {
        dst: VReg,
        imm: i64,
    },
    MovF64Bits {
        dst: VReg,
        bits: u64,
    },
    BitcastGprToXmm {
        dst: VReg,
        src: VReg,
    },
    BitcastXmmToGpr {
        dst: VReg,
        src: VReg,
    },
    CvtI64ToF64 {
        dst: VReg,
        src: VReg,
    },
    CvtF64ToI64Trunc {
        dst: VReg,
        src: VReg,
    },
    LeaRodata {
        dst: VReg,
        off: u32,
    },
    LeaSym {
        dst: VReg,
        sym: SymId,
    },
    StackAddr {
        dst: VReg,
        off: u32,
    },
    GlobalLoad {
        dst: VReg,
        slot: GlobalSlot,
    },
    GlobalStore {
        slot: GlobalSlot,
        src: VReg,
    },
    Load {
        dst: VReg,
        base: VReg,
        disp: i32,
        width: MemWidth,
    },
    Store {
        base: VReg,
        disp: i32,
        src: VReg,
        width: MemWidth,
    },
    IntAlu {
        op: LirAluOp,
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
        trap_ovf: Option<BlockId>,
    },
    IntNeg {
        dst: VReg,
        src: VReg,
        trap_ovf: Option<BlockId>,
    },
    IntDivRem {
        is_rem: bool,
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
    },
    IntCmpSet {
        cond: Cond,
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
    },
    FloatAlu {
        op: LirF64Op,
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
    },
    FloatNeg {
        dst: VReg,
        src: VReg,
    },
    FloatSqrt {
        dst: VReg,
        src: VReg,
    },
    FloatIsFinite {
        dst: VReg,
        src: VReg,
    },
    FloatCmpSet {
        op: CmpOp,
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
    },
    CallSym {
        dst: Option<VReg>,
        sym: SymId,
        args: Vec<VReg>,
    },
    CallIndirect {
        dst: Option<VReg>,
        callee: VReg,
        args: Vec<VReg>,
    },
    BrIf {
        cond: VReg,
        nz: bool,
        target: BlockId,
    },
    BrCmp {
        cond: Cond,
        lhs: VReg,
        rhs: VReg,
        target: BlockId,
    },
    Jmp {
        target: BlockId,
    },
    Ret {
        val: Option<VReg>,
    },
    TrapUnreachable,
}

impl LirInst {
    /// 命令が定義（書き込み）する仮想レジスタ。
    pub fn def(&self) -> Option<VReg> {
        match *self {
            Self::Mov { dst, .. }
            | Self::MovImm { dst, .. }
            | Self::MovF64Bits { dst, .. }
            | Self::BitcastGprToXmm { dst, .. }
            | Self::BitcastXmmToGpr { dst, .. }
            | Self::CvtI64ToF64 { dst, .. }
            | Self::CvtF64ToI64Trunc { dst, .. }
            | Self::LeaRodata { dst, .. }
            | Self::LeaSym { dst, .. }
            | Self::StackAddr { dst, .. }
            | Self::GlobalLoad { dst, .. }
            | Self::Load { dst, .. }
            | Self::IntAlu { dst, .. }
            | Self::IntNeg { dst, .. }
            | Self::IntDivRem { dst, .. }
            | Self::IntCmpSet { dst, .. }
            | Self::FloatAlu { dst, .. }
            | Self::FloatNeg { dst, .. }
            | Self::FloatSqrt { dst, .. }
            | Self::FloatIsFinite { dst, .. }
            | Self::FloatCmpSet { dst, .. } => Some(dst),
            Self::CallSym { dst, .. } | Self::CallIndirect { dst, .. } => dst,
            Self::GlobalStore { .. }
            | Self::Store { .. }
            | Self::BrIf { .. }
            | Self::BrCmp { .. }
            | Self::Jmp { .. }
            | Self::Ret { .. }
            | Self::TrapUnreachable => None,
        }
    }

    /// 命令が参照（読み取り）する仮想レジスタを `out` に追記する。
    pub fn collect_uses(&self, out: &mut Vec<VReg>) {
        match self {
            Self::Mov { src, .. }
            | Self::BitcastGprToXmm { src, .. }
            | Self::BitcastXmmToGpr { src, .. }
            | Self::CvtI64ToF64 { src, .. }
            | Self::CvtF64ToI64Trunc { src, .. }
            | Self::GlobalStore { src, .. }
            | Self::IntNeg { src, .. }
            | Self::FloatNeg { src, .. }
            | Self::FloatSqrt { src, .. }
            | Self::FloatIsFinite { src, .. } => out.push(*src),
            Self::Load { base, .. } => out.push(*base),
            Self::Store { base, src, .. } => {
                out.push(*base);
                out.push(*src);
            }
            Self::IntAlu { lhs, rhs, .. }
            | Self::IntDivRem { lhs, rhs, .. }
            | Self::IntCmpSet { lhs, rhs, .. }
            | Self::FloatAlu { lhs, rhs, .. }
            | Self::FloatCmpSet { lhs, rhs, .. }
            | Self::BrCmp { lhs, rhs, .. } => {
                out.push(*lhs);
                out.push(*rhs);
            }
            Self::CallSym { args, .. } => out.extend_from_slice(args),
            Self::CallIndirect { callee, args, .. } => {
                out.push(*callee);
                out.extend_from_slice(args);
            }
            Self::BrIf { cond, .. } => out.push(*cond),
            Self::Ret { val: Some(v) } => out.push(*v),
            Self::MovImm { .. }
            | Self::MovF64Bits { .. }
            | Self::LeaRodata { .. }
            | Self::LeaSym { .. }
            | Self::StackAddr { .. }
            | Self::GlobalLoad { .. }
            | Self::Jmp { .. }
            | Self::Ret { val: None }
            | Self::TrapUnreachable => {}
        }
    }

    /// 終端命令か。
    pub fn is_terminator(&self) -> bool {
        matches!(
            self,
            Self::Jmp { .. } | Self::Ret { .. } | Self::TrapUnreachable
        )
    }

    /// 命令が分岐しうる明示的ターゲットブロックを `out` に追記する。
    pub fn branch_targets(&self, out: &mut Vec<BlockId>) {
        match *self {
            Self::IntAlu {
                trap_ovf: Some(t), ..
            }
            | Self::IntNeg {
                trap_ovf: Some(t), ..
            }
            | Self::BrIf { target: t, .. }
            | Self::BrCmp { target: t, .. }
            | Self::Jmp { target: t } => out.push(t),
            _ => {}
        }
    }
}

/// 基本ブロック。
#[derive(Debug, Clone)]
pub struct LirBlock {
    pub id: BlockId,
    pub insts: Vec<LirInst>,
}

/// LIR 関数定義。
#[derive(Debug, Clone)]
pub struct LirFunc {
    pub sym: SymId,
    pub name: String,
    pub params: Vec<VReg>,
    pub vreg_classes: Vec<RegClass>,
    pub ret_class: Option<RegClass>,
    pub stack_buf_bytes: u32,
    pub blocks: Vec<LirBlock>,
}

impl LirFunc {
    pub fn new(sym: SymId, name: impl Into<String>, ret_class: Option<RegClass>) -> Self {
        Self {
            sym,
            name: name.into(),
            params: Vec::new(),
            vreg_classes: Vec::new(),
            ret_class,
            stack_buf_bytes: 0,
            blocks: vec![LirBlock {
                id: BlockId(0),
                insts: Vec::new(),
            }],
        }
    }

    pub fn new_vreg(&mut self, cls: RegClass) -> VReg {
        let id = VReg(self.vreg_classes.len() as u32);
        self.vreg_classes.push(cls);
        id
    }

    pub fn add_param(&mut self, cls: RegClass) -> VReg {
        let v = self.new_vreg(cls);
        self.params.push(v);
        v
    }

    pub fn new_block(&mut self) -> BlockId {
        let id = BlockId(self.blocks.len() as u32);
        self.blocks.push(LirBlock {
            id,
            insts: Vec::new(),
        });
        id
    }

    pub fn vreg_class(&self, v: VReg) -> RegClass {
        self.vreg_classes[v.0 as usize]
    }
}
