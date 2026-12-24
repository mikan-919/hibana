//! hibana v0.2 Phase 1 End-to-End Golden & Eval == Node.js Parity Tests
//!
//! 検証項目:
//! 1. Z3 無限精度 LIA で通る細分化型・配列境界・ゼロ除算防止・依存細分化引数
//! 2. Z3 がコンパイル時に拒否する違反ケース（配列境界外、ゼロ除算可能性、細分化条件違反、`int`/`float` 混在、未処理 `with` 要求）
//! 3. 物理表現アンボクシング：`Byte` (`UInt8` -> `Uint8Array` / `Number`)、`SafeInt` (`Int53` -> `Number` + `ProvenInBounds`)、
//!    一般 `int` (`Int64` -> `BigInt` + `Checked64`) のコード生成分離と 64bit 超過時の停止一致
//! 4. `with`（`Console` 標準出力ハンドラ差し替え、構造体 `impl` ハンドラ、ラムダハンドラ + `exit` 早期脱出）の `Eval == JS` パリティ

use hibana::core::{ExprKind, IntRep, OverflowMode, PhysicalRep, Stmt};
use std::fs;
use std::process::Command;

struct RunResult {
    success: bool,
    stdout: String,
    stderr: String,
}

fn run_cli_eval(name: &str, src: &str) -> RunResult {
    let dir =
        std::env::temp_dir().join(format!("hibana-v02-e2e-cli-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let hb_path = dir.join("main.hb");
    fs::write(&hb_path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hibana"))
        .arg(&hb_path)
        .output()
        .unwrap();
    let _ = fs::remove_dir_all(&dir);
    RunResult {
        success: out.status.success(),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
    }
}

fn run_node_js(name: &str, js: &str) -> RunResult {
    let dir = std::env::temp_dir().join(format!("hibana-v02-e2e-js-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let js_path = dir.join("main.cjs");
    fs::write(&js_path, js).unwrap();
    let out = Command::new("node").arg(&js_path).output().unwrap();
    let _ = fs::remove_dir_all(&dir);
    RunResult {
        success: out.status.success(),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
    }
}

fn assert_eval_js_parity_ok(name: &str, src: &str, expected_stdout: &str) -> String {
    let eval_api = hibana::eval(src).unwrap_or_else(|e| panic!("{name} eval failed: {e}"));
    assert_eq!(eval_api.stdout, expected_stdout, "{name} (eval API)");

    let cli = run_cli_eval(name, src);
    assert!(cli.success, "{name} CLI failed: {}", cli.stderr);
    assert_eq!(cli.stdout, expected_stdout, "{name} (CLI)");
    assert!(cli.stderr.is_empty(), "{name} CLI stderr: {}", cli.stderr);

    let js = hibana::to_js(src).unwrap_or_else(|e| panic!("{name} to_js failed: {e}"));
    let node = run_node_js(name, &js);
    assert!(
        node.success,
        "{name} Node.js failed: {}\nJS:\n{js}",
        node.stderr
    );
    assert_eq!(node.stdout, expected_stdout, "{name} (Node.js)");
    assert!(
        node.stderr.is_empty(),
        "{name} Node.js stderr: {}",
        node.stderr
    );
    js
}

fn assert_eval_js_runtime_error_parity(
    name: &str,
    src: &str,
    expected_stdout_prefix: &str,
    expected_err_substring: &str,
) -> String {
    let err = hibana::eval(src).expect_err(&format!("{name} should fail at runtime in eval"));
    assert!(
        err.to_string().contains(expected_err_substring),
        "{name} eval error mismatch: got '{err}', expected '{expected_err_substring}'"
    );

    let cli = run_cli_eval(name, src);
    assert!(!cli.success, "{name} CLI unexpectedly succeeded");
    assert!(
        cli.stderr.contains(expected_err_substring),
        "{name} CLI stderr mismatch: {}",
        cli.stderr
    );

    let js = hibana::to_js(src).unwrap_or_else(|e| panic!("{name} to_js failed: {e}"));
    let node = run_node_js(name, &js);
    assert!(
        !node.success,
        "{name} Node.js unexpectedly succeeded\nJS:\n{js}"
    );
    assert_eq!(
        node.stdout, expected_stdout_prefix,
        "{name} Node.js stdout before error"
    );
    assert!(
        node.stderr.contains(expected_err_substring),
        "{name} Node.js stderr mismatch: {}",
        node.stderr
    );
    js
}

#[test]
fn golden_z3_refinement_array_bounds_and_safe_div_pass() {
    let src = r#"
pub type Pos = int[x -> x > 0]
pub type NonZero = int[x -> x != 0]
pub type Byte = int[x -> 0 <= x && x <= 255]

pub fn add_pos(a: Pos, b: Pos) -> int[r -> r > 1] with {} {
    a + b
}

pub fn safe_div(a: int, b: NonZero) -> int with {} {
    a / b
}

fn sum_bytes(xs: Vec<Byte>) -> int {
    let mut acc = 0
    let mut i: int[k -> k >= 0] = 0
    while i < len(xs) {
        acc = acc + xs[i]
        i = i + 1
    }
    acc
}

fn dependent_slice_at(xs: Vec<int>, idx: int[i -> 0 <= i]) -> int {
    if idx < len(xs) {
        xs[idx]
    } else {
        -1
    }
}

fn main() {
    put(add_pos(2, 3))
    let d = 5
    if d != 0 {
        put(safe_div(100, d))
    }
    let bytes: Vec<Byte> = [10, 20, 255]
    put(bytes)
    put(sum_bytes(bytes))
    let pushed = push(bytes, 5)
    let updated = set_at(pushed, 0, 99)
    put(updated)
    put(dependent_slice_at([7, 8, 9], 2))
    put(dependent_slice_at([7, 8, 9], 5))
}
"#;
    let js = assert_eval_js_parity_ok(
        "z3-golden-pass",
        src,
        "5\n20\n[10, 20, 255]\n285\n[99, 20, 255, 5]\n9\n-1\n",
    );
    // `Vec<Byte>` が JS `Uint8Array` にアンボクシングされていることを確認
    assert!(
        js.contains("Uint8Array.from([10, 20, 255])"),
        "Vec<Byte> should lower to Uint8Array:\n{js}"
    );
}

#[test]
fn golden_z3_compile_time_rejections() {
    // 1. 細分化型違反: Pos + Pos -> r > 2 は反例 (1, 1) で棄却
    let bad_refine = r#"
type Pos = int[x -> x > 0]
fn bad(x: Pos, y: Pos) -> int[r -> r > 2] { x + y }
fn main() { put(bad(1, 1)) }
"#;
    let err1 = hibana::compile_to_core(bad_refine).unwrap_err();
    assert!(
        err1.msg.contains("細分化型の条件を証明できません"),
        "unexpected error: {err1}"
    );

    // 2. 配列境界未証明アクセス: `i <= len(v)`（`i == len(v)` で範囲外）
    let bad_bounds = r#"
fn bad_idx(v: Vec<int>) -> int {
    let mut i: int[k -> k >= 0] = 0
    let mut s = 0
    while i <= len(v) {
        s = s + v[i]
        i = i + 1
    }
    s
}
"#;
    let err2 = hibana::compile_to_core(bad_bounds).unwrap_err();
    assert!(
        err2.msg
            .contains("配列の添字が範囲内であることを証明できません"),
        "unexpected error: {err2}"
    );

    // 3. ゼロ除算未証明
    let bad_div = r#"
fn bad(a: int, b: int) -> int { a / b }
"#;
    let err3 = hibana::compile_to_core(bad_div).unwrap_err();
    assert!(
        err3.msg.contains("0 で割らないことを証明できません"),
        "unexpected error: {err3}"
    );

    // 4. プリミティブ分離: `int` と `float` の混在演算はコンパイルエラー
    let bad_int_float = r#"
fn main() {
    let x: int = 1
    let y: float = 2.5
    put(x + y)
}
"#;
    let err4 = hibana::compile_to_core(bad_int_float).unwrap_err();
    assert!(
        err4.msg.contains("型が一致しません"),
        "unexpected error: {err4}"
    );

    // 5. `main` から未提供の `with` 要求が漏れるケース
    let bad_effect = r#"
trait Secret {
    fn token(self) -> String
}
fn leak() -> String with Secret {
    token()
}
fn main() {
    put(leak())
}
"#;
    let err5 = hibana::compile_to_core(bad_effect).unwrap_err();
    assert!(
        err5.msg.contains("main は Console 以外の要求を持てません"),
        "unexpected error: {err5}"
    );
}

#[test]
fn golden_safeint_number_unboxing_vs_int64_bigint_and_64bit_overflow_trap() {
    let src_ok = r#"
pub type SafeInt = int[x -> -9007199254740991 <= x && x <= 9007199254740991]
pub type Small = int[x -> -10000 <= x && x <= 10000]

pub fn fast_dot(a: Small, b: Small, c: Small, d: Small) -> SafeInt with {} {
    a * b + c * d
}

pub fn general_add(a: int, b: int) -> int with {} {
    a + b
}

fn main() {
    put(fast_dot(120, 30, -50, 40))
    // 53bit を超える 64bit 整数演算（v0.1 では表現不能だった領域）
    let beyond53 = general_add(9007199254740991, 100)
    put(beyond53)
    put(general_add(9223372036854775800, 7))
    put(general_add(-9223372036854775808, 8))
}
"#;
    let core = hibana::compile_to_core(src_ok).unwrap();

    // Core IR レベルの物理表現・OverflowMode 不変条件の検証
    let fast_dot_fn = core
        .functions
        .iter()
        .find(|f| f.name == "fast_dot")
        .unwrap();
    assert_eq!(fast_dot_fn.ret, PhysicalRep::Int(IntRep::Int53));
    for p in &fast_dot_fn.params {
        assert_eq!(p.rep, PhysicalRep::Int(IntRep::Int32));
    }
    // `fast_dot` 本体の算術演算は Z3 により区間内証明済み (`ProvenInBounds`) かつ JS `Number` 表現
    let fast_tail = fast_dot_fn.body.tail.as_ref().unwrap();
    if let ExprKind::IntCast { expr: inner, .. } = &fast_tail.kind {
        assert!(matches!(
            inner.kind,
            ExprKind::IntBin {
                operand_rep: IntRep::Int32,
                mode: OverflowMode::ProvenInBounds,
                ..
            }
        ));
    } else {
        panic!("expected IntCast around ProvenInBounds IntBin, got {fast_tail:?}");
    }

    let general_add_fn = core
        .functions
        .iter()
        .find(|f| f.name == "general_add")
        .unwrap();
    assert_eq!(general_add_fn.ret, PhysicalRep::Int(IntRep::Int64));
    let gen_tail = general_add_fn.body.tail.as_ref().unwrap();
    assert!(matches!(
        gen_tail.kind,
        ExprKind::IntBin {
            operand_rep: IntRep::Int64,
            mode: OverflowMode::Checked64,
            ..
        }
    ));

    let js = assert_eval_js_parity_ok(
        "safeint-vs-int64-ok",
        src_ok,
        "1600\n9007199254741091\n9223372036854775807\n-9223372036854775800\n",
    );
    // `general_add` は `$chk64` を使い、`fast_dot` は `$chk64` を使わないことを確認
    let fast_fn_id = fast_dot_fn.id.0;
    let gen_fn_id = general_add_fn.id.0;
    let fast_js_slice = extract_js_fn(&js, &format!("function $fn{fast_fn_id}("));
    let gen_js_slice = extract_js_fn(&js, &format!("function $fn{gen_fn_id}("));
    assert!(
        !fast_js_slice.contains("$chk64") && !fast_js_slice.contains("BigInt"),
        "fast_dot should be zero-cost JS Number without BigInt/$chk64:\n{fast_js_slice}"
    );
    assert!(
        gen_js_slice.contains("$chk64"),
        "general_add should guard 64-bit overflow via $chk64:\n{gen_js_slice}"
    );

    // 64bit 上限超過 (`i64::MAX + 1`) が Eval と Node.js の双方で「オーバーフロー」停止することを確認
    let src_overflow = r#"
fn add64(a: int, b: int) -> int { a + b }

fn main() {
    put('start')
    let max = 9223372036854775807
    put(add64(max, 1))
    put('unreachable')
}
"#;
    assert_eval_js_runtime_error_parity(
        "int64-max-overflow",
        src_overflow,
        "start\n",
        "オーバーフロー",
    );

    // `-i64::MIN` (`-(-9223372036854775808)`) も 64bit 上限を超えるため双方で「オーバーフロー」停止
    let src_neg_min_overflow = r#"
fn neg64(a: int) -> int { -a }

fn main() {
    put('neg-min')
    let min = -9223372036854775808
    put(neg64(min))
}
"#;
    assert_eval_js_runtime_error_parity(
        "int64-neg-min-overflow",
        src_neg_min_overflow,
        "neg-min\n",
        "オーバーフロー",
    );
}

#[test]
fn golden_capabilities_with_console_override_structs_closures_and_exit() {
    let src = r#"
struct UserId(int[x -> x > 0])

struct Point {
    x: float,
    y: float,
}

trait Display {
    fn to_string(self) -> String
}

impl Display for Point {
    fn to_string(self) -> String {
        `({self.x}, {self.y})`
    }
}

pub trait Logger {
    fn log(self, msg: String) with Console
}

struct PrefixLogger {
    prefix: String,
}

impl Logger for PrefixLogger {
    fn log(self, msg: String) with Console {
        Console::println(self.prefix + msg)
    }
}

trait Fail {
    fn fail(self, reason: String) -> never
}

pub fn emit_both(msg: String)
with Logger(logger), Console {
    logger.log(msg)
    println('raw:' + msg)
}

fn parse_pos(n: int) -> int[r -> r > 0] with Fail {
    if n > 0 {
        n
    } else {
        fail(`non-positive: {n}`)
    }
}

fn main() {
    let u = UserId(42)
    let p = Point { x: 1.5, y: -0.0 }
    put(`uid={u.0} pt={p.to_string()}`)

    // struct impl による Logger 提供 + Console 自体のフック差し替え
    with Console(fn(line) { Console::println('[STDOUT] ' + line) }) {
        with Logger(PrefixLogger { prefix: '[INFO] ' }) {
            emit_both('boot')
        }
    }

    // exit による早期脱出と再開
    let ok_val = with Fail(fn(err) {
        put('failed: ' + err)
        exit 999
    }) {
        parse_pos(7) + 10
    }
    put(ok_val)

    let aborted_val = with Fail(fn(err) {
        put('failed: ' + err)
        exit 999
    }) {
        let v = parse_pos(0)
        put('never-printed')
        v + 10
    }
    put(aborted_val)

    // クロージャと while break/continue
    let base = 100
    let add_base = fn(x: int) -> int { x + base }
    let mut i = 0
    let mut total = 0
    while i < 6 {
        i = i + 1
        if i == 2 {
            continue
        }
        if i == 5 {
            break
        }
        total = total + add_base(i)
    }
    put(total)
}
"#;
    // Core IR に裏口出力命令が無く、標準出力が Perform("Console::println") に統一されていることも検証
    let core = hibana::compile_to_core(src).unwrap();
    let main_fn = core.functions.iter().find(|f| f.name == "main").unwrap();
    assert!(main_fn.takes_ctx);
    assert!(
        main_fn.body.stmts.iter().any(|s| matches!(
            s,
            Stmt::Expr(e) if matches!(&e.kind, ExprKind::Perform { op, .. } if op.0 == "Console::println")
        )),
        "main output must lower to Perform(Console::println)"
    );

    assert_eval_js_parity_ok(
        "capabilities-structs-closures-exit",
        src,
        concat!(
            "uid=42 pt=(1.5, -0)\n",
            "[STDOUT] [INFO] boot\n",
            "[STDOUT] raw:boot\n",
            "17\n",
            "failed: non-positive: 0\n",
            "999\n",
            "308\n",
        ),
    );
}

fn extract_js_fn<'a>(js: &'a str, header: &str) -> &'a str {
    let start = js
        .find(header)
        .unwrap_or_else(|| panic!("JS function header '{header}' not found in:\n{js}"));
    let rest = &js[start..];
    let end = rest.find("\n}\n").map(|i| i + 3).unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn golden_v01_oracle_fib_loop_mutation_invalidation_and_dependent_refinements() {
    // 1. v0.1 `tests/programs/basics/fib.hb` と同一のソースがそのまま通り Eval == Node.js 出力一致することを確認
    let fib_src = include_str!("../../../tests/programs/basics/fib.hb");
    assert_eval_js_parity_ok(
        "v01-fib-oracle",
        fib_src,
        "0\n1\n1\n2\n3\n5\n8\n13\n21\n34\n55\ntrue\n",
    );

    // 2. v0.1 `tests/programs/types/capabilities.hb` と同一のソース（ハンドラ生成式 make_logger() の1回評価・ネスト復帰）の検証
    let cap_src = include_str!("../../../tests/programs/types/capabilities.hb");
    assert_eval_js_parity_ok(
        "v01-capabilities-oracle",
        cap_src,
        "created\nplain\n[DEBUG] inner\nrestored\n[OTHER] other\n",
    );

    // 3. `while` ループ内で変更される変数について、ループ突入前の事実 `i == 0` が誤って維持されないこと（健全性検査）
    let unsound_loop_probe = r#"
fn bad_loop(v: Vec<int>) -> int {
    if len(v) > 0 {
        let mut i: int[k -> k >= 0] = 0
        // ループ条件に i < len(v) が無いのに i == 0 のまま扱ったら非健全！
        while i < 10 {
            let _ = v[i]
            i = i + 1
        }
    }
    0
}
"#;
    let err_loop = hibana::compile_to_core(unsound_loop_probe).unwrap_err();
    assert!(
        err_loop
            .msg
            .contains("配列の添字が範囲内であることを証明できません"),
        "expected loop mutation invalidation to reject unsafe indexing, got: {err_loop}"
    );

    // 4. 依存細分化引数 `fn between(lo: int, hi: int[h -> h >= lo], x: int[v -> lo <= v && v <= hi])`
    let dep_src = r#"
fn clamp_check(lo: int, hi: int[h -> h >= lo], x: int[v -> lo <= v && v <= hi]) -> int[r -> r >= 0] {
    (x - lo) + (hi - x)
}

fn main() {
    put(clamp_check(10, 25, 18))
}
"#;
    assert_eval_js_parity_ok("dependent-refinement-pass", dep_src, "15\n");

    let dep_bad = r#"
fn clamp_check(lo: int, hi: int[h -> h >= lo], x: int[v -> lo <= v && v <= hi]) -> int {
    x
}
fn main() {
    put(clamp_check(10, 25, 30))
}
"#;
    let err_dep = hibana::compile_to_core(dep_bad).unwrap_err();
    assert!(err_dep.msg.contains("細分化型の条件を証明できません"));
}
