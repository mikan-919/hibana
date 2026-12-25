//! Windows x86-64 スタンドアロン `PE32+` (`.exe`) 直接クロス出力の構造・IAT・`objdump` 逆アセンブル・Windows ホスト実起動検証。

mod common;

use hibana::TargetOs;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("hibana_pe64_{tag}_{}_{}", std::process::id(), seq));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn windows_pe64_cross_output_structure_iat_objdump_and_host_exec() {
    let root = workspace_root();
    let first_path = root.join("examples/first.hb");
    let first_src = fs::read_to_string(&first_path).expect("read first.hb");

    let (pe, stats) =
        hibana::to_native_with_stats(&first_src, first_path.parent(), TargetOs::WindowsX64)
            .expect("compile windows-x64 PE32+");
    assert!(stats.verify.checked_functions >= 15);

    // 1. DOS / PE32+ / COFF / OptionalHeader / SectionHeader バイナリ不変条件の厳密検算
    assert_eq!(&pe[0..2], b"MZ", "DOS MZ magic");
    let pe_off = u32::from_le_bytes(pe[0x3C..0x40].try_into().unwrap()) as usize;
    assert_eq!(&pe[pe_off..pe_off + 4], b"PE\0\0", "PE signature");

    let coff = pe_off + 4;
    let machine = u16::from_le_bytes(pe[coff..coff + 2].try_into().unwrap());
    let num_sections = u16::from_le_bytes(pe[coff + 2..coff + 4].try_into().unwrap());
    let opt_size = u16::from_le_bytes(pe[coff + 16..coff + 18].try_into().unwrap()) as usize;
    let characteristics = u16::from_le_bytes(pe[coff + 18..coff + 20].try_into().unwrap());
    assert_eq!(machine, 0x8664, "IMAGE_FILE_MACHINE_AMD64");
    assert_eq!(num_sections, 4, ".text, .rdata, .idata, .data");
    assert_eq!(opt_size, 240, "PE32+ optional header size");
    assert_ne!(
        characteristics & 0x0022,
        0,
        "EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE"
    );

    let opt = coff + 20;
    let magic = u16::from_le_bytes(pe[opt..opt + 2].try_into().unwrap());
    let entry_rva = u32::from_le_bytes(pe[opt + 16..opt + 20].try_into().unwrap());
    let image_base = u64::from_le_bytes(pe[opt + 24..opt + 32].try_into().unwrap());
    let sec_align = u32::from_le_bytes(pe[opt + 32..opt + 36].try_into().unwrap());
    let file_align = u32::from_le_bytes(pe[opt + 36..opt + 40].try_into().unwrap());
    let subsystem = u16::from_le_bytes(pe[opt + 68..opt + 70].try_into().unwrap());
    assert_eq!(magic, 0x020B, "PE32+ magic");
    assert_eq!(entry_rva, 0x1000, "_start at .text RVA 0x1000");
    assert_eq!(image_base, 0x0000_0001_4000_0000, "Win64 default ImageBase");
    assert_eq!(sec_align, 0x1000);
    assert_eq!(file_align, 0x200);
    assert_eq!(subsystem, 3, "IMAGE_SUBSYSTEM_WINDOWS_CUI");

    // Import Directory & IAT Data Directories
    let dd = opt + 112;
    let import_rva = u32::from_le_bytes(pe[dd + 8..dd + 12].try_into().unwrap());
    let iat_rva = u32::from_le_bytes(pe[dd + 12 * 8..dd + 12 * 8 + 4].try_into().unwrap());
    assert!(iat_rva > 0x1000 && import_rva > iat_rva);

    // セクション名確認
    let sec_table = opt + opt_size;
    let mut sec_names = Vec::new();
    for i in 0..4 {
        let s = sec_table + i * 40;
        let raw_name = &pe[s..s + 8];
        let end = raw_name.iter().position(|&b| b == 0).unwrap_or(8);
        sec_names.push(std::str::from_utf8(&raw_name[..end]).unwrap().to_string());
    }
    assert_eq!(sec_names, [".text", ".rdata", ".idata", ".data"]);

    // KERNEL32.dll インポートシンボル文字列存在確認
    let pe_ascii = String::from_utf8_lossy(&pe);
    for sym in [
        "KERNEL32.dll",
        "GetStdHandle",
        "WriteFile",
        "VirtualAlloc",
        "ExitProcess",
    ] {
        assert!(pe_ascii.contains(sym), "PE32+ missing import symbol {sym}");
    }

    // 2. GNU `objdump`（NixOS / Ubuntu `binutils`）が存在する場合は PE32+ ヘッダ解析・インポート表・x86-64 逆アセンブルを検算
    let gnu_objdump = common::find_gnu_objdump();
    if cfg!(target_os = "linux") && std::env::var_os("GITHUB_ACTIONS").is_some() {
        assert!(
            gnu_objdump.is_some(),
            "GNU objdump (binutils) must be available on Linux GitHub Actions runner"
        );
    }
    if let Some(objdump) = gnu_objdump {
        let dir = make_temp_dir("pe_objdump");
        let exe_path = dir.join("first.exe");
        fs::write(&exe_path, &pe).expect("write first.exe");

        let p_out = Command::new(&objdump)
            .args(["-p"])
            .arg(&exe_path)
            .output()
            .expect("objdump -p");
        assert!(
            p_out.status.success(),
            "objdump -p failed: {}",
            String::from_utf8_lossy(&p_out.stderr)
        );
        let p_txt = String::from_utf8_lossy(&p_out.stdout);
        assert!(p_txt.contains("pei-x86-64"));
        assert!(p_txt.contains("KERNEL32.dll"));
        assert!(p_txt.contains("WriteFile"));
        assert!(p_txt.contains("ExitProcess"));

        let d_out = Command::new(&objdump)
            .args(["-d", "-M", "intel"])
            .arg(&exe_path)
            .output()
            .expect("objdump -d");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            d_out.status.success(),
            "objdump -d failed: {}",
            String::from_utf8_lossy(&d_out.stderr)
        );
        let d_txt = String::from_utf8_lossy(&d_out.stdout);
        assert!(
            d_txt.contains("sub    rsp,0x28") || d_txt.contains("sub    rsp,0x38"),
            "Win64 32B shadow-space stack frame allocation not found in disassembly"
        );
        assert!(
            d_txt.contains("call   QWORD PTR [rip+"),
            "RIP-relative KERNEL32 IAT indirect call not found in disassembly"
        );
    }

    // 3. Windows x86-64 ホスト上では生成した PE32+ `.exe` を直接起動し、終了コード 0 と標準出力完全一致を検証
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        let dir = make_temp_dir("pe_win_exec");
        let exe_path = common::write_native_binary(&dir, "first_pe", TargetOs::WindowsX64, &pe);
        let out = Command::new(&exe_path)
            .current_dir(&dir)
            .output()
            .expect("execute generated Windows PE32+ first_pe.exe");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "Windows PE32+ execution failed (code={:?}): {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.status.code(), Some(0));
        let want = hibana::eval_with_dir(&first_src, first_path.parent())
            .expect("eval first.hb")
            .stdout;
        assert_eq!(String::from_utf8_lossy(&out.stdout), want);
    }
}
