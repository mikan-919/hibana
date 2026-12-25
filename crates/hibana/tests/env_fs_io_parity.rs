//! `std::env::Env` と `std::fs::Fs` の 3 バックエンド（Eval / Node.js / Linux ELF64 + Windows PE32+）一致検証。

use hibana::TargetOs;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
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
    let elf_path = dir.join("cli_tool_elf");
    hibana::write_artifact_file(&elf_path, &elf, true).expect("write cli_tool_elf");

    let pe = hibana::to_native(cli_src, TargetOs::WindowsX64).expect("to_native windows cli");
    let pe_ascii = String::from_utf8_lossy(&pe);
    for sym in ["GetCommandLineA", "CreateFileA", "ReadFile", "CloseHandle"] {
        assert!(pe_ascii.contains(sym), "Windows PE32+ missing {sym}");
    }

    let out_eval = dir.join("out_eval.txt");
    let r_eval = Command::new(bin)
        .args([
            hb_path.to_str().unwrap(),
            sample_in.to_str().unwrap(),
            out_eval.to_str().unwrap(),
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

    let out_js = dir.join("out_js.txt");
    let r_js = Command::new("node")
        .args([
            mjs_path.to_str().unwrap(),
            sample_in.to_str().unwrap(),
            out_js.to_str().unwrap(),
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

    let out_elf = dir.join("out_elf.txt");
    let r_elf = Command::new(&elf_path)
        .args([
            sample_in.to_str().unwrap(),
            out_elf.to_str().unwrap(),
            "--flag",
        ])
        .current_dir(&dir)
        .output()
        .expect("run elf cli");
    assert!(
        r_elf.status.success(),
        "elf cli err: {}",
        String::from_utf8_lossy(&r_elf.stderr)
    );

    let body_eval = fs::read_to_string(&out_eval).expect("read out_eval");
    let body_js = fs::read_to_string(&out_js).expect("read out_js");
    let body_elf = fs::read_to_string(&out_elf).expect("read out_elf");
    assert_eq!(body_eval, "len=8:火花CLIテスト");
    assert_eq!(body_js, body_eval);
    assert_eq!(body_elf, body_eval);
    assert_eq!(
        String::from_utf8_lossy(&r_eval.stdout).lines().nth(1),
        Some("len=8:火花CLIテスト")
    );
    assert_eq!(
        String::from_utf8_lossy(&r_js.stdout).lines().nth(1),
        Some("len=8:火花CLIテスト")
    );
    assert_eq!(
        String::from_utf8_lossy(&r_elf.stdout).lines().nth(1),
        Some("len=8:火花CLIテスト")
    );

    let out_stdin = dir.join("out_stdin.txt");
    let mut child = Command::new(&elf_path)
        .args(["-", out_stdin.to_str().unwrap()])
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn elf stdin");
    child
        .stdin
        .take()
        .unwrap()
        .write_all("標準入力からの日本語パイプ".as_bytes())
        .expect("write stdin");
    let st_out = child.wait_with_output().expect("wait elf stdin");
    assert!(
        st_out.status.success(),
        "elf stdin err: {}",
        String::from_utf8_lossy(&st_out.stderr)
    );
    assert_eq!(
        fs::read_to_string(&out_stdin).expect("read out_stdin"),
        "len=13:標準入力からの日本語パイプ"
    );

    let _ = fs::remove_dir_all(&dir);
}
