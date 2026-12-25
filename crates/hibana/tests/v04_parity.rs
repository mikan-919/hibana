//! Hibana v0.4 全 6 トラック統合検証スイート（4 バックエンド完全一致 + 静的検査・CLI 実行網羅）:
//! 1. 【CRITICAL】単相化 `EffectOpId` 効果ディスパッチ（異種 `Fail<int>` / `Fail<String>` ハンドラ非混線・ルート任意 `Fail<E>` 安全停止・ジェネリック `capability` 型置換と曖昧性拒否）
//! 2. 字句・構文・UFCS・型推論摩擦の解消（指数表記 `float`・改行先頭 `?` と `fmt` 冪等性・複合代入 `+=..%=`・構造体の関数型フィールド `s.cb(...)`・型引数付き UFCS `x.f<T>(...)`・ローカル引数型省略ラムダ推論）
//! 3. `Vec::push` Tail-Claim 容量管理による値意味論維持・償却 $O(1)$ 追記（30,000 要素線形追記 + 分岐永続性不変条件）
//! 4. 数値・数学・文字列・UTF-8・標準ライブラリ（`to_float`, `parse_float`, `abs`, `math::{abs_float, ceil, round}`, `char_from_code`, `ends_with`, `.contains`, `index_of`, `replace`, `join_str`, `to_utf8_bytes`, `from_utf8_bytes`, `Option`/`Result` 補助, `Ord` for `String`/`bool`, 永続 `Map`/`Set`, `Stderr::eprintln`）
//! 5. CLI ホストケイパビリティ（`Stderr::eprintln`, `Env::{var, exit}`, `Fs::{read_bytes, exists}` の Eval / Node.js / Linux ELF64 & Windows PE32+ 一致）

mod common;

use hibana::{TargetOs, emit_wasm_main_runner_mjs};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hibana_v04_parity_{tag}_{}_{}",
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

fn assert_four_backends_io(tag: &str, src: &str, want_out: &str, want_err: &str) {
    let ev = hibana::eval(src).unwrap_or_else(|e| panic!("[{tag}] eval failed: {e}"));
    assert_eq!(ev.stdout, want_out, "[{tag}] eval stdout mismatch");
    assert_eq!(ev.stderr, want_err, "[{tag}] eval stderr mismatch");
    assert_eq!(ev.exit_code, None, "[{tag}] eval unexpected exit_code");

    let dir = make_temp_dir(tag);
    let js = hibana::to_js(src).unwrap_or_else(|e| panic!("[{tag}] to_js failed: {e}"));
    let (js_ok, js_out, js_err) = run_node_script(&dir, "app.mjs", &js);
    assert!(js_ok, "[{tag}] JS execution failed: {js_err}\nJS:\n{js}");
    assert_eq!(js_out, want_out, "[{tag}] JS stdout mismatch");
    assert_eq!(js_err, want_err, "[{tag}] JS stderr mismatch");

    let wasm = hibana::to_wasm(src).unwrap_or_else(|e| panic!("[{tag}] to_wasm failed: {e}"));
    let (wasm_ok, wasm_out, wasm_err) = run_wasm_main(&dir, &wasm);
    assert!(wasm_ok, "[{tag}] WASM execution failed: {wasm_err}");
    assert_eq!(wasm_out, want_out, "[{tag}] WASM stdout mismatch");
    assert_eq!(wasm_err, want_err, "[{tag}] WASM stderr mismatch");

    let native_run = common::compile_both_and_run_host_native(&dir, "app", src, None, &[]);
    let _ = fs::remove_dir_all(&dir);
    if let Some((nat_ok, nat_code, nat_out, nat_err)) = native_run {
        assert!(
            nat_ok,
            "[{tag}] Native execution failed (code={nat_code:?}): {nat_err}"
        );
        assert_eq!(nat_code, Some(0));
        assert_eq!(nat_out, want_out, "[{tag}] Native stdout mismatch");
        assert_eq!(nat_err, want_err, "[{tag}] Native stderr mismatch");
    }
}

