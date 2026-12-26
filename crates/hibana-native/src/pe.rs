//! 外部リンカ不要の Windows x86-64 スタンドアロン PE32+ (`.exe`) 直接クロスバイナリ生成。
//!
//! - `ImageBase = 0x0000_0001_4000_0000`, `Subsystem = IMAGE_SUBSYSTEM_WINDOWS_CUI (3)`
//! - 4 セクション構成: `.text` (RX), `.rdata` (R), `.idata` (RW: `KERNEL32.dll` ILT/IAT), `.data` (RW)

use crate::x86::{CodeBuf, WinImport};

pub const PE_IMAGE_BASE: u64 = 0x0000_0001_4000_0000;
pub const PE_SECT_ALIGN: u32 = 0x1000;
pub const PE_FILE_ALIGN: u32 = 0x200;
pub const PE_HEADERS_SIZE: u32 = 0x200;

fn align_up_u32(v: u32, align: u32) -> u32 {
    (v + align - 1) & !(align - 1)
}

struct IdataSection {
    bytes: Vec<u8>,
    import_dir_off: u32,
    import_dir_size: u32,
    iat_off: u32,
    iat_size: u32,
}

/// `KERNEL32.dll`（および `needs_winhttp` 時は `WINHTTP.dll`）を持つ `.idata` を構築する。
fn build_pe_idata(idata_rva: u32, needs_winhttp: bool) -> IdataSection {
    let k_len = WinImport::KERNEL32_ALL.len(); // 12
    let w_len = if needs_winhttp {
        WinImport::WINHTTP_ALL.len() // 10
    } else {
        0
    };
    let total_slots = if needs_winhttp {
        (k_len + 1) + (w_len + 1) // 13 + 11 = 24 slots
    } else {
        k_len + 1 // 13 slots
    };
    let table_bytes = (total_slots * 8) as u32;
    let num_descs = if needs_winhttp { 3u32 } else { 2u32 }; // +1 zero terminator

    let iat_off = 0u32;
    let iat_size = table_bytes;
    let ilt_off = table_bytes;
    let import_dir_off = table_bytes * 2;
    let import_dir_size = num_descs * 20;

    let mut bytes = vec![0u8; (import_dir_off + import_dir_size) as usize];

    let k_dll_name_off = bytes.len() as u32;
    bytes.extend_from_slice(b"KERNEL32.dll\0");

    for imp in WinImport::KERNEL32_ALL {
        if !bytes.len().is_multiple_of(2) {
            bytes.push(0);
        }
        let off = bytes.len() as u32;
        let hrva = u64::from(idata_rva + off).to_le_bytes();
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(imp.name().as_bytes());
        bytes.push(0);

        let slot_off = imp.iat_byte_offset() as usize;
        bytes[iat_off as usize + slot_off..iat_off as usize + slot_off + 8].copy_from_slice(&hrva);
        bytes[ilt_off as usize + slot_off..ilt_off as usize + slot_off + 8].copy_from_slice(&hrva);
    }

    // IMAGE_IMPORT_DESCRIPTOR[0]: KERNEL32.dll
    let d0 = import_dir_off as usize;
    bytes[d0..d0 + 4].copy_from_slice(&(idata_rva + ilt_off).to_le_bytes());
    bytes[d0 + 12..d0 + 16].copy_from_slice(&(idata_rva + k_dll_name_off).to_le_bytes());
    bytes[d0 + 16..d0 + 20].copy_from_slice(&(idata_rva + iat_off).to_le_bytes());

    if needs_winhttp {
        let w_dll_name_off = bytes.len() as u32;
        bytes.extend_from_slice(b"WINHTTP.dll\0");

        for imp in WinImport::WINHTTP_ALL {
            if !bytes.len().is_multiple_of(2) {
                bytes.push(0);
            }
            let off = bytes.len() as u32;
            let hrva = u64::from(idata_rva + off).to_le_bytes();
            bytes.extend_from_slice(&0u16.to_le_bytes());
            bytes.extend_from_slice(imp.name().as_bytes());
            bytes.push(0);

            let slot_off = imp.iat_byte_offset() as usize;
            bytes[iat_off as usize + slot_off..iat_off as usize + slot_off + 8]
                .copy_from_slice(&hrva);
            bytes[ilt_off as usize + slot_off..ilt_off as usize + slot_off + 8]
                .copy_from_slice(&hrva);
        }

        // IMAGE_IMPORT_DESCRIPTOR[1]: WINHTTP.dll (starts at slot 13 = +104 bytes)
        let w_slot_byte_off = WinImport::WinHttpOpen.iat_byte_offset();
        let d1 = d0 + 20;
        bytes[d1..d1 + 4].copy_from_slice(&(idata_rva + ilt_off + w_slot_byte_off).to_le_bytes());
        bytes[d1 + 12..d1 + 16].copy_from_slice(&(idata_rva + w_dll_name_off).to_le_bytes());
        bytes[d1 + 16..d1 + 20]
            .copy_from_slice(&(idata_rva + iat_off + w_slot_byte_off).to_le_bytes());
    }

    IdataSection {
        bytes,
        import_dir_off,
        import_dir_size,
        iat_off,
        iat_size,
    }
}

