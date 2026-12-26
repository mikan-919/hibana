//! 純 Rust x86-64 機械語エンコーダとセクション間 RIP 相対リロケーション管理。

use crate::lir::{BlockId, Cond, Gpr, SymId, Xmm};

/// x86 条件コード（`0x0..=0xF`、`0F 8x` / `0F 9x` の下位ニブルと一致）。
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cc {
    /// Overflow (`OF=1`)
    O = 0x0,
    /// Below / Carry (`CF=1`)
    B = 0x2,
    /// Above or Equal (`CF=0`)
    Ae = 0x3,
    /// Equal / Zero (`ZF=1`)
    E = 0x4,
    /// Not Equal / Not Zero (`ZF=0`)
    Ne = 0x5,
    /// Below or Equal (`CF=1 || ZF=1`)
    Be = 0x6,
    /// Above (`CF=0 && ZF=0`)
    A = 0x7,
    /// Sign / Negative (`SF=1`)
    S = 0x8,
    /// Parity / Unordered (`PF=1`)
    P = 0xA,
    /// Not Parity / Ordered (`PF=0`)
    Np = 0xB,
    /// Signed Less (`SF!=OF`)
    L = 0xC,
    /// Signed Greater or Equal (`SF==OF`)
    Ge = 0xD,
    /// Signed Less or Equal (`ZF=1 || SF!=OF`)
    Le = 0xE,
    /// Signed Greater (`ZF=0 && SF==OF`)
    G = 0xF,
}

impl Cc {
    pub fn from_cond(c: Cond) -> Self {
        match c {
            Cond::Eq => Self::E,
            Cond::Ne => Self::Ne,
            Cond::Lt => Self::L,
            Cond::Le => Self::Le,
            Cond::Gt => Self::G,
            Cond::Ge => Self::Ge,
            Cond::Below => Self::B,
            Cond::BelowEq => Self::Be,
            Cond::Above => Self::A,
            Cond::AboveEq => Self::Ae,
        }
    }
}

/// Windows `KERNEL32.dll` (0..=11) および `WINHTTP.dll` (13..=22) IAT インポートスロット識別子。
/// スロット 12 は `KERNEL32.dll` IAT の 64bit NULL 終端用に予約されている。
#[repr(usize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WinImport {
    GetStdHandle = 0,
    WriteFile = 1,
    ReadFile = 2,
    VirtualAlloc = 3,
    ExitProcess = 4,
    GetCommandLineA = 5,
    CreateFileA = 6,
    CloseHandle = 7,
    GetLastError = 8,
    GetFileAttributesA = 9,
    GetEnvironmentStringsA = 10,
    FreeEnvironmentStringsA = 11,
    // slot 12 = KERNEL32.dll IAT null terminator
    WinHttpOpen = 13,
    WinHttpSetTimeouts = 14,
    WinHttpConnect = 15,
    WinHttpOpenRequest = 16,
    WinHttpSetOption = 17,
    WinHttpSendRequest = 18,
    WinHttpReceiveResponse = 19,
    WinHttpQueryHeaders = 20,
    WinHttpReadData = 21,
    WinHttpCloseHandle = 22,
}

impl WinImport {
    pub const KERNEL32_ALL: [Self; 12] = [
        Self::GetStdHandle,
        Self::WriteFile,
        Self::ReadFile,
        Self::VirtualAlloc,
        Self::ExitProcess,
        Self::GetCommandLineA,
        Self::CreateFileA,
        Self::CloseHandle,
        Self::GetLastError,
        Self::GetFileAttributesA,
        Self::GetEnvironmentStringsA,
        Self::FreeEnvironmentStringsA,
    ];

