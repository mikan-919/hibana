//! 外部リンカ不要の Linux x86-64 静的 ELF64 (`ET_EXEC`) 直接バイナリ生成。
//!
//! - 仮想ベースアドレス `0x400000`
//! - Segment 0 (`PT_LOAD`, `PF_R | PF_X`): ELF ヘッダ + `.text` + `.rodata`
//! - Segment 1 (`PT_LOAD`, `PF_R | PF_W`): 4KiB ページ境界分離された `.data` / `.bss`

use crate::x86::CodeBuf;

pub const ELF_IMAGE_BASE: u64 = 0x0040_0000;
/// `Elf64_Ehdr` (64B) + 2 × `Elf64_Phdr` (56B) = 176 (`0xB0`) バイト。
pub const ELF_HEADERS_SIZE: u32 = 176;

fn align_up(v: usize, align: usize) -> usize {
    (v + align - 1) & !(align - 1)
}

/// `.text`（未パッチ `CodeBuf`）、`.rodata`、および `.data` サイズから実行可能静的 `ELF64` を構築する。
pub fn build_linux_elf64(
    mut code: CodeBuf,
    entry_text_offset: u32,
    rodata: &[u8],
    data_size: usize,
) -> Vec<u8> {
    let text_rva = ELF_HEADERS_SIZE;
    let rodata_rva = align_up(text_rva as usize + code.bytes.len(), 16) as u32;
    let rx_end = rodata_rva as usize + rodata.len();
    let data_rva = align_up(rx_end.max(1), 0x1000) as u32;

    code.resolve_relocs(text_rva, rodata_rva, data_rva, 0);

    let entry_vaddr = ELF_IMAGE_BASE + u64::from(text_rva + entry_text_offset);
    let rx_filesz = rx_end as u64;
    let rw_off = u64::from(data_rva);
    let rw_vaddr = ELF_IMAGE_BASE + rw_off;
    let rw_memsz = data_size as u64;

    let mut out = Vec::with_capacity(data_rva as usize + data_size);

    // 1. Elf64_Ehdr (64 bytes)
    out.extend_from_slice(&[
        0x7F, b'E', b'L', b'F', // EI_MAG
        2,    // EI_CLASS = ELFCLASS64
        1,    // EI_DATA = ELFDATA2LSB
        1,    // EI_VERSION = EV_CURRENT
        0,    // EI_OSABI = ELFOSABI_NONE (SysV)
        0, 0, 0, 0, 0, 0, 0, 0, // EI_PAD
    ]);
    out.extend_from_slice(&2u16.to_le_bytes()); // e_type = ET_EXEC
    out.extend_from_slice(&62u16.to_le_bytes()); // e_machine = EM_X86_64
    out.extend_from_slice(&1u32.to_le_bytes()); // e_version = EV_CURRENT
    out.extend_from_slice(&entry_vaddr.to_le_bytes()); // e_entry
    out.extend_from_slice(&64u64.to_le_bytes()); // e_phoff = 64
    out.extend_from_slice(&0u64.to_le_bytes()); // e_shoff = 0
    out.extend_from_slice(&0u32.to_le_bytes()); // e_flags = 0
    out.extend_from_slice(&64u16.to_le_bytes()); // e_ehsize = 64
    out.extend_from_slice(&56u16.to_le_bytes()); // e_phentsize = 56
    out.extend_from_slice(&2u16.to_le_bytes()); // e_phnum = 2
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shentsize = 0
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shnum = 0
    out.extend_from_slice(&0u16.to_le_bytes()); // e_shstrndx = 0
    debug_assert_eq!(out.len(), 64);

    // 2. Program Header 0: RX (.text + .rodata)
    push_elf64_phdr(
        &mut out,
        1,              // PT_LOAD
        5,              // PF_R | PF_X
        0,              // p_offset
        ELF_IMAGE_BASE, // p_vaddr
        ELF_IMAGE_BASE, // p_paddr
        rx_filesz,      // p_filesz
        rx_filesz,      // p_memsz
        0x1000,         // p_align
    );

    // 3. Program Header 1: RW (.data / .bss, 4KiB ページ分離で W^X 遵守)
    push_elf64_phdr(
        &mut out, 1,        // PT_LOAD
        6,        // PF_R | PF_W
        rw_off,   // p_offset
        rw_vaddr, // p_vaddr
        rw_vaddr, // p_paddr
        0,        // p_filesz = 0 (ゼロ初期化 BSS としてロード)
        rw_memsz, // p_memsz
        0x1000,   // p_align
    );
    debug_assert_eq!(out.len(), ELF_HEADERS_SIZE as usize);

    // 4. .text & .rodata ペイロード
    out.extend_from_slice(&code.bytes);
    out.resize(rodata_rva as usize, 0);
    out.extend_from_slice(rodata);
    debug_assert_eq!(out.len(), rx_end);

    out
}

#[allow(clippy::too_many_arguments)]
fn push_elf64_phdr(
    out: &mut Vec<u8>,
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_paddr: u64,
    p_filesz: u64,
    p_memsz: u64,
    p_align: u64,
) {
    out.extend_from_slice(&p_type.to_le_bytes());
    out.extend_from_slice(&p_flags.to_le_bytes());
    out.extend_from_slice(&p_offset.to_le_bytes());
    out.extend_from_slice(&p_vaddr.to_le_bytes());
    out.extend_from_slice(&p_paddr.to_le_bytes());
    out.extend_from_slice(&p_filesz.to_le_bytes());
    out.extend_from_slice(&p_memsz.to_le_bytes());
    out.extend_from_slice(&p_align.to_le_bytes());
}
