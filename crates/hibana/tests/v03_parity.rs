//! Hibana v0.3 言語サーフェス統合検証スイート（4 バックエンド完全一致 + 静的検査網羅）:
//! 1. UFCS（組込関数・関連関数・`trait` メソッド・自由関数・`std` 高階関数チェーン・細分化述語内 `xs.len()`）
//! 2. シングルクォート `'...'` 統一とダブルクォート `"..."` 廃止エラー
//! 3. `trait` と `capability` の完全分離 + マルチ操作 `with ... in { ... }` ハンドラ + `<R: Capability>`
//! 4. ブレースラムダ `{ x -> ... }` / `{ -> ... }` 統一と式の `fn(...)` 廃止エラー
//! 5. `Result` / `Option` と `Fail<E>` の `?`・`? { ... }`・`try { ... }` 統合（高階クロージャ貫通・自動捕捉・ルート未捕捉停止）
//! 6. クロージャ内からの外側 `let mut` 再代入禁止と `Ref::new` / `.get()` / `.set()` / `.update()`
//! 7. `Fs::read_text` / `Fs::write_text` / `Fs::write_bytes` の `Result<..., String>` 化（成功/失敗の 3 バックエンド一致）

use hibana::{TargetOs, emit_wasm_main_runner_mjs};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hibana_v03_parity_{tag}_{}_{}",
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

fn assert_four_backends_ok(tag: &str, src: &str, expected: &str) {
    let ev = hibana::eval(src).unwrap_or_else(|e| panic!("[{tag}] eval failed: {e}"));
    assert_eq!(ev.stdout, expected, "[{tag}] eval stdout mismatch");

    let dir = make_temp_dir(tag);
    let js = hibana::to_js(src).unwrap_or_else(|e| panic!("[{tag}] to_js failed: {e}"));
    let (js_ok, js_out, js_err) = run_node_script(&dir, "app.mjs", &js);
    assert!(js_ok, "[{tag}] JS execution failed: {js_err}\nJS:\n{js}");
    assert_eq!(js_out, expected, "[{tag}] JS stdout mismatch");

    let wasm = hibana::to_wasm(src).unwrap_or_else(|e| panic!("[{tag}] to_wasm failed: {e}"));
    let (wasm_ok, wasm_out, wasm_err) = run_wasm_main(&dir, &wasm);
    assert!(wasm_ok, "[{tag}] WASM execution failed: {wasm_err}");
    assert_eq!(wasm_out, expected, "[{tag}] WASM stdout mismatch");

    let elf = hibana::to_native(src, TargetOs::LinuxX64)
        .unwrap_or_else(|e| panic!("[{tag}] to_native failed: {e}"));
    let (elf_ok, elf_out, elf_err) = run_linux_elf(&dir, &elf);
    let _ = fs::remove_dir_all(&dir);
    assert!(elf_ok, "[{tag}] Native ELF64 execution failed: {elf_err}");
    assert_eq!(elf_out, expected, "[{tag}] Native ELF64 stdout mismatch");
}