    pub const WINHTTP_ALL: [Self; 10] = [
        Self::WinHttpOpen,
        Self::WinHttpSetTimeouts,
        Self::WinHttpConnect,
        Self::WinHttpOpenRequest,
        Self::WinHttpSetOption,
        Self::WinHttpSendRequest,
        Self::WinHttpReceiveResponse,
        Self::WinHttpQueryHeaders,
        Self::WinHttpReadData,
        Self::WinHttpCloseHandle,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::GetStdHandle => "GetStdHandle",
            Self::WriteFile => "WriteFile",
            Self::ReadFile => "ReadFile",
            Self::VirtualAlloc => "VirtualAlloc",
            Self::ExitProcess => "ExitProcess",
            Self::GetCommandLineA => "GetCommandLineA",
            Self::CreateFileA => "CreateFileA",
            Self::CloseHandle => "CloseHandle",
            Self::GetLastError => "GetLastError",
            Self::GetFileAttributesA => "GetFileAttributesA",
            Self::GetEnvironmentStringsA => "GetEnvironmentStringsA",
            Self::FreeEnvironmentStringsA => "FreeEnvironmentStringsA",
            Self::WinHttpOpen => "WinHttpOpen",
            Self::WinHttpSetTimeouts => "WinHttpSetTimeouts",
            Self::WinHttpConnect => "WinHttpConnect",
            Self::WinHttpOpenRequest => "WinHttpOpenRequest",
            Self::WinHttpSetOption => "WinHttpSetOption",
            Self::WinHttpSendRequest => "WinHttpSendRequest",
            Self::WinHttpReceiveResponse => "WinHttpReceiveResponse",
            Self::WinHttpQueryHeaders => "WinHttpQueryHeaders",
            Self::WinHttpReadData => "WinHttpReadData",
            Self::WinHttpCloseHandle => "WinHttpCloseHandle",
        }
    }

    /// `.idata` IAT 先頭からのバイトオフセット（各エントリ `u64` 8 バイト）。
    pub fn iat_byte_offset(self) -> u32 {
        (self as u32) * 8
    }
}

/// `.text` 内の 32bit RIP 相対（または PC 相対）変位の解決先。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocTarget {
    /// `.text` 内関数シンボル。
    Sym(SymId),
    /// `.rodata` / `.rdata` 内オフセット。
    Rodata(u32),
    /// `.data` 内オフセット。
    Data(u32),
    /// Windows `.idata` IAT エントリ。
    WinIat(WinImport),
}

/// `.text` 内の 4 バイト `disp32` / `rel32` パッチ記録。
#[derive(Debug, Clone, Copy)]
pub struct Reloc {
    /// `disp32` 先頭バイトの `.text` 内オフセット（命令末尾は `disp_off + 4`）。
    pub disp_off: usize,
    pub target: RelocTarget,
}

struct BlockFixup {
    disp_off: usize,
    target: BlockId,
}

/// `.text` 機械語バッファビルダ。
pub struct CodeBuf {
    pub bytes: Vec<u8>,
    pub relocs: Vec<Reloc>,
    sym_offsets: Vec<Option<u32>>,
    block_offsets: Vec<Option<usize>>,
    block_fixups: Vec<BlockFixup>,
}

impl Default for CodeBuf {
    fn default() -> Self {
        Self::new()
    }
}

impl CodeBuf {
    pub fn new() -> Self {
        Self {
            bytes: Vec::with_capacity(16 * 1024),
            relocs: Vec::with_capacity(512),
            sym_offsets: Vec::new(),
            block_offsets: Vec::new(),
            block_fixups: Vec::new(),
        }
    }

    pub fn align16(&mut self) {
        while !self.bytes.len().is_multiple_of(16) {
            self.bytes.push(0xCC); // int3 padding
        }
    }

    pub fn define_sym(&mut self, sym: SymId) {
        let idx = sym.0 as usize;
        if self.sym_offsets.len() <= idx {
            self.sym_offsets.resize(idx + 1, None);
        }
        self.sym_offsets[idx] = Some(self.bytes.len() as u32);
    }

    pub fn sym_offset(&self, sym: SymId) -> Option<u32> {
        self.sym_offsets.get(sym.0 as usize).copied().flatten()
    }

