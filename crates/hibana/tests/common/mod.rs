//! 統合テスト共通のホスト OS ネイティブ実行・外部ツール検出ヘルパ。
//!
//! - 全ホスト OS（Linux / macOS / Windows）で `TargetOs::LinuxX64` (ELF64) と `TargetOs::WindowsX64` (PE32+) の両クロス出力と自己検算を常に実行する。
//! - ホストが `linux-x86_64` の場合は生成した ELF64 を、ホストが `windows-x86_64` の場合は生成した PE32+ `.exe` を実際に起動し、
//!   標準出力・標準エラー・終了コード・CLI 引数・標準入力パイプ・ファイル I/O を検証する。

#![allow(dead_code)]

use hibana::TargetOs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// ホスト OS 上で生成済みネイティブバイナリ（ELF64 または PE32+ `.exe`）を直接実行できるターゲットを返す。
pub fn host_exec_target() -> Option<TargetOs> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some(TargetOs::LinuxX64)
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some(TargetOs::WindowsX64)
    } else {
        None
    }
}

/// 指定 `TargetOs` バイナリを一時ディレクトリへ書き出す（Unix ELF64 は `0o755`、Windows PE32+ は `.exe` 拡張子）。
pub fn write_native_binary(dir: &Path, stem: &str, target: TargetOs, bytes: &[u8]) -> PathBuf {
    match target {
        TargetOs::LinuxX64 => {
            let p = dir.join(format!("{stem}_elf"));
            hibana::write_artifact_file(&p, bytes, true).expect("write executable elf");
            p
        }
        TargetOs::WindowsX64 => {
            let p = dir.join(format!("{stem}.exe"));
            hibana::write_artifact_file(&p, bytes, false).expect("write executable pe");
            p
        }
    }
}

/// 両ネイティブターゲット（Linux ELF64 / Windows PE32+）のコード生成とヘッダマジックを検証し、
/// ホストが実行対応環境（Linux x86-64 / Windows x86-64）なら実際に起動して `(success, exit_code, stdout, stderr)` を返す。
pub fn compile_both_and_run_host_native(
    dir: &Path,
    stem: &str,
    src: &str,
    base_dir: Option<&Path>,
    args: &[&str],
) -> Option<(bool, Option<i32>, String, String)> {
    let elf = hibana::to_native_with_dir(src, base_dir, TargetOs::LinuxX64)
        .unwrap_or_else(|e| panic!("[{stem}] to_native LinuxX64 failed: {e}"));
    assert!(
        elf.starts_with(b"\x7fELF"),
        "[{stem}] invalid Linux ELF64 magic"
    );

    let pe = hibana::to_native_with_dir(src, base_dir, TargetOs::WindowsX64)
        .unwrap_or_else(|e| panic!("[{stem}] to_native WindowsX64 failed: {e}"));
    assert!(
        pe.starts_with(b"MZ"),
        "[{stem}] invalid Windows PE32+ MZ magic"
    );

    let target = host_exec_target()?;
    let bytes = match target {
        TargetOs::LinuxX64 => &elf,
        TargetOs::WindowsX64 => &pe,
    };
    let bin_path = write_native_binary(dir, stem, target, bytes);
    let out = Command::new(&bin_path)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("[{stem}] failed to execute {}: {e}", bin_path.display()));
    Some((
        out.status.success(),
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// 生成済みホストネイティブバイナリに標準入力をパイプして実行する。
pub fn run_binary_with_stdin(
    bin_path: &Path,
    cwd: &Path,
    args: &[&str],
    stdin_bytes: &[u8],
) -> (bool, Option<i32>, String, String) {
    let mut child = Command::new(bin_path)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("failed to spawn {}: {e}", bin_path.display()));
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(stdin_bytes)
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait native stdin");
    (
        out.status.success(),
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// `PATH` または NixOS 標準パスから GNU `objdump`（`-M intel` と `pei-x86-64` 解析に対応）を検出する。
/// macOS の `/usr/bin/objdump`（Apple `llvm-objdump`）は出力形式とフラグが異なるため除外する。
pub fn find_gnu_objdump() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("objdump"),
        PathBuf::from("/run/current-system/sw/bin/objdump"),
        PathBuf::from("/usr/bin/objdump"),
    ];
    for cand in candidates {
        if let Ok(out) = Command::new(&cand).arg("--version").output()
            && out.status.success()
        {
            let ver = String::from_utf8_lossy(&out.stdout);
            if ver.contains("GNU objdump") {
                return Some(cand);
            }
        }
    }
    None
}