/// `.text`（未パッチ `CodeBuf`）、`.rdata`、`.data` サイズからスタンドアロン Windows `PE32+` `.exe` を構築する。
pub fn build_windows_pe64(
    code: CodeBuf,
    entry_text_offset: u32,
    rdata: &[u8],
    data_size: usize,
) -> Vec<u8> {
    build_windows_pe64_with_opts(code, entry_text_offset, rdata, data_size, false)
}

/// `WINHTTP.dll` インポート有無を指定してスタンドアロン Windows `PE32+` `.exe` を構築する。
pub fn build_windows_pe64_with_opts(
    mut code: CodeBuf,
    entry_text_offset: u32,
    rdata: &[u8],
    data_size: usize,
    needs_winhttp: bool,
) -> Vec<u8> {
    let text_vsize = code.bytes.len().max(1) as u32;
    let rdata_vsize = rdata.len().max(1) as u32;
    let data_vsize = data_size.max(8) as u32;

    let text_rva = PE_SECT_ALIGN; // 0x1000
    let rdata_rva = text_rva + align_up_u32(text_vsize, PE_SECT_ALIGN);
    let idata_rva = rdata_rva + align_up_u32(rdata_vsize, PE_SECT_ALIGN);

    let idata = build_pe_idata(idata_rva, needs_winhttp);
    let idata_vsize = idata.bytes.len() as u32;
    let data_rva = idata_rva + align_up_u32(idata_vsize, PE_SECT_ALIGN);
    let size_of_image = data_rva + align_up_u32(data_vsize, PE_SECT_ALIGN);

    // RIP 相対変位（関数・`.rdata`・`.data`・`KERNEL32.dll` IAT）を一括解決
    code.resolve_relocs(text_rva, rdata_rva, data_rva, idata_rva + idata.iat_off);

    let text_raw_size = align_up_u32(text_vsize, PE_FILE_ALIGN);
    let rdata_raw_size = align_up_u32(rdata_vsize, PE_FILE_ALIGN);
    let idata_raw_size = align_up_u32(idata_vsize, PE_FILE_ALIGN);
    let data_raw_size = align_up_u32(data_vsize, PE_FILE_ALIGN);

    let text_raw_ptr = PE_HEADERS_SIZE;
    let rdata_raw_ptr = text_raw_ptr + text_raw_size;
    let idata_raw_ptr = rdata_raw_ptr + rdata_raw_size;
    let data_raw_ptr = idata_raw_ptr + idata_raw_size;
    let total_file_size = (data_raw_ptr + data_raw_size) as usize;

    let mut out = Vec::with_capacity(total_file_size);

    // 1. IMAGE_DOS_HEADER (64 bytes, e_lfanew = 0x40)
    out.extend_from_slice(b"MZ");
    out.resize(0x3C, 0);
    out.extend_from_slice(&0x40u32.to_le_bytes());
    debug_assert_eq!(out.len(), 0x40);

    // 2. NT Signature (4 bytes)
    out.extend_from_slice(b"PE\0\0");

    // 3. IMAGE_FILE_HEADER (20 bytes)
    out.extend_from_slice(&0x8664u16.to_le_bytes()); // Machine = AMD64
    out.extend_from_slice(&4u16.to_le_bytes()); // NumberOfSections = 4
    out.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    out.extend_from_slice(&0u32.to_le_bytes()); // PointerToSymbolTable
    out.extend_from_slice(&0u32.to_le_bytes()); // NumberOfSymbols
    out.extend_from_slice(&240u16.to_le_bytes()); // SizeOfOptionalHeader = 240
    out.extend_from_slice(&0x0022u16.to_le_bytes()); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE
    debug_assert_eq!(out.len(), 0x58);

    // 4. IMAGE_OPTIONAL_HEADER64 (240 bytes)
    let opt_start = out.len();
    out.extend_from_slice(&0x020Bu16.to_le_bytes()); // Magic = PE32+
    out.push(14); // MajorLinkerVersion
    out.push(0); // MinorLinkerVersion
    out.extend_from_slice(&text_raw_size.to_le_bytes()); // SizeOfCode
    out.extend_from_slice(&(rdata_raw_size + idata_raw_size + data_raw_size).to_le_bytes()); // SizeOfInitializedData
    out.extend_from_slice(&0u32.to_le_bytes()); // SizeOfUninitializedData
    out.extend_from_slice(&(text_rva + entry_text_offset).to_le_bytes()); // AddressOfEntryPoint
    out.extend_from_slice(&text_rva.to_le_bytes()); // BaseOfCode
    out.extend_from_slice(&PE_IMAGE_BASE.to_le_bytes()); // ImageBase
    out.extend_from_slice(&PE_SECT_ALIGN.to_le_bytes()); // SectionAlignment
    out.extend_from_slice(&PE_FILE_ALIGN.to_le_bytes()); // FileAlignment
    out.extend_from_slice(&6u16.to_le_bytes()); // MajorOperatingSystemVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // MinorOperatingSystemVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // MajorImageVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // MinorImageVersion
    out.extend_from_slice(&6u16.to_le_bytes()); // MajorSubsystemVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // MinorSubsystemVersion
    out.extend_from_slice(&0u32.to_le_bytes()); // Win32VersionValue
    out.extend_from_slice(&size_of_image.to_le_bytes()); // SizeOfImage
    out.extend_from_slice(&PE_HEADERS_SIZE.to_le_bytes()); // SizeOfHeaders
    out.extend_from_slice(&0u32.to_le_bytes()); // CheckSum
    out.extend_from_slice(&3u16.to_le_bytes()); // Subsystem = WINDOWS_CUI
    out.extend_from_slice(&0x0100u16.to_le_bytes()); // DllCharacteristics = NX_COMPAT
    out.extend_from_slice(&0x0040_0000u64.to_le_bytes()); // SizeOfStackReserve (4 MiB)
    out.extend_from_slice(&0x0001_0000u64.to_le_bytes()); // SizeOfStackCommit (64 KiB)
    out.extend_from_slice(&0x0010_0000u64.to_le_bytes()); // SizeOfHeapReserve (1 MiB)
    out.extend_from_slice(&0x0000_1000u64.to_le_bytes()); // SizeOfHeapCommit (4 KiB)
    out.extend_from_slice(&0u32.to_le_bytes()); // LoaderFlags
    out.extend_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes = 16

    // Data Directories [0..16] (16 × 8B = 128 bytes)
    for dir_idx in 0..16 {
        let (rva, sz) = match dir_idx {
            1 => (idata_rva + idata.import_dir_off, idata.import_dir_size), // Import Table
            12 => (idata_rva + idata.iat_off, idata.iat_size),              // IAT
            _ => (0, 0),
        };
        out.extend_from_slice(&rva.to_le_bytes());
        out.extend_from_slice(&sz.to_le_bytes());
    }
    debug_assert_eq!(out.len() - opt_start, 240);

    // 5. Section Headers (4 × 40 bytes = 160 bytes)
    push_pe_section_header(
        &mut out,
        b".text\0\0\0",
        code.bytes.len() as u32,
        text_rva,
        text_raw_size,
        text_raw_ptr,
        0x6000_0020, // CNT_CODE | MEM_EXECUTE | MEM_READ
    );
    push_pe_section_header(
        &mut out,
        b".rdata\0\0",
        rdata.len() as u32,
        rdata_rva,
        rdata_raw_size,
        rdata_raw_ptr,
        0x4000_0040, // CNT_INITIALIZED_DATA | MEM_READ
    );
    push_pe_section_header(
        &mut out,
        b".idata\0\0",
        idata_vsize,
        idata_rva,
        idata_raw_size,
        idata_raw_ptr,
        0xC000_0040, // CNT_INITIALIZED_DATA | MEM_READ | MEM_WRITE
    );
    push_pe_section_header(
        &mut out,
        b".data\0\0\0",
        data_vsize,
        data_rva,
        data_raw_size,
        data_raw_ptr,
        0xC000_0040, // CNT_INITIALIZED_DATA | MEM_READ | MEM_WRITE
    );

    out.resize(PE_HEADERS_SIZE as usize, 0);

    // 6. セクション生データ出力
    out.extend_from_slice(&code.bytes);
    out.resize(rdata_raw_ptr as usize, 0);

    out.extend_from_slice(rdata);
    out.resize(idata_raw_ptr as usize, 0);

    out.extend_from_slice(&idata.bytes);
    out.resize(data_raw_ptr as usize, 0);

    // .data (ゼロ初期化済み 64B + パディング)
    out.resize(total_file_size, 0);
    out
}

fn push_pe_section_header(
    out: &mut Vec<u8>,
    name: &[u8; 8],
    virtual_size: u32,
    virtual_addr: u32,
    raw_size: u32,
    raw_ptr: u32,
    characteristics: u32,
) {
    out.extend_from_slice(name);
    out.extend_from_slice(&virtual_size.to_le_bytes());
    out.extend_from_slice(&virtual_addr.to_le_bytes());
    out.extend_from_slice(&raw_size.to_le_bytes());
    out.extend_from_slice(&raw_ptr.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // PointerToRelocations
    out.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
    out.extend_from_slice(&0u16.to_le_bytes()); // NumberOfRelocations
    out.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
    out.extend_from_slice(&characteristics.to_le_bytes());
}