    pub fn begin_func_blocks(&mut self, num_blocks: usize) {
        self.block_offsets.clear();
        self.block_offsets.resize(num_blocks, None);
        self.block_fixups.clear();
    }

    pub fn bind_block(&mut self, blk: BlockId) {
        self.block_offsets[blk.0 as usize] = Some(self.bytes.len());
    }

    pub fn finish_func_blocks(&mut self) {
        for fx in self.block_fixups.drain(..) {
            let target_off = self.block_offsets[fx.target.0 as usize]
                .expect("未束縛の基本ブロックラベルへの分岐");
            let next_ip = fx.disp_off + 4;
            let rel = (target_off as isize) - (next_ip as isize);
            let rel32 = i32::try_from(rel).expect("関数内分岐変位が 32bit を超過");
            self.bytes[fx.disp_off..fx.disp_off + 4].copy_from_slice(&rel32.to_le_bytes());
        }
    }

    // ---- 低レベル REX / ModR/M 補助 ----

    fn emit_rex(&mut self, w: bool, reg_hw: u8, idx_hw: u8, rm_hw: u8, force_byte_rex: bool) {
        let r = (reg_hw >> 3) & 1;
        let x = (idx_hw >> 3) & 1;
        let b = (rm_hw >> 3) & 1;
        let w_bit = u8::from(w);
        let bits = (w_bit << 3) | (r << 2) | (x << 1) | b;
        if bits != 0 || force_byte_rex {
            self.bytes.push(0x40 | bits);
        }
    }

    fn emit_modrm_reg(&mut self, reg_hw: u8, rm_hw: u8) {
        self.bytes.push(0xC0 | ((reg_hw & 7) << 3) | (rm_hw & 7));
    }

    /// `[base + disp]` アドレッシングの ModR/M (+ SIB + disp8/disp32) を出力する。
    /// `rsp`/`r12` (`base & 7 == 4`) の SIB `0x24` と、`rbp`/`r13` (`base & 7 == 5`) の `disp8 = 0` を厳密処理。
    fn emit_modrm_mem(&mut self, reg_hw: u8, base: Gpr, disp: i32) {
        let r = (reg_hw & 7) << 3;
        let b = base.hw() & 7;
        let needs_sib = b == 4; // rsp or r12

        if disp == 0 && b != 5 {
            self.bytes.push(r | b);
            if needs_sib {
                self.bytes.push(0x24);
            }
        } else if let Ok(d8) = i8::try_from(disp) {
            self.bytes.push(0x40 | r | b);
            if needs_sib {
                self.bytes.push(0x24);
            }
            self.bytes.push(d8 as u8);
        } else {
            self.bytes.push(0x80 | r | b);
            if needs_sib {
                self.bytes.push(0x24);
            }
            self.bytes.extend_from_slice(&disp.to_le_bytes());
        }
    }

    fn emit_rip_rel(&mut self, reg_hw: u8, target: RelocTarget) {
        // mod = 00, rm = 101 ([rip + disp32])
        self.bytes.push(((reg_hw & 7) << 3) | 0x05);
        let disp_off = self.bytes.len();
        self.bytes.extend_from_slice(&0i32.to_le_bytes());
        self.relocs.push(Reloc { disp_off, target });
    }

    // ---- スタック・制御命令 ----

    pub fn push(&mut self, reg: Gpr) {
        if reg.hw() >= 8 {
            self.bytes.push(0x41);
        }
        self.bytes.push(0x50 + (reg.hw() & 7));
    }

    pub fn pop(&mut self, reg: Gpr) {
        if reg.hw() >= 8 {
            self.bytes.push(0x41);
        }
        self.bytes.push(0x58 + (reg.hw() & 7));
    }

    pub fn ret(&mut self) {
        self.bytes.push(0xC3);
    }

    pub fn syscall(&mut self) {
        self.bytes.extend_from_slice(&[0x0F, 0x05]);
    }

