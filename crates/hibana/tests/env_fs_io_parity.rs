//! `std::env::Env` と `std::fs::Fs` の 3 バックエンド（Eval / Node.js / Linux ELF64 + Windows PE32+）一致検証。

mod common;

use hibana::TargetOs;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hibana_v02_env_fs_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn env_args_and_fs_text_io_three_backend_parity() {
    let bin = env!("CARGO_BIN_EXE_hibana");
    let dir = make_temp_dir("parity");
    let cli_src = r#"
use std::env -> { Env }
use std::fs -> { Fs }

fn main() {
    let args = Env::args()
    put(args)
    if args.len() >= 2 {
        let in_path = args[0]
        let out_path = args[1]
        let content = Fs::read_text(in_path)?
        let summary = `len={content.len()}:{content}`
        Fs::write_text(out_path, summary)?
        put(Fs::read_text(out_path)?)
    }
}
"#;
    let hb_path = dir.join("cli_tool.hb");
    let sample_in = dir.join("input.txt");
    fs::write(&hb_path, cli_src).expect("write cli_tool.hb");
    fs::write(&sample_in, "火花CLIテスト").expect("write input.txt");

    let js = hibana::to_js(cli_src).expect("to_js cli");
    let mjs_path = dir.join("cli_tool.mjs");
    fs::write(&mjs_path, &js).expect("write cli_tool.mjs");

    let elf = hibana::to_native(cli_src, TargetOs::LinuxX64).expect("to_native linux cli");
    assert!(elf.starts_with(b"\x7fELF"), "Linux ELF64 magic");

    let pe = hibana::to_native(cli_src, TargetOs::WindowsX64).expect("to_native windows cli");
    assert!(pe.starts_with(b"MZ"), "Windows PE32+ MZ magic");
    let pe_ascii = String::from_utf8_lossy(&pe);
    for sym in ["GetCommandLineA", "CreateFileA", "ReadFile", "CloseHandle"] {
        assert!(pe_ascii.contains(sym), "Windows PE32+ missing {sym}");
    }

    let r_eval = Command::new(bin)
        .args([
            hb_path.to_str().unwrap(),
            "input.txt",
            "out_eval.txt",
            "--flag",
        ])
        .current_dir(&dir)
        .output()
        .expect("run eval cli");
    assert!(
        r_eval.status.success(),
        "eval cli err: {}",
        String::from_utf8_lossy(&r_eval.stderr)
    );

    let r_js = Command::new("node")
        .args([
            mjs_path.to_str().unwrap(),
            "input.txt",
            "out_js.txt",
            "--flag",
        ])
        .current_dir(&dir)
        .output()
        .expect("run js cli");
    assert!(
        r_js.status.success(),
        "js cli err: {}",
        String::from_utf8_lossy(&r_js.stderr)
    );

    let body_eval = fs::read_to_string(dir.join("out_eval.txt")).expect("read out_eval");
    let body_js = fs::read_to_string(dir.join("out_js.txt")).expect("read out_js");
    assert_eq!(body_eval, "len=8:火花CLIテスト");
    assert_eq!(body_js, body_eval);
    assert_eq!(
        String::from_utf8_lossy(&r_eval.stdout).lines().nth(1),
        Some("len=8:火花CLIテスト")
    );
    assert_eq!(
        String::from_utf8_lossy(&r_js.stdout).lines().nth(1),
        Some("len=8:火花CLIテスト")
    );

    // ホストが Linux x86-64 なら ELF64 を、Windows x86-64 なら PE32+ `.exe` を実際に起動して CLI 引数・ファイル I/O・標準入力パイプを検証
    if let Some(target) = common::host_exec_target() {
        let native_bytes = match target {
            TargetOs::LinuxX64 => &elf,
            TargetOs::WindowsX64 => &pe,
        };
        let native_bin = common::write_native_binary(&dir, "cli_tool", target, native_bytes);
        let r_native = Command::new(&native_bin)
            .args(["input.txt", "out_native.txt", "--flag"])
            .current_dir(&dir)
            .output()
            .expect("run native cli");
        assert!(
            r_native.status.success(),
            "native ({target:?}) cli err (code={:?}): {}",
            r_native.status.code(),
            String::from_utf8_lossy(&r_native.stderr)
        );
        assert_eq!(r_native.status.code(), Some(0));

        let body_native = fs::read_to_string(dir.join("out_native.txt")).expect("read out_native");
        assert_eq!(body_native, body_eval);
        let native_stdout = String::from_utf8_lossy(&r_native.stdout);
        assert_eq!(
            native_stdout.lines().next(),
            Some("[\"input.txt\", \"out_native.txt\", \"--flag\"]")
        );
        assert_eq!(native_stdout.lines().nth(1), Some("len=8:火花CLIテスト"));

        let (st_ok, st_code, _, st_err) = common::run_binary_with_stdin(
            &native_bin,
            &dir,
            &["-", "out_stdin.txt"],
            "標準入力からの日本語パイプ".as_bytes(),
        );
        assert!(
            st_ok,
            "native ({target:?}) stdin err (code={st_code:?}): {st_err}"
        );
        assert_eq!(st_code, Some(0));
        assert_eq!(
            fs::read_to_string(dir.join("out_stdin.txt")).expect("read out_stdin"),
            "len=13:標準入力からの日本語パイプ"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}