#[test]
fn v03_full_surface_four_backend_parity_and_fmt_idempotency() {
    let src = r#"
use std -> *
use std::math

pub type NonEmpty<T> = Vec<T>[xs -> xs.len() > 0]

pub struct Score(int)

pub trait Summary {
    fn label(self) -> String with {}
}

impl Summary for Score {
    fn label(self) -> String {
        `score={self.0}`
    }
}

pub capability Store {
    fn load(key: String) -> Option<String> with {}
    fn save(key: String, val: String) with {}
}

fn add_bonus(n: int, bonus: int) -> int {
    n + bonus
}

// クロージャ内部の `?` が `map` (`<R: Capability>`) を貫通し、関数の `Result` 戻り値で自動捕捉される
fn parse_scores(raw_csv: String, bonus: int) -> Result<Vec<int>, String> {
    let parts = raw_csv.split(',')
    let nums = parts.map({ token ->
        let trimmed = token.trim()
        let v = trimmed.parse_int() ? { e -> `bad-int({trimmed}):{e}` }
        v.add_bonus(bonus)
    })
    Ok(nums)
}

// `Option?` と `? { -> err }` の変換
fn load_and_double(key: String) -> Result<int, String> with Store {
    let raw = Store::load(key) ? { -> `missing:{key}` }
    let n = raw.trim().parse_int()?
    Store::save(key, (n * 2).to_string())
    Ok(n * 2)
}

fn head_item<T>(xs: NonEmpty<T>) -> T {
    xs[0]
}

fn main() {
    // 1. UFCS チェーン + 自由関数 + trait メソッド + put UFCS
    let ok_scores = ' 10 , 20 , 30 '.parse_scores(5)
    ok_scores.put()
    let bad_scores = '10, xyz, 30'.parse_scores(5)
    bad_scores.put()

    let total = [1, 2, 3, 4, 5]
        .filter({ x -> x % 2 == 1 })
        .map({ x -> x * 10 })
        .fold(0, { acc, x -> acc + x })
    Score(total).label().put()

    // 2. マルチ操作 capability + Ref::new / .get() / .set() / .update()
    let saved = Ref::new('')
    let calls = Ref::new(0)
    with Store {
        load(k) -> {
            calls.update({ c -> c + 1 })
            if k == 'alpha' { Some(' 21 ') } else { None }
        },
        save(k, v) -> saved.set(`{k}={v}`),
    } in {
        load_and_double('alpha').put()
        saved.get().put()
        load_and_double('beta').put()
        calls.get().put()
    }

    // 3. `try { ... }` ブロックと `Option` ヘルパ (`get`, `first`, `last`)
    let items: NonEmpty<int> = [100, 200, 300]
    items.head_item().put()
    items.first().put()
    items.last().put()
    items.get(1).put()
    items.get(9).unwrap_or(-1).put()

    let local_try = try {
        let a = items.get(2) ? { -> 'oob' }
        let b = '15'.parse_int()?
        a + b
    }
    local_try.put()

    let failed_try = try {
        let a = items.get(99) ? { -> 'oob-99' }
        a + 1
    }
    failed_try.put()

    // 4. math UFCS
    math::sqrt(16.0).floor().put()
}
"#;

    let expected = "\
std::Ok([15, 25, 35])
std::Err(\"bad-int(xyz):整数として読めない\")
score=90
std::Ok(42)
alpha=42
std::Err(\"missing:beta\")
2
100
std::Some(100)
std::Some(300)
std::Some(200)
-1
std::Ok(315)
std::Err(\"oob-99\")
4
";
    assert_four_backends_ok("v03_full_surface", src, expected);

    // フォーマッタの完全べき等性と整形後ソースでの 4 バックエンド一致
    let fmt1 = hibana::format_source(src).expect("format v03 src");
    let fmt2 = hibana::format_source(&fmt1).expect("format v03 src twice");
    assert_eq!(fmt1, fmt2, "v0.3 formatter must be strictly idempotent");
    assert_four_backends_ok("v03_full_surface_formatted", &fmt1, expected);
}

#[test]
fn v03_root_unhandled_fail_aborts_cleanly_across_four_backends() {
    let src = r#"
use std -> *

fn main() {
    'before'.put()
    let _n = 'not_an_int'.parse_int()?
    'after'.put()
}
"#;
    let dir = make_temp_dir("root_fail");

    let ev_err = hibana::eval(src).expect_err("eval should fail on root ?");
    assert!(ev_err.to_string().contains("整数として読めない"));

    let js = hibana::to_js(src).expect("to_js root ?");
    let (js_ok, js_out, js_err) = run_node_script(&dir, "root_fail.mjs", &js);
    assert!(!js_ok);
    assert_eq!(js_out, "before\n");
    assert!(js_err.contains("整数として読めない"), "js_err: {js_err}");

    let wasm = hibana::to_wasm(src).expect("to_wasm root ?");
    let (wasm_ok, wasm_out, wasm_err) = run_wasm_main(&dir, &wasm);
    assert!(!wasm_ok);
    assert_eq!(wasm_out, "before\n");
    assert!(
        wasm_err.contains("整数として読めない"),
        "wasm_err: {wasm_err}"
    );

    let elf = hibana::to_native(src, TargetOs::LinuxX64).expect("to_native root ?");
    let (elf_ok, elf_out, elf_err) = run_linux_elf(&dir, &elf);
    let _ = fs::remove_dir_all(&dir);
    assert!(!elf_ok);
    assert_eq!(elf_out, "before\n");
    assert!(elf_err.contains("整数として読めない"), "elf_err: {elf_err}");
}

#[test]
fn v03_fs_result_error_handling_three_backends() {
    let bin = env!("CARGO_BIN_EXE_hibana");
    let dir = make_temp_dir("fs_result");
    let src = r#"
use std -> *
use std::fs -> { Fs }

fn main() {
    let missing = Fs::read_text('nonexistent_file_v03.txt')
    match missing {
        Ok(_) -> 'unexpected-ok'.put(),
        Err(_) -> 'caught-missing-file'.put(),
    }
    Fs::write_text('hello.txt', 'v0.3-io')?
    let read_back = Fs::read_text('hello.txt')?
    read_back.put()
}
"#;
    let hb_path = dir.join("fs_res.hb");
    fs::write(&hb_path, src).unwrap();

    let eval_cmd = Command::new(bin)
        .arg(&hb_path)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        eval_cmd.status.success(),
        "eval stderr: {}",
        String::from_utf8_lossy(&eval_cmd.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&eval_cmd.stdout),
        "caught-missing-file\nv0.3-io\n"
    );

    let js = hibana::to_js(src).expect("to_js fs_res");
    let (js_ok, js_out, js_err) = run_node_script(&dir, "fs_res.mjs", &js);
    assert!(js_ok, "js stderr: {js_err}");
    assert_eq!(js_out, "caught-missing-file\nv0.3-io\n");

    let elf = hibana::to_native(src, TargetOs::LinuxX64).expect("to_native fs_res");
    let (elf_ok, elf_out, elf_err) = run_linux_elf(&dir, &elf);
    let _ = fs::remove_dir_all(&dir);
    assert!(elf_ok, "elf stderr: {elf_err}");
    assert_eq!(elf_out, "caught-missing-file\nv0.3-io\n");
}

#[test]
fn v03_static_rejections_for_deprecated_and_invalid_constructs() {
    let cases: &[(&str, &str)] = &[
        // 1. ダブルクォート文字列の廃止
        (
            "fn main() { let s = \"hello\" }\n",
            "文字列リテラルには '...' を使ってください",
        ),
        // 2. 式位置の fn(...) ラムダの廃止
        (
            "fn main() { let f = fn(x: int) -> int { x + 1 } }\n",
            "{ x -> ... }",
        ),
        // 3. trait を with 節に使うことの禁止
        (
            "trait Show { fn show(self) -> String }\nfn f() with Show {}\nfn main() {}\n",
            "Show は trait です。with 節には capability のみ指定できます",
        ),
        // 4. capability を impl や型パラメータ境界に使うことの禁止
        (
            "capability Log { fn log(m: String) }\nimpl Log for int { fn log(self, m: String) {} }\nfn main() {}\n",
            "Log は capability のため impl できません",
        ),
        (
            "capability Log { fn log(m: String) }\nfn f<T: Log>(x: T) {}\nfn main() {}\n",
            "Log は capability です。型パラメータのトレイト境界には指定できません",
        ),
        // 5. 旧 `<R: Effect>` の廃止
        (
            "fn apply<R: Effect>(f: () -> int with R) -> int with R { f() }\nfn main() {}\n",
            "<R: Capability>",
        ),
        // 6. マルチ操作 capability ハンドラの操作不足検査
        (
            "capability Kv { fn get(k: String) -> String\n fn set(k: String, v: String) }\nfn main() {\n    with Kv { get(k) -> k } in { () }\n}\n",
            "操作 set が with ハンドラで提供されていません",
        ),
        // 7. クロージャ内から外側の let mut 変数への再代入禁止
        (
            "fn main() {\n    let mut x = 1\n    let f = { -> x = 2 }\n    f()\n}\n",
            "外側の let mut 変数 x は書き換えられません",
        ),
        // 8. 旧 new_ref / read / write の廃止診断
        ("fn main() { let r = new_ref(0) }\n", "Ref::new"),
        (
            "fn main() { let r = Ref::new(0); put(read(r)) }\n",
            ".get()",
        ),
        ("fn main() { let r = Ref::new(0); write(r, 1) }\n", ".set("),
    ];

    for (code, expected_msg) in cases {
        let err = hibana::compile_to_core(code).unwrap_err();
        assert!(
            err.to_string().contains(expected_msg),
            "expected `{expected_msg}` for code:\n{code}\ngot error: {err}"
        );
    }
}