    pub fn ud2(&mut self) {
        self.bytes.extend_from_slice(&[0x0F, 0x0B]);
    }

    pub fn jmp_block(&mut self, target: BlockId) {
        self.bytes.push(0xE9);
        let disp_off = self.bytes.len();
        self.bytes.extend_from_slice(&0i32.to_le_bytes());
        self.block_fixups.push(BlockFixup { disp_off, target });
    }

    pub fn jcc_block(&mut self, cc: Cc, target: BlockId) {
        self.bytes.extend_from_slice(&[0x0F, 0x80 + (cc as u8)]);
        let disp_off = self.bytes.len();
        self.bytes.extend_from_slice(&0i32.to_le_bytes());
        self.block_fixups.push(BlockFixup { disp_off, target });
    }

    /// 同一関数内の現在の相対呼び出し／短距離前方分岐用のローカルラベルパッチ。
    pub fn jcc_rel32_placeholder(&mut self, cc: Cc) -> usize {
        self.bytes.extend_from_slice(&[0x0F, 0x80 + (cc as u8)]);
        let off = self.bytes.len();
        self.bytes.extend_from_slice(&0i32.to_le_bytes());
        off
    }

    pub fn jmp_rel32_placeholder(&mut self) -> usize {
        self.bytes.push(0xE9);
        let off = self.bytes.len();
        self.bytes.extend_from_slice(&0i32.to_le_bytes());
        off
    }

    pub fn patch_local_rel32(&mut self, disp_off: usize) {
        let cur = self.bytes.len();
        let rel = (cur as isize) - ((disp_off + 4) as isize);
        let rel32 = i32::try_from(rel).expect("local rel32 overflow");
        self.bytes[disp_off..disp_off + 4].copy_from_slice(&rel32.to_le_bytes());
    }

    pub fn patch_local_rel32_to(&mut self, disp_off: usize, target_pos: usize) {
        let rel = (target_pos as isize) - ((disp_off + 4) as isize);
        let rel32 = i32::try_from(rel).expect("local rel32 overflow");
        self.bytes[disp_off..disp_off + 4].copy_from_slice(&rel32.to_le_bytes());
    }

    pub fn call_sym(&mut self, sym: SymId) {
        self.bytes.push(0xE8);
        let disp_off = self.bytes.len();
        self.bytes.extend_from_slice(&0i32.to_le_bytes());
        self.relocs.push(Reloc {
            disp_off,
            target: RelocTarget::Sym(sym),
        });
    }

    pub fn call_reg(&mut self, reg: Gpr) {
        if reg.hw() >= 8 {
            self.bytes.push(0x41);
        }
        self.bytes.push(0xFF);
        self.emit_modrm_reg(2, reg.hw());
    }

    pub fn call_win_iat(&mut self, imp: WinImport) {
        self.bytes.push(0xFF);
        self.emit_rip_rel(2, RelocTarget::WinIat(imp));
    }

    pub fn jmp_win_iat(&mut self, imp: WinImport) {
        self.bytes.push(0xFF);
        self.emit_rip_rel(4, RelocTarget::WinIat(imp));
    }

    // ---- GPR 転送・アドレス計算 ----

    pub fn mov_rr(&mut self, dst: Gpr, src: Gpr) {
        if dst == src {
            return;
        }
        self.emit_rex(true, src.hw(), 0, dst.hw(), false);
        self.bytes.push(0x89);
        self.emit_modrm_reg(src.hw(), dst.hw());
    }