fn assert_four_backends_trap(tag: &str, src: &str, needle: &str) {
    let ev_err = hibana::eval(src).expect_err(tag);
    assert!(
        ev_err.to_string().contains(needle),
        "[{tag}] eval err mismatch: {ev_err} (expected {needle})"
    );

    let dir = make_temp_dir(tag);
    let js = hibana::to_js(src).unwrap_or_else(|e| panic!("[{tag}] to_js failed: {e}"));
    let (js_ok, _, js_err) = run_node_script(&dir, "trap.mjs", &js);
    assert!(!js_ok, "[{tag}] JS should fail");
    assert!(
        js_err.contains(needle),
        "[{tag}] JS stderr mismatch: {js_err}"
    );

    let wasm = hibana::to_wasm(src).unwrap_or_else(|e| panic!("[{tag}] to_wasm failed: {e}"));
    let (wasm_ok, _, wasm_err) = run_wasm_main(&dir, &wasm);
    assert!(!wasm_ok, "[{tag}] WASM should fail");
    assert!(
        wasm_err.contains(needle),
        "[{tag}] WASM stderr mismatch: {wasm_err}"
    );

    if let Some((nat_ok, nat_code, _, nat_err)) =
        common::compile_both_and_run_host_native(&dir, "trap", src, None, &[])
    {
        assert!(!nat_ok, "[{tag}] Native should fail");
        assert_eq!(nat_code, Some(1));
        assert!(
            nat_err.contains(needle),
            "[{tag}] Native stderr mismatch: {nat_err}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn track1_monomorphized_fail_and_generic_capability_four_backend_parity() {
    let src = r#"
use std -> *

pub capability Ask<T> {
    fn ask() -> T with {}
}

pub capability Boxed<A> {
    fn fetch(seed: int) -> A with {}
}

fn might_fail_str(flag: bool) -> int with Fail<String> {
    if flag {
        Fail::fail('str-boom')
    }
    100
}

fn might_fail_int(flag: bool) -> int with Fail<int> {
    if flag {
        Fail::fail(404)
    }
    200
}

// 内側関数は Result<int, int> (= Fail<int> を自動捕捉) だが、外側の Fail<String> は誤捕捉せず素通りしなければならない
fn inner_int_boundary(trigger_str: bool, trigger_int: bool) -> Result<int, int> with Fail<String> {
    let a = might_fail_str(trigger_str)
    let b = might_fail_int(trigger_int)
    Ok(a + b)
}

fn read_both() -> String with Ask<int>, Ask<String> {
    let n: int = Ask::ask()
    let s = Ask::ask<String>()
    `{s}:{n}`
}

fn main() {
    // 1. Fail<int> だけ発火 -> 内側 Result<int, int> で捕捉
    let r1: Result<Result<int, int>, String> = try { inner_int_boundary(false, true) }
    put(r1)

    // 2. Fail<String> が発火 -> 内側 Fail<int> ハンドラを貫通して外側 try (Fail<String>) で安全捕捉（Type Confusion ゼロ）
    let r2: Result<Result<int, int>, String> = try { inner_int_boundary(true, false) }
    put(r2)

    // 3. 明示的 `with Fail<int>` ハンドラの内側で `Fail<String>` を送出しても誤捕捉しない
    let r3: Result<int, String> = try {
        with Fail<int> {
            fail(code) -> exit (-code),
        } in {
            might_fail_str(true) + 1
        }
    }
    put(r3)

    // 4. ジェネリック capability 単一具体型 & 複数具体型の同時スコープ分離
    let single = with Ask<String> { ask() -> 'hello-cap' } in {
        Ask::ask().to_upper_marker()
    }
    put(single)

    let dual = with Ask<int> { ask() -> 2026 }, Ask<String> { ask() -> 'hibana' } in {
        read_both()
    }
    put(dual)

    let boxed = with Boxed<Pair<String, int>> {
        fetch(seed) -> Pair { first: 'ok', second: seed * 3 },
    } in {
        let p = Boxed::fetch(7)
        `{p.first}={p.second}`
    }
    put(boxed)
}

fn to_upper_marker(s: String) -> String {
    `[{s}:{s.len()}]`
}
"#;
    let expected = "\
std::Ok(std::Err(404))
std::Err(\"str-boom\")
std::Err(\"str-boom\")
[hello-cap:9]
hibana:2026
ok=21
";
    assert_four_backends_io("track1_generic_cap_fail", src, expected, "");

    // ルート main での未捕捉非 String Fail<int> が全 4 バックエンドで安全にエラー表示停止すること
    let root_int_fail_src = r#"
use std -> { Result, Err }

fn fail_code() -> Result<int, int> {
    Err(503)
}

fn main() {
    put(fail_code()?)
}
"#;
    assert_four_backends_trap("track1_root_int_fail", root_int_fail_src, "503");

    // 同一ジェネリック capability の複数型引数がスコープにあり期待型からも一意に決まらない場合はコンパイルエラー
    let ambiguous_src = r#"
capability Ask<T> {
    fn ask() -> T
}

fn amb() -> int with Ask<int>, Ask<String> {
    let _x = Ask::ask()
    0
}

fn main() {}
"#;
    assert!(
        hibana::compile_to_core(ambiguous_src).is_err(),
        "ambiguous generic capability call without type argument or expected type must be rejected"
    );
}

#[test]
fn track2_syntax_ufcs_and_lambda_inference_four_backend_parity() {
    let src = r#"
use std -> *

struct CallbackBox {
    scale: int,
    cb: (int, int) -> int,
}

fn pick_second<T>(base: int, val: T) -> Pair<int, T> {
    Pair { first: base, second: val }
}

fn step_parse(raw: String) -> Result<int, String> {
    let n = raw
        .trim()
        .parse_int()
        ? { e -> `bad({raw.trim()}):{e}` }
    Ok(n * 2)
}

fn main() {
    // 1. 指数表記 float リテラル + メソッド呼び出し非干渉
    let f1 = 1e-3
    let f2 = 2.5e+4
    let f3 = 1_000e-2
    let f4 = 1E2
    put(`{f1},{f2},{f3},{f4},{1.to_string()}`)

    // 2. 改行先頭 `?` チェーン
    put(step_parse(' 21 '))
    put(step_parse(' nope '))

    // 3. 複合代入演算子 (+=, -=, *=, /=, %=)
    let mut n = 10
    n += 5
    n *= 4
    n -= 6
    n /= 3
    n %= 5
    let mut acc_f = 1.5
    acc_f += 2.25
    acc_f *= 2.0
    let mut tag = 'hi'
    tag += '-hibana'
    put(`{n},{acc_f},{tag}`)

    // 4. 構造体の関数型フィールド直接呼び出し `s.cb(a, b)`
    let cbox = CallbackBox {
        scale: 10,
        cb: { a: int, b: int -> a * 100 + b },
    }
    put(cbox.cb(3, 7) + cbox.scale)

    // 5. 型引数付き UFCS `x.f<T>(...)` / `x.f::<T>(...)` と比較演算子との非干渉
    let p1 = 42.pick_second<String>('spark')
    let p2 = 7.pick_second::<bool>(true)
    let cmp_ok = p1.first < 100 && 200 > (p1.first)
    put(`{p1.first}:{p1.second},{p2.first}:{p2.second},{cmp_ok}`)

    // 6. ローカル変数束縛の引数型省略ラムダ推論
    let trim_len = { s -> s.trim().len() }
    let lens = [' a ', '  bcd', 'ef '].map(trim_len)
    let add_pair = { acc, x -> acc + x * 10 }
    let total = [1, 2, 3].fold(5, add_pair)
    let direct_fn = { k -> k + 99 }
    put(`{lens},{total},{direct_fn(1)}`)
}
"#;
    let expected = "\
0.001,25000,10,100,1
std::Ok(42)
std::Err(\"bad(nope):整数として読めない\")
3,7.5,hi-hibana
317
42:spark,7:true,true
[1, 3, 2],65,100
";
    assert_four_backends_io("track2_syntax_ufcs_lambda", src, expected, "");

    // フォーマッタ冪等性検証（指数表記・改行先頭 `?`・複合代入・型引数 UFCS）
    let fmt1 = hibana::format_source(src).expect("format pass 1");
    let fmt2 = hibana::format_source(&fmt1).expect("format pass 2");
    assert_eq!(fmt1, fmt2, "v0.4 formatter must be idempotent");
    let ev_after_fmt = hibana::eval(&fmt1).expect("formatted v0.4 code must compile and eval");
    assert_eq!(ev_after_fmt.stdout, expected);

    // 不正な指数リテラルと細分化型に対する危険な複合代入は静的に拒否されること
    for bad in [
        "fn main() { let x = 1e }\n",
        "fn main() { let x = 1e+ }\n",
        "fn main() { let x = 2.5e- }\n",
        "fn main() { let mut p: int[x -> x > 0] = 5; p -= 10; put(p) }\n",
    ] {
        assert!(
            hibana::compile_to_core(bad).is_err(),
            "expected compile error for: {bad}"
        );
    }
}

#[test]
fn track3_vec_push_amortized_o1_and_persistent_branching_four_backend_parity() {
    let src = r#"
use std::build -> { Byte }

fn main() {
    // 1. 50,000 要素の単一進行 `xs = xs.push(i)`（8B ストライド Vec<int> & 1B ストライド Vec<Byte>）
    let mut xs: Vec<int> = []
    let mut bs: Vec<Byte> = []
    let mut i: int[k -> k >= 0] = 0
    while i < 50000 {
        xs = xs.push(i)
        let rem = i % 251
        let b: Byte = if 0 <= rem && rem <= 255 { rem } else { 0 }
        bs = bs.push(b)
        i += 1
    }

    // 2. 途中スナップショットからの多分岐で永続値意味論が 100% 維持されること
    let snap = [10, 20].push(30)
    let branch_a = snap.push(40).push(50)
    let branch_b = snap.push(99)

    let mut b_snap: Vec<Byte> = [1, 2]
    b_snap = b_snap.push(3)
    let b_a = b_snap.push(4)
    let b_b = b_snap.push(9)

    if xs.len() == 50000 && bs.len() == 50000 {
        put(`{xs.len()},{xs[0]},{xs[49999]},{bs[0]},{bs[49999]}`)
    }
    put(`{snap},{branch_a},{branch_b}`)
    put(`{b_snap},{b_a},{b_b}`)
}
"#;
    let expected = "\
50000,0,49999,0,50
[10, 20, 30],[10, 20, 30, 40, 50],[10, 20, 30, 99]
[1, 2, 3],[1, 2, 3, 4],[1, 2, 3, 9]
";
    let t0 = Instant::now();
    assert_four_backends_io("track3_vec_tail_claim", src, expected, "");
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(
        elapsed_ms < 15_000.0,
        "30,000-element Vec::push across all 4 backends took too long ({elapsed_ms:.1} ms)"
    );
}

#[test]
fn track4_stdlib_math_utf8_collections_and_stderr_four_backend_parity() {
    let src = r#"
use std -> *
use std::math
use std::collections -> { Map, Set }

fn main() {
    // 1. 数値・数学 (to_float, parse_float, abs, math::{abs_float, ceil, round})
    let non_neg: int[r -> r >= 0] = abs(-42)
    put(`{non_neg},{42.to_float() + 0.5}`)
    put(`{parse_float('3.25')},{parse_float('-1.5e2')},{parse_float('-0.0')}`)
    put(`{parse_float('')},{parse_float('1.')},{parse_float('.5')},{parse_float('1e999')},{parse_float('NaN')}`)
    put(`{math::abs_float(-3.5)},{math::abs_float(-0.0)}`)
    put(`{math::ceil(2.1)},{math::ceil(-2.1)},{math::ceil(-0.0)}`)
    put(`{math::round(2.5)},{math::round(-2.5)},{math::round(2.4)},{math::round(-0.5)},{math::round(0.49999999999999994)}`)

    // 2. 文字列・UTF-8 (char_from_code, ends_with, contains, index_of, replace, join_str, to_utf8_bytes, from_utf8_bytes)
    put(`{char_from_code(65)},{char_from_code(28779)},{char_from_code(128293)}`)
    put(`{char_from_code(-1)},{char_from_code(55296)},{char_from_code(1114112)}`)
    let text = 'あいう火花コンパイラ'
    put(`{text.ends_with('コンパイラ')},{text.ends_with('火花')},{text.contains('火花')},{text.contains('水')}`)
    put(`{text.index_of('火花')},{text.index_of('存在しない')},{text.index_of('')}`)
    put('a--b--c'.replace('--', '/'))
    put('ab'.replace('', '.'))
    put(['x', 'y', 'z'].join_str('|'))

    let utf8 = 'A火🔥'.to_utf8_bytes()
    put(`{utf8.len()},{from_utf8_bytes(utf8)}`)
    put(`{from_utf8_bytes([192, 175])},{from_utf8_bytes([237, 160, 128])},{from_utf8_bytes([227, 129])},{from_utf8_bytes([256])}`)

    // 3. Option / Result 補助 + String / bool の Ord + 型指向 .contains()
    let some_v: Option<int> = Some(9)
    let none_v: Option<int> = None
    put(`{some_v.is_some()},{some_v.is_none()},{none_v.unwrap_or(77)}`)
    let ok_v: Result<int, String> = Ok(11)
    let err_v: Result<int, String> = Err('bad')
    put(`{ok_v.is_ok()},{err_v.is_err()},{err_v.unwrap_or(88)}`)
    put(`{min('apple', 'banana')},{max('apple', 'banana')},{min(true, false)},{max(true, false)}`)
    put([10, 20, 30].contains(20))

    // 4. 永続 Map<K, V> / Set<K>
    let m0 = Map::empty<String, int>()
    let m1 = m0.insert('a', 1).insert('b', 2)
    let m2 = m1.insert('a', 10).insert('c', 3)
    let m3 = m2.remove('b')
    put(`{m0.is_empty()},{m1.len()},{m1.get('a')},{m2.get('a')},{m3.contains_key('b')},{m3.keys()},{m3.values()}`)

    let s0 = Set::from_vec(['go', 'rust', 'go', 'hibana'])
    let s1 = s0.remove('go')
    put(`{s0.len()},{s0.contains('hibana')},{s1.contains('go')},{s1.to_vec()}`)

    // 5. Stderr::eprintln / eput (基底 stderr 出力 + `with Stderr` 動的捕捉)
    eprintln('err-line-1')
    eput(404)
    let captured = Ref::new('')
    with Stderr {
        eprintln(msg) -> captured.set(captured.get() + '[' + msg + ']'),
    } in {
        eprintln('intercepted')
        eput(true)
    }
    put(captured.get())
}
"#;
    let want_out = "\
42,42.5
std::Ok(3.25),std::Ok(-150),std::Ok(-0)
std::Err(\"小数として読めない\"),std::Err(\"小数として読めない\"),std::Err(\"小数として読めない\"),std::Err(\"小数として読めない\"),std::Err(\"小数として読めない\")
3.5,0
3,-2,0
3,-3,2,-1,0
std::Ok(\"A\"),std::Ok(\"火\"),std::Ok(\"🔥\")
std::Err(\"不正な Unicode スカラ値\"),std::Err(\"不正な Unicode スカラ値\"),std::Err(\"不正な Unicode スカラ値\")
true,false,true,false
std::Some(3),std::None,std::Some(0)
a/b/c
.a.b.
x|y|z
8,std::Ok(\"A火🔥\")
std::Err(\"不正な UTF-8 バイト列\"),std::Err(\"不正な UTF-8 バイト列\"),std::Err(\"不正な UTF-8 バイト列\"),std::Err(\"不正な UTF-8 バイト列\")
true,false,77
true,true,88
apple,banana,false,true
true
true,2,std::Some(1),std::Some(10),false,[\"a\", \"c\"],[10, 3]
3,true,false,[\"rust\", \"hibana\"]
[intercepted][true]
";
    let want_err = "err-line-1\n404\n";
    assert_four_backends_io("track4_stdlib_utf8_collections", src, want_out, want_err);

    // ceil / round の i64 範囲外オーバーフロートラップ 4 バックエンド一致
    assert_four_backends_trap(
        "ceil_overflow",
        "use std::math\nfn id(x: float) -> float { x }\nfn main() { put(math::ceil(id(1e30))) }\n",
        "オーバーフロー",
    );
    assert_four_backends_trap(
        "round_overflow",
        "use std::math\nfn id(x: float) -> float { x }\nfn main() { put(math::round(id(-1e30))) }\n",
        "オーバーフロー",
    );
}

#[test]
fn track4_cli_env_var_exit_and_fs_read_bytes_exists_three_backend_and_pe64_parity() {
    let bin = env!("CARGO_BIN_EXE_hibana");
    let dir = make_temp_dir("cli_env_fs_v04");

    let cli_src = r#"
use std -> *
use std::env -> { Env }
use std::fs -> { Fs }

fn main() {
    let args = Env::args()
    let target_file = if args.len() > 0 { args[0] } else { 'bin.dat' }
    put(`before={Fs::exists(target_file)}`)
    Fs::write_bytes(target_file, [0, 1, 127, 128, 255])?
    put(`after={Fs::exists(target_file)}`)
    let loaded = Fs::read_bytes(target_file)?
    put(loaded)
    put(Fs::read_bytes('no_such_file_xyz.bin').is_err())
    put(`tok={Env::var('HIBANA_V04_TOKEN')},empty={Env::var('HIBANA_V04_EMPTY')},miss={Env::var('HIBANA_V04_MISSING_XYZ')}`)
    eprintln('cli-stderr-ok')
    if args.len() >= 2 && args[1] == '--exit42' {
        Env::exit(42)
    }
}
"#;
    let hb_path = dir.join("cli_v04.hb");
    fs::write(&hb_path, cli_src).expect("write cli_v04.hb");

    let js = hibana::to_js(cli_src).expect("to_js cli_v04");
    let mjs_path = dir.join("cli_v04.mjs");
    fs::write(&mjs_path, &js).expect("write cli_v04.mjs");

    let elf = hibana::to_native(cli_src, TargetOs::LinuxX64).expect("to_native linux cli_v04");
    assert!(elf.starts_with(b"\x7fELF"));
    let pe = hibana::to_native(cli_src, TargetOs::WindowsX64).expect("to_native windows cli_v04");
    assert!(pe.starts_with(b"MZ"));
    let pe_ascii = String::from_utf8_lossy(&pe);
    for sym in [
        "GetFileAttributesA",
        "GetEnvironmentStringsA",
        "FreeEnvironmentStringsA",
    ] {
        assert!(pe_ascii.contains(sym), "Windows PE32+ missing IAT {sym}");
    }

    let want_out = "\
before=false
after=true
[0, 1, 127, 128, 255]
true
tok=std::Some(\"spark-040\"),empty=std::Some(\"\"),miss=std::None
";
    let want_err = "cli-stderr-ok\n";

    // 1. Eval CLI (`hibana cli_v04.hb ... --exit42`)
    let r_eval = Command::new(bin)
        .args([hb_path.to_str().unwrap(), "eval.dat", "--exit42"])
        .current_dir(&dir)
        .env("HIBANA_V04_TOKEN", "spark-040")
        .env("HIBANA_V04_EMPTY", "")
        .env_remove("HIBANA_V04_MISSING_XYZ")
        .output()
        .expect("run eval cli_v04");
    assert_eq!(r_eval.status.code(), Some(42), "eval Env::exit(42) code");
    assert_eq!(String::from_utf8_lossy(&r_eval.stdout), want_out);
    assert_eq!(String::from_utf8_lossy(&r_eval.stderr), want_err);

    // 2. Node.js ESM (`node cli_v04.mjs ... --exit42`)
    let r_js = Command::new("node")
        .args([mjs_path.to_str().unwrap(), "js.dat", "--exit42"])
        .current_dir(&dir)
        .env("HIBANA_V04_TOKEN", "spark-040")
        .env("HIBANA_V04_EMPTY", "")
        .env_remove("HIBANA_V04_MISSING_XYZ")
        .output()
        .expect("run js cli_v04");
    assert_eq!(r_js.status.code(), Some(42), "JS Env::exit(42) code");
    assert_eq!(String::from_utf8_lossy(&r_js.stdout), want_out);
    assert_eq!(String::from_utf8_lossy(&r_js.stderr), want_err);

    // 3. Host Native (Linux ELF64 or Windows PE32+ .exe)
    if let Some(target) = common::host_exec_target() {
        let native_bytes = match target {
            TargetOs::LinuxX64 => &elf,
            TargetOs::WindowsX64 => &pe,
        };
        let native_bin = common::write_native_binary(&dir, "cli_v04", target, native_bytes);
        let r_nat = Command::new(&native_bin)
            .args(["nat.dat", "--exit42"])
            .current_dir(&dir)
            .env("HIBANA_V04_TOKEN", "spark-040")
            .env("HIBANA_V04_EMPTY", "")
            .env_remove("HIBANA_V04_MISSING_XYZ")
            .output()
            .expect("run native cli_v04");
        assert_eq!(
            r_nat.status.code(),
            Some(42),
            "Native ({target:?}) Env::exit(42) code (stderr={})",
            String::from_utf8_lossy(&r_nat.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&r_nat.stdout), want_out);
        assert_eq!(String::from_utf8_lossy(&r_nat.stderr), want_err);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn track6_recursive_and_mutually_recursive_types_four_backend_parity() {
    // 1. 直接再帰 `enum IntTree`（構築・再帰 `match` 合計・`==`/`!=` 構造等価・`.to_string()`/`put()`）
    let src_tree = r#"
use std -> *

enum IntTree {
    Leaf(v: int),
    Branch(left: IntTree, right: IntTree),
}

fn sum_tree(t: IntTree) -> int {
    match t {
        Leaf(v) -> v,
        Branch(l, r) -> sum_tree(l) + sum_tree(r),
    }
}

fn main() {
    let t1 = Branch(Leaf(10), Branch(Leaf(20), Leaf(12)))
    let t2 = Branch(Leaf(10), Branch(Leaf(20), Leaf(12)))
    let t3 = Branch(Leaf(10), Branch(Leaf(99), Leaf(12)))
    put(sum_tree(t1))
    put(`{t1 == t2},{t1 == t3},{t1 != t3}`)
    put(t1.to_string())
    put(t1)
}
"#;
    let want_tree = "\
42
true,false,true
Branch(Leaf(10), Branch(Leaf(20), Leaf(12)))
Branch(Leaf(10), Branch(Leaf(20), Leaf(12)))
";
    assert_four_backends_io("recursive_int_tree", src_tree, want_tree, "");

    // 2a. `Vec` 越しの再帰 `enum VNode`（`hanabi` 実戦ケース: `cs.map(render)` FnRef 渡しと `{ c -> render(c) }` クロージャ渡しの両方！）
    let src_vnode = r#"
use std -> *

enum VNode {
    Elem(tag: String, attrs: Vec<Pair<String, String>>, children: Vec<VNode>),
    Text(s: String),
}

fn render_attrs(attrs: Vec<Pair<String, String>>) -> String {
    let mut out = ''
    for a in attrs {
        out = out + ' ' + a.first + '="' + a.second + '"'
    }
    out
}

fn render(node: VNode) -> String {
    match node {
        Text(s) -> s,
        Elem(tag, attrs, cs) -> {
            let inner = cs.map(render).join_str('')
            '<' + tag + render_attrs(attrs) + '>' + inner + '</' + tag + '>'
        },
    }
}

fn render_closure(node: VNode) -> String {
    match node {
        Text(s) -> s,
        Elem(tag, attrs, cs) -> {
            let inner = cs.map({ c -> render_closure(c) }).join_str('')
            '<' + tag + render_attrs(attrs) + '>' + inner + '</' + tag + '>'
        },
    }
}

fn main() {
    let page = Elem(
        'div',
        [Pair { first: 'id', second: 'app' }, Pair { first: 'class', second: 'hero' }],
        [
            Elem('h1', [], [Text('Hibana')]),
            Elem('p', [Pair { first: 'lang', second: 'ja' }], [Text('火花'), Text('v0.4.1')]),
        ],
    )
    let page_same = Elem(
        'div',
        [Pair { first: 'id', second: 'app' }, Pair { first: 'class', second: 'hero' }],
        [
            Elem('h1', [], [Text('Hibana')]),
            Elem('p', [Pair { first: 'lang', second: 'ja' }], [Text('火花'), Text('v0.4.1')]),
        ],
    )
    let html_fnref = render(page)
    let html_clos = render_closure(page)
    put(html_fnref)
    put(`{html_fnref == html_clos},{page == page_same},{page != Text('x')}`)
}
"#;
    let want_vnode = "\
<div id=\"app\" class=\"hero\"><h1>Hibana</h1><p lang=\"ja\">火花v0.4.1</p></div>
true,true,true
";
    assert_four_backends_io("recursive_vnode_hanabi", src_vnode, want_vnode, "");

    // 2b. `Vec` / `Map` 越しの再帰 `enum Json`（ネスト構築・再帰シリアライズ・`==` 比較・`Eq` 実装の余帰納判定）
    let src_json = r#"
use std -> *

enum Json {
    Null,
    Bool(b: bool),
    Int(n: int),
    Str(s: String),
    Arr(items: Vec<Json>),
    Obj(fields: Map<String, Json>),
}

impl Eq for Json {
    fn eq(self, other: Json) -> bool {
        let p = Pair { first: self, second: other }
        match p {
            Pair { first: Null, second: Null } -> true,
            Pair { first: Bool(a), second: Bool(b) } -> a == b,
            Pair { first: Int(a), second: Int(b) } -> a == b,
            Pair { first: Str(a), second: Str(b) } -> a == b,
            Pair { first: Arr(a), second: Arr(b) } -> a == b,
            Pair { first: Obj(a), second: Obj(b) } -> a == b,
            _ -> false,
        }
    }
}

fn serialize(j: Json) -> String {
    match j {
        Null -> 'null',
        Bool(b) -> if b { 'true' } else { 'false' },
        Int(n) -> n.to_string(),
        Str(s) -> '"' + s + '"',
        Arr(xs) -> '[' + xs.map(serialize).join_str(',') + ']',
        Obj(m) -> {
            let parts = m.entries().map({ p -> '"' + p.first + '":' + serialize(p.second) })
            '{' + parts.join_str(',') + '}'
        },
    }
}

fn main() {
    let meta1 = Map::empty<String, Json>().insert('ok', Bool(true)).insert('ver', Int(41))
    let doc1 = Obj(
        Map::empty<String, Json>()
            .insert('name', Str('hibana'))
            .insert('tags', Arr([Str('wasm'), Str('native'), Null]))
            .insert('meta', Obj(meta1)),
    )
    // キー挿入順序が異なる Map を持つ Json 同士でも `impl Eq for Json` + `Map::eq` で意味論等価になる！
    let meta2 = Map::empty<String, Json>().insert('ver', Int(41)).insert('ok', Bool(true))
    let doc2 = Obj(
        Map::empty<String, Json>()
            .insert('meta', Obj(meta2))
            .insert('tags', Arr([Str('wasm'), Str('native'), Null]))
            .insert('name', Str('hibana')),
    )
    let doc3 = Obj(Map::empty<String, Json>().insert('name', Str('other')))
    put(serialize(doc1))
    put(`{doc1 == doc2},{doc1 == doc3},{doc1 != doc3}`)
}
"#;
    let want_json = "\
{\"name\":\"hibana\",\"tags\":[\"wasm\",\"native\",null],\"meta\":{\"ok\":true,\"ver\":41}}
true,false,true
";
    assert_four_backends_io("recursive_json", src_json, want_json, "");

    // 3 & 4. 相互再帰 `struct Forest` / `enum RoseTree` + ジェネリック再帰 `enum List<T>`（`List<int>`, `List<String>`, 細分化 `List<Byte> -> List<int>`）
    let src_mutual_and_generic = r#"
use std -> *

type Byte = int[x -> 0 <= x && x <= 255]

struct Forest {
    trees: Vec<RoseTree>,
}

enum RoseTree {
    Node(val: int, sub: Forest),
}

fn sum_forest(f: Forest) -> int {
    let mut acc = 0
    for t in f.trees {
        acc = acc + sum_rose(t)
    }
    acc
}

fn sum_rose(t: RoseTree) -> int {
    match t {
        Node(v, sub) -> v + sum_forest(sub),
    }
}

enum List<T> {
    Nil,
    Cons(head: T, tail: List<T>),
}

fn list_len<T>(xs: List<T>) -> int {
    match xs {
        Nil -> 0,
        Cons(_, tail) -> 1 + list_len(tail),
    }
}

fn sum_ints(xs: List<int>) -> int {
    match xs {
        Nil -> 0,
        Cons(h, tail) -> h + sum_ints(tail),
    }
}

fn join_list(xs: List<String>, sep: String) -> String {
    match xs {
        Nil -> '',
        Cons(h, Nil) -> h,
        Cons(h, tail) -> h + sep + join_list(tail, sep),
    }
}

fn main() {
    let leaf_f = Forest { trees: [] }
    let r = Node(
        10,
        Forest {
            trees: [
                Node(20, leaf_f),
                Node(5, Forest { trees: [Node(7, leaf_f)] }),
            ],
        },
    )
    put(sum_rose(r))
    put(r == Node(10, Forest { trees: [Node(20, leaf_f), Node(5, Forest { trees: [Node(7, leaf_f)] })] }))
    put(r)

    let nums: List<int> = Cons(10, Cons(20, Cons(30, Nil)))
    let words: List<String> = Cons('hi', Cons('ba', Cons('na', Nil)))
    let bytes: List<Byte> = Cons(3, Cons(4, Cons(5, Nil)))
    put(`{list_len(nums)},{sum_ints(nums)},{sum_ints(bytes)}`)
    put(`{list_len(words)},{join_list(words, '-')}`)
    put(`{nums == Cons(10, Cons(20, Cons(30, Nil)))},{words == Cons('hi', Nil)}`)
    put(words)
}
"#;
    let want_mutual_and_generic = "\
42
true
Node(10, Forest { trees: [Node(20, Forest { trees: [] }), Node(5, Forest { trees: [Node(7, Forest { trees: [] })] })] })
3,60,12
3,hi-ba-na
true,false
Cons(\"hi\", Cons(\"ba\", Cons(\"na\", Nil)))
";
    assert_four_backends_io(
        "mutual_forest_and_generic_list",
        src_mutual_and_generic,
        want_mutual_and_generic,
        "",
    );

    // WASM ライブラリ境界で再帰構造体を公開した際にスタックオーバーフローせず診断エラーを返すことも検証
    let err = hibana::compile_wasm_library(
        "pub struct Loop { next: Vec<Loop> }\npub fn bad(x: Loop) -> int with {} { 0 }\n",
        None,
        &["bad"],
    )
    .expect_err("recursive struct at WASM library boundary must fail cleanly");
    assert!(
        err.to_string().contains("再帰構造体"),
        "unexpected wasm boundary error: {err}"
    );
}
