//! Phase 5 統合検証スイート:
//! 1. 外部サードパーティ依存ゼロ（10 クレート純 Rust）・4 バックエンド物理分離・全 `.rs` ファイル `< 900` 行監査
//! 2. 4 バックエンド完全一致検証（`Eval == Node.js(JS) == Node.js(WASM) == Linux x86-64 静的 ELF64`）
//! 3. 64-bit 実行時整数オーバーフロー（`jo` / `i64::MIN / -1`）および 0 除算・範囲外トラップの 4 バックエンド一致
//! 4. WASM ライブラリ公開モード（ABI JSON・JS 接続グルー・`.d.mts`・細分化入力拒否契約）
//! 5. `hibana build` CLI と `std::build` / `std::fs`（`with Build`, `with Fs` ホスト提供＆モック差し替え）
//! 6. 1-Walk Quick Optimizer・128-bit Early Cutoff 証明キャッシュ・Rideau & Leroy レジスタ割り当て自己検算器・`fib(30)` 高速化実測
//! 7. Windows x86-64 スタンドアロン `PE32+` (`.exe`) 直接クロス出力の構造・IAT・`objdump` 逆アセンブル検証

use hibana::{TargetOs, emit_wasm_main_runner_mjs};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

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
    let dir = std::env::temp_dir().join(format!(
        "hibana_v02_phase5_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_node_script(dir: &Path, filename: &str, code: &str) -> (bool, String, String) {
    let script = dir.join(filename);
    fs::write(&script, code).expect("write node script");
    let out = Command::new("node")
        .arg(&script)
        .current_dir(dir)
        .output()
        .expect("run node");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn run_wasm_main(dir: &Path, wasm_bytes: &[u8]) -> (bool, String, String) {
    let wasm_path = dir.join("app.wasm");
    fs::write(&wasm_path, wasm_bytes).expect("write app.wasm");
    let runner = emit_wasm_main_runner_mjs("./app.wasm");
    run_node_script(dir, "run_wasm.mjs", &runner)
}

fn run_linux_elf(dir: &Path, elf_bytes: &[u8]) -> (bool, String, String) {
    let bin_path = dir.join("app_elf");
    hibana::write_artifact_file(&bin_path, elf_bytes, true).expect("write executable elf");
    let out = Command::new(&bin_path)
        .current_dir(dir)
        .output()
        .expect("execute linux-x64 ELF64 binary");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn assert_four_backends_ok(tag: &str, src: &str, base_dir: Option<&Path>, expected: &str) {
    let ev = hibana::eval_with_dir(src, base_dir).expect("eval ok");
    assert_eq!(ev.stdout, expected, "[{tag}] eval stdout mismatch");

    let dir = make_temp_dir(tag);
    let js = hibana::to_js_with_dir(src, base_dir).expect("to_js ok");
    let (js_ok, js_out, js_err) = run_node_script(&dir, "app.mjs", &js);
    assert!(js_ok, "[{tag}] JS execution failed: {js_err}");
    assert_eq!(js_out, expected, "[{tag}] JS stdout mismatch");

    let wasm = hibana::to_wasm_with_dir(src, base_dir).expect("to_wasm ok");
    let (wasm_ok, wasm_out, wasm_err) = run_wasm_main(&dir, &wasm);
    assert!(wasm_ok, "[{tag}] WASM execution failed: {wasm_err}");
    assert_eq!(wasm_out, expected, "[{tag}] WASM stdout mismatch");

    let elf =
        hibana::to_native_with_dir(src, base_dir, TargetOs::LinuxX64).expect("to_native linux ok");
    let (elf_ok, elf_out, elf_err) = run_linux_elf(&dir, &elf);
    let _ = fs::remove_dir_all(&dir);
    assert!(elf_ok, "[{tag}] Native ELF64 execution failed: {elf_err}");
    assert_eq!(elf_out, expected, "[{tag}] Native ELF64 stdout mismatch");
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read_dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        assert_ne!(
            name, "next",
            "禁止ディレクトリ/ファイル名 'next' が検出されました"
        );
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn zero_external_deps_crate_separation_and_file_granularity_audit() {
    let root = workspace_root();
    let lock = fs::read_to_string(root.join("Cargo.lock")).expect("read Cargo.lock");
    let pkg_names: Vec<&str> = lock
        .lines()
        .filter_map(|line| line.strip_prefix("name = \""))
        .filter_map(|rest| rest.strip_suffix('"'))
        .collect();
    assert_eq!(
        pkg_names.len(),
        10,
        "10 workspace crates expected, got: {pkg_names:?}"
    );
    for name in &pkg_names {
        assert!(
            *name == "hibana" || name.starts_with("hibana-"),
            "サードパーティ外部クレートが混入しています: {name}"
        );
    }

    for backend in ["hibana-eval", "hibana-js", "hibana-wasm", "hibana-native"] {
        let toml = fs::read_to_string(root.join(format!("crates/{backend}/Cargo.toml")))
            .expect("read backend Cargo.toml");
        let deps = toml
            .split("[dependencies]")
            .nth(1)
            .unwrap_or("")
            .split("[dev-dependencies]")
            .next()
            .unwrap_or("");
        for forbidden in ["hibana-syntax", "hibana-hir", "hibana-check"] {
            assert!(
                !deps.contains(forbidden),
                "{backend} がフロントエンド {forbidden} に依存しています:\n{deps}"
            );
        }
    }

    let mut rs_files = Vec::new();
    collect_rs_files(&root.join("crates"), &mut rs_files);
    assert!(!rs_files.is_empty());
    for file in rs_files {
        let content = fs::read_to_string(&file).expect("read .rs");
        let lines = content.lines().count();
        assert!(
            lines < 900,
            "{} が 900 行上限を超えています ({} 行)",
            file.display(),
            lines
        );
    }
}

#[test]
fn four_backend_exact_parity_first_hb_and_full_language_matrix() {
    let root = workspace_root();
    let first_path = root.join("examples/first.hb");
    let first_src = fs::read_to_string(&first_path).expect("read examples/first.hb");
    let first_eval = hibana::eval_with_dir(&first_src, first_path.parent()).expect("eval first.hb");
    assert_eq!(first_eval.stdout.lines().count(), 12);
    assert_four_backends_ok(
        "first_hb",
        &first_src,
        first_path.parent(),
        &first_eval.stdout,
    );

    let matrix_src = r#"
use std -> { Option, Some, None, Result, Ok, Err, map, fold, parse_int }
use std::math
use std::build -> { Byte }

pub type Small = int[x -> -1000 <= x && x <= 1000]
pub type Positive = int[x -> x > 0]

struct Point {
    x: int,
    y: int,
}

enum Expr {
    Num(v: int),
    Add(a: int, b: int),
    Neg(v: int),
}

trait Offset {
    fn bias(self) -> int
}

fn eval_expr(e: Expr) -> int with Offset(o) {
    match e {
        Num(v) -> v + o.bias(),
        Add(a, b) -> a + b + o.bias(),
        Neg(v) -> -v,
    }
}

fn parse_and_scale(raw: String, factor: Small) -> Result<int, String> {
    let n = parse_int(raw)?
    let pos = refine<Positive>(n)?
    Ok(pos * factor)
}

fn dot_small(a: Small, b: Small, c: Small, d: Small) -> int {
    a * b + c * d
}

fn main() {
    // 1. UInt8 (1-byte stride Vec<Byte>) + ProvenInBounds Small ALU
    let mut bytes: Vec<Byte> = [10, 20, 250]
    bytes = push(bytes, 5)
    bytes = set_at(bytes, 1, 99)
    put(bytes)
    let mut bsum = 0
    for b in bytes {
        bsum = bsum + b
    }
    put(bsum)
    put(dot_small(25, 30, -12, 40))

    // 2. Generics + Enum/Match + Result/? + refine<T>
    put(parse_and_scale('42', 3))
    put(parse_and_scale('-5', 3))
    put(parse_and_scale('abc', 3))

    // 3. Ref<T> mutable cell & identity
    let c1 = new_ref(100)
    let c2 = c1
    let c3 = new_ref(100)
    write(c2, read(c1) + 23)
    put(`{read(c1)},{c1 == c2},{c1 == c3}`)

    // 4. Closures + nested `with` handlers + `exit` unwinding across frames
    let v1 = with Offset(fn() -> int { 7 }) {
        let items = [Num(3), Add(10, 20), Neg(4)]
        let mapped = map(items, fn(it: Expr) -> int { eval_expr(it) })
        fold(mapped, 0, fn(acc: int, x: int) -> int { acc + x })
    }
    put(v1)

    let escaped = with Offset(fn() -> int { exit 777 }) {
        eval_expr(Num(1)) + 1000
    }
    put(escaped)

    // 5. Float64 arithmetic, fractional pow, sqrt, floor, -0.0
    let root2 = math::sqrt(2.0)
    let pow_half = 2.0 ** 0.5
    put(math::floor(root2 * 1000000.0))
    put(math::floor(pow_half * 1000000.0))
    put(2.5 ** 2.0)
    put(-0.0)

    // 6. UTF-8 multibyte String operations
    let s = '火花コンパイラ'
    put(len(s))
    put(slice(s, 0, 2))
    put(slice(s, 2, 7))
    put(starts_with(s, '火花'))
    put(split('a,bb,ccc', ','))
    put(chars('あい'))
    put(code('A'))
}
"#;

    let expected = "\
[10, 99, 250, 5]
364
270
std::Ok(126)
std::Err(\"細分化型の条件を満たさない\")
std::Err(\"整数として読めない\")
123,true,false
43
777
1414213
1414213
6.25
-0
7
火花
コンパイラ
true
[\"a\", \"bb\", \"ccc\"]
[\"あ\", \"い\"]
65
";
    assert_four_backends_ok("full_matrix", matrix_src, None, expected);
}

#[test]
fn four_backend_runtime_overflow_and_div_zero_trap_parity() {
    // 整数の非ゼロ証明できない除算や境界未証明の配列添字はコンパイル時に静的に拒否されること
    assert!(
        hibana::compile_to_core("fn id(x: int) -> int { x }\nfn main() { put(10 / id(0)) }\n")
            .is_err()
    );
    assert!(
        hibana::compile_to_core(
            "fn id(x: int) -> int { x }\nfn main() { let xs = [10, 20]; put(xs[id(5)]) }\n"
        )
        .is_err()
    );

    let cases = [
        (
            "add_overflow",
            "fn id(x: int) -> int { x }\nfn main() { put(id(9223372036854775807) + id(1)) }\n",
            "オーバーフロー",
        ),
        (
            "neg_min_overflow",
            "fn id(x: int) -> int { x }\nfn main() { let m = -id(9223372036854775807) - 1; put(-m) }\n",
            "オーバーフロー",
        ),
        (
            "div_min_neg1_overflow",
            "type NonZero = int[x -> x != 0]\nfn id(x: int) -> int { x }\nfn nz_neg1() -> NonZero { -1 }\nfn main() { let m = -id(9223372036854775807) - 1; put(m / nz_neg1()) }\n",
            "オーバーフロー",
        ),
        (
            "float_div_by_zero",
            "fn fz(x: float) -> float { x }\nfn main() { put(10.0 / fz(0.0)) }\n",
            "0 で除算した",
        ),
        (
            "neg_int_exponent",
            "fn id(x: int) -> int { x }\nfn main() { put(2 ** id(-1)) }\n",
            "負の指数",
        ),
        (
            "str_slice_oob",
            "fn id(x: int) -> int { x }\nfn main() { put(slice('abc', 0, id(9))) }\n",
            "slice",
        ),
    ];

    let dir = make_temp_dir("traps");
    for (label, src, needle) in cases {
        let ev_err = hibana::eval(src).expect_err(label);
        assert!(
            ev_err.to_string().contains(needle),
            "[{label}] eval err: {ev_err}"
        );

        let js = hibana::to_js(src).expect("to_js trap");
        let (js_ok, _, js_err) = run_node_script(&dir, &format!("{label}.mjs"), &js);
        assert!(!js_ok, "[{label}] JS should fail");
        assert!(
            js_err.contains(needle),
            "[{label}] JS stderr mismatch: {js_err}"
        );

        let wasm = hibana::to_wasm(src).expect("to_wasm trap");
        let (wasm_ok, _, wasm_err) = run_wasm_main(&dir, &wasm);
        assert!(!wasm_ok, "[{label}] WASM should fail");
        assert!(
            wasm_err.contains(needle),
            "[{label}] WASM stderr mismatch: {wasm_err}"
        );

        let elf = hibana::to_native(src, TargetOs::LinuxX64).expect("to_native trap");
        let (elf_ok, _, elf_err) = run_linux_elf(&dir, &elf);
        assert!(!elf_ok, "[{label}] Native ELF64 should fail cleanly");
        assert!(
            elf_err.contains(needle),
            "[{label}] Native ELF64 stderr mismatch: {elf_err}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn wasm_library_mode_abi_glue_dts_and_boundary_rejections() {
    let lib_src = r#"
use std -> { Result, Ok, Err }
use std::build -> { Byte }

pub type Positive = int[x -> x > 0]

pub struct Summary {
    total: int,
    label: String,
}

fn internal_scale(x: int) -> int {
    x * 10
}

pub fn summarize(xs: Vec<int>, prefix: String) -> Summary with Console {
    let mut s = 0
    for x in xs {
        s = s + x
    }
    put(`log:{prefix}:{s}`)
    Summary { total: internal_scale(s), label: `{prefix}={s}` }
}

pub fn parse_positive(n: int) -> Result<Positive, String> with {} {
    refine<Positive>(n)
}

pub fn pack_bytes(a: int, b: int) -> Vec<Byte> with {} {
    let x: Byte = if 0 <= a && a <= 255 { a } else { 0 }
    let y: Byte = if 0 <= b && b <= 255 { b } else { 255 }
    [x, y, 42]
}
"#;

    let art = hibana::compile_wasm_library(
        lib_src,
        None,
        &[
            "summarize",
            "parse_positive",
            "pack_bytes",
            "internal_scale",
        ],
    )
    .expect("compile_wasm_library ok");
    assert!(art.wasm_bytes.starts_with(b"\0asm"));
    assert!(art.abi_json.contains("\"summarize\""));
    assert!(art.abi_json.contains("\"result\""));
    assert!(art.dts.contains("export function instantiate("));
    assert!(art.dts.contains("\"summarize\":"));
    assert!(
        art.dts
            .contains("{ ok: true; value: number } | { ok: false; error: string }")
    );

    let dir = make_temp_dir("wasm_lib");
    fs::write(dir.join("lib.wasm"), &art.wasm_bytes).expect("write lib.wasm");
    fs::write(dir.join("lib.mjs"), &art.js_glue).expect("write lib.mjs");

    let test_mjs = r#"
import { readFileSync } from "node:fs";
import { instantiate } from "./lib.mjs";

const logs = [];
const bytes = readFileSync(new URL("./lib.wasm", import.meta.url));
const api = await instantiate(bytes, {
  hibana: {
    print(msg) { logs.push(msg); },
  },
});

const sum = api.summarize([1, 2, 3, 4], "items");
const okRes = api.parse_positive(55);
const errRes = api.parse_positive(-3);
const packed = api.pack_bytes(7, 300);
const scaled = api.internal_scale(9);

console.log(JSON.stringify({ logs, sum, okRes, errRes, packed, scaled }));
"#;
    let (ok, stdout, stderr) = run_node_script(&dir, "check_lib.mjs", test_mjs);
    let _ = fs::remove_dir_all(&dir);
    assert!(ok, "node wasm lib failed: {stderr}");
    assert_eq!(
        stdout.trim(),
        r#"{"logs":["log:items:10"],"sum":{"total":100,"label":"items=10"},"okRes":{"ok":true,"value":55},"errRes":{"ok":false,"error":"細分化型の条件を満たさない"},"packed":[7,255,42],"scaled":90}"#
    );

    // 境界拒否規則の網羅検証
    let err_reserved =
        hibana::compile_wasm_library("fn memory() -> int { 1 }", None, &["memory"]).unwrap_err();
    assert!(err_reserved.to_string().contains("予約されている"));

    let err_dup =
        hibana::compile_wasm_library("fn f() -> int { 1 }", None, &["f", "f"]).unwrap_err();
    assert!(err_dup.to_string().contains("重複している"));

    let err_refined_param = hibana::compile_wasm_library(
        "pub type Pos = int[x -> x > 0]\npub fn f(x: Pos) -> int with {} { x }",
        None,
        &["f"],
    )
    .unwrap_err();
    assert!(err_refined_param.to_string().contains("細分化型"));
    assert!(err_refined_param.to_string().contains("refine<T>"));

    let err_nested_refined = hibana::compile_wasm_library(
        "pub type Pos = int[x -> x > 0]\npub struct Wrap { v: Pos }\npub fn f(w: Wrap) -> int with {} { w.v }",
        None,
        &["f"],
    )
    .unwrap_err();
    assert!(err_nested_refined.to_string().contains("細分化型"));

    let err_ref = hibana::compile_wasm_library(
        "pub fn f(r: Ref<int>) -> int with {} { read(r) }",
        None,
        &["f"],
    )
    .unwrap_err();
    assert!(err_ref.to_string().contains("未対応の型"));

    let err_in_result = hibana::compile_wasm_library(
        "use std -> { Result, Ok, Err }\npub fn f(r: Result<int, String>) -> int with {} { 0 }",
        None,
        &["f"],
    )
    .unwrap_err();
    assert!(err_in_result.to_string().contains("未対応の型"));

    let err_extern_ref = hibana::compile_wasm_library(
        "type Pos = int[x -> x > 0]\nextern 'env' { fn host() -> Pos with {} }\npub fn f() -> int with {} { host() }",
        None,
        &["f"],
    )
    .unwrap_err();
    assert!(err_extern_ref.to_string().contains("細分化型"));
}

#[test]
fn cli_hibana_build_and_std_build_fs_capabilities() {
    let bin = env!("CARGO_BIN_EXE_hibana");
    let root = workspace_root();
    let dir = make_temp_dir("cli_and_build_cap");

    // 1. `examples/first.hb` と `examples/build.hb` を一時ディレクトリに複製して `hibana build.hb` を実行
    let first_src = fs::read_to_string(root.join("examples/first.hb")).expect("read first.hb");
    let build_src = fs::read_to_string(root.join("examples/build.hb")).expect("read build.hb");
    fs::write(dir.join("first.hb"), &first_src).expect("copy first.hb");
    fs::write(dir.join("build.hb"), &build_src).expect("copy build.hb");

    let run_build_hb = Command::new(bin)
        .arg(dir.join("build.hb"))
        .output()
        .expect("run hibana build.hb");
    assert!(
        run_build_hb.status.success(),
        "hibana build.hb failed: {}",
        String::from_utf8_lossy(&run_build_hb.stderr)
    );
    let build_stdout = String::from_utf8_lossy(&run_build_hb.stdout);
    assert!(build_stdout.contains("js -> dist/first.mjs"));
    assert!(build_stdout.contains("wasm -> dist/first.wasm"));
    assert!(build_stdout.contains("native -> dist/first"));

    let want_first = hibana::eval_with_dir(&first_src, Some(&dir))
        .expect("eval first")
        .stdout;
    let dist_native_out = Command::new(dir.join("dist/first"))
        .output()
        .expect("run dist/first");
    assert!(dist_native_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&dist_native_out.stdout),
        want_first,
        "build.hb generated native ELF output mismatch"
    );

    // 2. `hibana build` CLI サブコマンドで 4 ターゲット + ライブラリ WASM を直接出力
    for (target, out_name) in [
        ("js", "cli_out/first.mjs"),
        ("wasm", "cli_out/first.wasm"),
        ("linux-x64", "cli_out/first_linux"),
        ("windows-x64", "cli_out/first_win.exe"),
    ] {
        let st = Command::new(bin)
            .args(["build", "first.hb", "--target", target, "-o", out_name])
            .current_dir(&dir)
            .output()
            .expect("hibana build cli");
        assert!(
            st.status.success(),
            "hibana build --target {target} failed: {}",
            String::from_utf8_lossy(&st.stderr)
        );
        assert!(dir.join(out_name).exists(), "missing artifact {out_name}");
    }
    let exe_bytes = fs::read(dir.join("cli_out/first_win.exe")).expect("read first_win.exe");
    assert_eq!(&exe_bytes[0..2], b"MZ");

    // 3. `hibana test` 内での `with Fs(...)` / `with Env(...)` モック差し替え（実ディスク書き込みゼロで検証）
    let mock_test_src = r#"
use std -> { assert_eq }
use std::fs
use std::fs -> { Fs }
use std::env
use std::env -> { Env }

struct MockFs {
    sink: Ref<String>,
}

impl Fs for MockFs {
    fn write_bytes(self, path: String, bytes: Vec<int>) {
        let b0 = if len(bytes) > 0 { bytes[0] } else { -1 }
        write(self.sink, `{path}:{len(bytes)}:{b0}`)
    }
    fn read_text(self, path: String) -> String {
        `mock-read:{path}`
    }
    fn write_text(self, path: String, text: String) {
        write(self.sink, `{path}={text}`)
    }
}

fn emit_header(dest: String) with Fs(f) {
    fs::write_bytes(dest, [72, 66, 50])
}

test 'mock Fs and Env capabilities in memory' {
    let logged = new_ref('')
    let mfs = MockFs { sink: logged }
    with Fs(mfs) {
        emit_header('virtual/out.bin')
        assert_eq(read(logged), 'virtual/out.bin:3:72')
        assert_eq(fs::read_text('in.txt'), 'mock-read:in.txt')
        fs::write_text('out.txt', 'hello')
        assert_eq(read(logged), 'out.txt=hello')
    }
    with Env(fn() -> Vec<String> { ['--check', 'draft.txt'] }) {
        assert_eq(env::args(), ['--check', 'draft.txt'])
    }
}
"#;
    let summary = hibana::run_tests(mock_test_src).expect("run_tests mock Fs");
    assert_eq!(summary.passed, 1);
    assert_eq!(summary.total, 1);

    // 4. `main` が未処理の `Build` を要求したまま JS/WASM/Native へコンパイルしようとした場合は静的に拒否、WASM は未処理の `Fs`/`Env` も拒否
    assert!(hibana::to_js(&build_src).is_err());
    assert!(hibana::to_wasm(&build_src).is_err());
    assert!(hibana::to_native(&build_src, TargetOs::LinuxX64).is_err());
    assert!(hibana::to_wasm("use std::env\nfn main() { put(env::args()) }\n").is_err());
    assert!(hibana::to_wasm("use std::fs\nfn main() { put(fs::read_text('a')) }\n").is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn quick_optimizer_proof_cache_regalloc_verifier_and_fib30_speedup() {
    let opt_src = r#"
fn square_plus_one(x: int[k -> -7319 <= k && k <= 7319]) -> int {
    x * x + 1
}

fn main() {
    let folded = 10 + 20 * 3
    if false {
        put(999999)
    } else {
        put(square_plus_one(12) + folded)
    }
}
"#;

    let before_first = hibana::proof_cache_stats();
    let (_, opt_stats) =
        hibana::compile_to_core_with_opt_stats(opt_src, None).expect("compile opt_src #1");
    assert!(
        opt_stats.inlined_calls >= 1,
        "expected pure small fn inlining, got {opt_stats:?}"
    );
    assert!(
        opt_stats.folded_exprs >= 1,
        "expected constant folding, got {opt_stats:?}"
    );
    assert!(
        opt_stats.eliminated_branches >= 1,
        "expected dead branch elimination, got {opt_stats:?}"
    );

    let after_first = hibana::proof_cache_stats();
    let first_misses = after_first.misses.saturating_sub(before_first.misses);
    assert!(
        first_misses > 0,
        "first compile of unique predicate should populate proof cache: {before_first:?} -> {after_first:?}"
    );

    // 同一ソース 2 回目のコンパイルでは Early Cutoff 証明キャッシュが全クエリでヒットする
    let _ = hibana::compile_to_core(opt_src).expect("compile opt_src #2");
    let after_second = hibana::proof_cache_stats();
    assert!(
        after_second.hits.saturating_sub(after_first.hits) >= first_misses,
        "second compile must hit proof cache on all cached obligations: {after_first:?} -> {after_second:?}"
    );

    // fib(30) (~269万回再帰呼び出し): コンパイル時間・自己検算統計・Eval 比のネイティブ実行高速化を実測
    let fib_src = r#"
type FibN = int[n -> 0 <= n && n <= 35]
type FibOut = int[r -> 0 <= r && r <= 20000000]

fn fib(n: FibN) -> FibOut {
    if n <= 1 {
        n
    } else {
        let a = fib(n - 1)
        let b = fib(n - 2)
        if a + b <= 20000000 { a + b } else { 20000000 }
    }
}

fn main() {
    put(fib(30))
}
"#;
    // Proof cache 温め後に純粋な `Source -> x86-64 ELF64` コンパイルレイテンシを計測
    let _ = hibana::compile_to_core(fib_src).expect("warmup proof cache");
    let t_compile = Instant::now();
    let (elf_bytes, native_stats) =
        hibana::to_native_with_stats(fib_src, None, TargetOs::LinuxX64).expect("compile fib30 elf");
    let compile_ms = t_compile.elapsed().as_secs_f64() * 1000.0;

    assert!(
        native_stats.verify.checked_functions >= 15
            && native_stats.verify.checked_instructions > 500,
        "Rideau & Leroy self-verifier must audit all user + runtime functions: {native_stats:?}"
    );
    assert!(
        compile_ms < 500.0,
        "1-Walk Quick + Linear Scan compile should be fast: {compile_ms:.2} ms"
    );

    let fib_core = hibana::compile_to_core(fib_src).expect("fib_core");
    let t_eval = Instant::now();
    let ev_out = hibana::core::validate::validate_program(&fib_core)
        .and_then(|()| hibana_eval::eval_program(&fib_core))
        .expect("eval fib(30)");
    let eval_ms = t_eval.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(ev_out.stdout, "832040\n");

    let dir = make_temp_dir("fib30_bench");
    let bin_path = dir.join("fib30");
    hibana::write_artifact_file(&bin_path, &elf_bytes, true).expect("write fib30 elf");
    let t_native = Instant::now();
    let out = Command::new(&bin_path).output().expect("run fib30 elf");
    let native_ms = t_native.elapsed().as_secs_f64() * 1000.0;
    let _ = fs::remove_dir_all(&dir);

    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "832040\n");
    let speedup = eval_ms / native_ms.max(0.05);
    eprintln!(
        "[Phase 5 Bench] fib(30): compile={compile_ms:.2}ms, eval={eval_ms:.2}ms, linux-x64-elf={native_ms:.2}ms, speedup={speedup:.1}x, elf_size={}B",
        elf_bytes.len()
    );
    assert!(
        speedup >= 25.0,
        "expected major native speedup over AST/Core interpreter, got {speedup:.1}x (eval={eval_ms:.2}ms, native={native_ms:.2}ms)"
    );
}

#[test]
fn windows_pe64_cross_output_structure_iat_and_objdump_disassembly() {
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

    // 2. ホストに `objdump` が存在する場合は PE32+ ヘッダ解析・インポート表・x86-64 逆アセンブルも外部ツール検算
    let objdump = Path::new("/run/current-system/sw/bin/objdump");
    if objdump.exists() {
        let dir = make_temp_dir("pe_objdump");
        let exe_path = dir.join("first.exe");
        fs::write(&exe_path, &pe).expect("write first.exe");

        let p_out = Command::new(objdump)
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

        let d_out = Command::new(objdump)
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
}