    pub fn mov_imm64(&mut self, dst: Gpr, imm: i64) {
        if imm == 0 {
            // xor dst32, dst32 (ゼロ拡張・フラグ変化に注意: 比較直前では使わないが MovImm は単独命令)
            self.emit_rex(false, dst.hw(), 0, dst.hw(), false);
            self.bytes.push(0x31);
            self.emit_modrm_reg(dst.hw(), dst.hw());
        } else if let Ok(u32_val) = u32::try_from(imm) {
            if dst.hw() >= 8 {
                self.bytes.push(0x41);
            }
            self.bytes.push(0xB8 + (dst.hw() & 7));
            self.bytes.extend_from_slice(&u32_val.to_le_bytes());
        } else if let Ok(i32_val) = i32::try_from(imm) {
            self.emit_rex(true, 0, 0, dst.hw(), false);
            self.bytes.push(0xC7);
            self.emit_modrm_reg(0, dst.hw());
            self.bytes.extend_from_slice(&i32_val.to_le_bytes());
        } else {
            self.emit_rex(true, 0, 0, dst.hw(), false);
            self.bytes.push(0xB8 + (dst.hw() & 7));
            self.bytes.extend_from_slice(&imm.to_le_bytes());
        }
    }

    pub fn lea_mem(&mut self, dst: Gpr, base: Gpr, disp: i32) {
        self.emit_rex(true, dst.hw(), 0, base.hw(), false);
        self.bytes.push(0x8D);
        self.emit_modrm_mem(dst.hw(), base, disp);
    }

    pub fn lea_rip(&mut self, dst: Gpr, target: RelocTarget) {
        self.emit_rex(true, dst.hw(), 0, 0, false);
        self.bytes.push(0x8D);
        self.emit_rip_rel(dst.hw(), target);
    }

    pub fn load_rip_u64(&mut self, dst: Gpr, target: RelocTarget) {
        self.emit_rex(true, dst.hw(), 0, 0, false);
        self.bytes.push(0x8B);
        self.emit_rip_rel(dst.hw(), target);
    }

    pub fn store_rip_u64(&mut self, target: RelocTarget, src: Gpr) {
        self.emit_rex(true, src.hw(), 0, 0, false);
        self.bytes.push(0x89);
        self.emit_rip_rel(src.hw(), target);
    }

    pub fn load_u64(&mut self, dst: Gpr, base: Gpr, disp: i32) {
        self.emit_rex(true, dst.hw(), 0, base.hw(), false);
        self.bytes.push(0x8B);
        self.emit_modrm_mem(dst.hw(), base, disp);
    }

    pub fn store_u64(&mut self, base: Gpr, disp: i32, src: Gpr) {
        self.emit_rex(true, src.hw(), 0, base.hw(), false);
        self.bytes.push(0x89);
        self.emit_modrm_mem(src.hw(), base, disp);
    }

    pub fn load_u32(&mut self, dst: Gpr, base: Gpr, disp: i32) {
        self.emit_rex(false, dst.hw(), 0, base.hw(), false);
        self.bytes.push(0x8B);
        self.emit_modrm_mem(dst.hw(), base, disp);
    }

    pub fn load_i32(&mut self, dst: Gpr, base: Gpr, disp: i32) {
        self.emit_rex(true, dst.hw(), 0, base.hw(), false);
        self.bytes.push(0x63);
        self.emit_modrm_mem(dst.hw(), base, disp);
    }

    pub fn store_u32(&mut self, base: Gpr, disp: i32, src: Gpr) {
        self.emit_rex(false, src.hw(), 0, base.hw(), false);
        self.bytes.push(0x89);
        self.emit_modrm_mem(src.hw(), base, disp);
    }

    pub fn load_u8(&mut self, dst: Gpr, base: Gpr, disp: i32) {
        self.emit_rex(false, dst.hw(), 0, base.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0xB6]);
        self.emit_modrm_mem(dst.hw(), base, disp);
    }

    pub fn store_u8(&mut self, base: Gpr, disp: i32, src: Gpr) {
        self.emit_rex(false, src.hw(), 0, base.hw(), src.hw() >= 4);
        self.bytes.push(0x88);
        self.emit_modrm_mem(src.hw(), base, disp);
    }

    // ---- 整数 ALU / 比較 ----

    pub fn add_rr(&mut self, dst: Gpr, src: Gpr) {
        self.emit_rex(true, src.hw(), 0, dst.hw(), false);
        self.bytes.push(0x01);
        self.emit_modrm_reg(src.hw(), dst.hw());
    }

    pub fn sub_rr(&mut self, dst: Gpr, src: Gpr) {
        self.emit_rex(true, src.hw(), 0, dst.hw(), false);
        self.bytes.push(0x29);
        self.emit_modrm_reg(src.hw(), dst.hw());
    }

    pub fn add_imm32(&mut self, dst: Gpr, imm: i32) {
        if imm == 0 {
            return;
        }
        self.emit_rex(true, 0, 0, dst.hw(), false);
        if let Ok(i8v) = i8::try_from(imm) {
            self.bytes.push(0x83);
            self.emit_modrm_reg(0, dst.hw());
            self.bytes.push(i8v as u8);
        } else {
            self.bytes.push(0x81);
            self.emit_modrm_reg(0, dst.hw());
            self.bytes.extend_from_slice(&imm.to_le_bytes());
        }
    }

    pub fn sub_imm32(&mut self, dst: Gpr, imm: i32) {
        if imm == 0 {
            return;
        }
        self.emit_rex(true, 0, 0, dst.hw(), false);
        if let Ok(i8v) = i8::try_from(imm) {
            self.bytes.push(0x83);
            self.emit_modrm_reg(5, dst.hw());
            self.bytes.push(i8v as u8);
        } else {
            self.bytes.push(0x81);
            self.emit_modrm_reg(5, dst.hw());
            self.bytes.extend_from_slice(&imm.to_le_bytes());
        }
    }

    pub fn and_imm8(&mut self, dst: Gpr, imm: i8) {
        self.emit_rex(true, 0, 0, dst.hw(), false);
        self.bytes.push(0x83);
        self.emit_modrm_reg(4, dst.hw());
        self.bytes.push(imm as u8);
    }

    pub fn imul_rr(&mut self, dst: Gpr, src: Gpr) {
        self.emit_rex(true, dst.hw(), 0, src.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0xAF]);
        self.emit_modrm_reg(dst.hw(), src.hw());
    }

    pub fn neg_r(&mut self, dst: Gpr) {
        self.emit_rex(true, 0, 0, dst.hw(), false);
        self.bytes.push(0xF7);
        self.emit_modrm_reg(3, dst.hw());
    }

    pub fn cqo(&mut self) {
        self.bytes.extend_from_slice(&[0x48, 0x99]);
    }

    pub fn idiv_r(&mut self, divisor: Gpr) {
        self.emit_rex(true, 0, 0, divisor.hw(), false);
        self.bytes.push(0xF7);
        self.emit_modrm_reg(7, divisor.hw());
    }

    pub fn div_u64_r(&mut self, divisor: Gpr) {
        self.emit_rex(true, 0, 0, divisor.hw(), false);
        self.bytes.push(0xF7);
        self.emit_modrm_reg(6, divisor.hw());
    }

    pub fn and_rr(&mut self, dst: Gpr, src: Gpr) {
        self.emit_rex(true, src.hw(), 0, dst.hw(), false);
        self.bytes.push(0x21);
        self.emit_modrm_reg(src.hw(), dst.hw());
    }

    pub fn or_rr(&mut self, dst: Gpr, src: Gpr) {
        self.emit_rex(true, src.hw(), 0, dst.hw(), false);
        self.bytes.push(0x09);
        self.emit_modrm_reg(src.hw(), dst.hw());
    }

    pub fn xor_rr(&mut self, dst: Gpr, src: Gpr) {
        self.emit_rex(true, src.hw(), 0, dst.hw(), false);
        self.bytes.push(0x31);
        self.emit_modrm_reg(src.hw(), dst.hw());
    }

    pub fn shl_cl(&mut self, dst: Gpr) {
        self.emit_rex(true, 0, 0, dst.hw(), false);
        self.bytes.push(0xD3);
        self.emit_modrm_reg(4, dst.hw());
    }

    pub fn shr_cl(&mut self, dst: Gpr) {
        self.emit_rex(true, 0, 0, dst.hw(), false);
        self.bytes.push(0xD3);
        self.emit_modrm_reg(5, dst.hw());
    }

    pub fn sar_cl(&mut self, dst: Gpr) {
        self.emit_rex(true, 0, 0, dst.hw(), false);
        self.bytes.push(0xD3);
        self.emit_modrm_reg(7, dst.hw());
    }

    pub fn shr_imm(&mut self, dst: Gpr, imm: u8) {
        self.emit_rex(true, 0, 0, dst.hw(), false);
        self.bytes.push(0xC1);
        self.emit_modrm_reg(5, dst.hw());
        self.bytes.push(imm);
    }

    pub fn cmp_rr(&mut self, lhs: Gpr, rhs: Gpr) {
        self.emit_rex(true, rhs.hw(), 0, lhs.hw(), false);
        self.bytes.push(0x39);
        self.emit_modrm_reg(rhs.hw(), lhs.hw());
    }

    pub fn cmp_imm32(&mut self, lhs: Gpr, imm: i32) {
        self.emit_rex(true, 0, 0, lhs.hw(), false);
        if let Ok(i8v) = i8::try_from(imm) {
            self.bytes.push(0x83);
            self.emit_modrm_reg(7, lhs.hw());
            self.bytes.push(i8v as u8);
        } else {
            self.bytes.push(0x81);
            self.emit_modrm_reg(7, lhs.hw());
            self.bytes.extend_from_slice(&imm.to_le_bytes());
        }
    }

    pub fn test_rr(&mut self, a: Gpr, b: Gpr) {
        self.emit_rex(true, b.hw(), 0, a.hw(), false);
        self.bytes.push(0x85);
        self.emit_modrm_reg(b.hw(), a.hw());
    }

    /// `setCC dst8` + `movzx dst32, dst8` で `dst` を `0` または `1` の 64bit 値にする。
    pub fn setcc_u64(&mut self, cc: Cc, dst: Gpr) {
        let force = dst.hw() >= 4;
        self.emit_rex(false, 0, 0, dst.hw(), force);
        self.bytes.extend_from_slice(&[0x0F, 0x90 + (cc as u8)]);
        self.emit_modrm_reg(0, dst.hw());

        self.emit_rex(false, dst.hw(), 0, dst.hw(), force);
        self.bytes.extend_from_slice(&[0x0F, 0xB6]);
        self.emit_modrm_reg(dst.hw(), dst.hw());
    }

    // ---- SSE2 倍精度浮動小数点 (`f64`) ----

    pub fn movsd_xx(&mut self, dst: Xmm, src: Xmm) {
        if dst == src {
            return;
        }
        self.bytes.push(0xF2);
        self.emit_rex(false, dst.hw(), 0, src.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x10]);
        self.emit_modrm_reg(dst.hw(), src.hw());
    }

    pub fn load_f64(&mut self, dst: Xmm, base: Gpr, disp: i32) {
        self.bytes.push(0xF2);
        self.emit_rex(false, dst.hw(), 0, base.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x10]);
        self.emit_modrm_mem(dst.hw(), base, disp);
    }

    pub fn store_f64(&mut self, base: Gpr, disp: i32, src: Xmm) {
        self.bytes.push(0xF2);
        self.emit_rex(false, src.hw(), 0, base.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x11]);
        self.emit_modrm_mem(src.hw(), base, disp);
    }

    pub fn load_xmm128(&mut self, dst: Xmm, base: Gpr, disp: i32) {
        self.bytes.push(0xF3);
        self.emit_rex(false, dst.hw(), 0, base.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x6F]);
        self.emit_modrm_mem(dst.hw(), base, disp);
    }

    pub fn store_xmm128(&mut self, base: Gpr, disp: i32, src: Xmm) {
        self.bytes.push(0xF3);
        self.emit_rex(false, src.hw(), 0, base.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x7F]);
        self.emit_modrm_mem(src.hw(), base, disp);
    }

    pub fn movq_xg(&mut self, dst: Xmm, src: Gpr) {
        self.bytes.push(0x66);
        self.emit_rex(true, dst.hw(), 0, src.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x6E]);
        self.emit_modrm_reg(dst.hw(), src.hw());
    }

    pub fn movq_gx(&mut self, dst: Gpr, src: Xmm) {
        self.bytes.push(0x66);
        self.emit_rex(true, src.hw(), 0, dst.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x7E]);
        self.emit_modrm_reg(src.hw(), dst.hw());
    }

    pub fn cvtsi2sd(&mut self, dst: Xmm, src: Gpr) {
        self.bytes.push(0xF2);
        self.emit_rex(true, dst.hw(), 0, src.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x2A]);
        self.emit_modrm_reg(dst.hw(), src.hw());
    }

    pub fn cvttsd2si(&mut self, dst: Gpr, src: Xmm) {
        self.bytes.push(0xF2);
        self.emit_rex(true, dst.hw(), 0, src.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x2C]);
        self.emit_modrm_reg(dst.hw(), src.hw());
    }

    pub fn addsd(&mut self, dst: Xmm, src: Xmm) {
        self.bytes.push(0xF2);
        self.emit_rex(false, dst.hw(), 0, src.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x58]);
        self.emit_modrm_reg(dst.hw(), src.hw());
    }

    pub fn subsd(&mut self, dst: Xmm, src: Xmm) {
        self.bytes.push(0xF2);
        self.emit_rex(false, dst.hw(), 0, src.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x5C]);
        self.emit_modrm_reg(dst.hw(), src.hw());
    }

    pub fn mulsd(&mut self, dst: Xmm, src: Xmm) {
        self.bytes.push(0xF2);
        self.emit_rex(false, dst.hw(), 0, src.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x59]);
        self.emit_modrm_reg(dst.hw(), src.hw());
    }

    pub fn divsd(&mut self, dst: Xmm, src: Xmm) {
        self.bytes.push(0xF2);
        self.emit_rex(false, dst.hw(), 0, src.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x5E]);
        self.emit_modrm_reg(dst.hw(), src.hw());
    }

    pub fn sqrtsd(&mut self, dst: Xmm, src: Xmm) {
        self.bytes.push(0xF2);
        self.emit_rex(false, dst.hw(), 0, src.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x51]);
        self.emit_modrm_reg(dst.hw(), src.hw());
    }

    pub fn ucomisd(&mut self, lhs: Xmm, rhs: Xmm) {
        self.bytes.push(0x66);
        self.emit_rex(false, lhs.hw(), 0, rhs.hw(), false);
        self.bytes.extend_from_slice(&[0x0F, 0x2E]);
        self.emit_modrm_reg(lhs.hw(), rhs.hw());
    }

    // ---- 最終 RVA リロケーション解決 ----

    pub fn resolve_relocs(
        &mut self,
        text_rva: u32,
        rodata_rva: u32,
        data_rva: u32,
        idata_iat_rva: u32,
    ) {
        for r in &self.relocs {
            let target_rva: u32 = match r.target {
                RelocTarget::Sym(sym) => {
                    let off = self
                        .sym_offset(sym)
                        .unwrap_or_else(|| panic!("未定義の関数シンボル SymId({})", sym.0));
                    text_rva + off
                }
                RelocTarget::Rodata(off) => rodata_rva + off,
                RelocTarget::Data(off) => data_rva + off,
                RelocTarget::WinIat(imp) => idata_iat_rva + imp.iat_byte_offset(),
            };
            let next_ip_rva = text_rva as i64 + (r.disp_off as i64) + 4;
            let disp = (target_rva as i64) - next_ip_rva;
            let disp32 = i32::try_from(disp).expect("RIP 相対変位が 32bit を超過");
            self.bytes[r.disp_off..r.disp_off + 4].copy_from_slice(&disp32.to_le_bytes());
        }
    }
}
