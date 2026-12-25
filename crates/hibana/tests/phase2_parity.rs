//! Phase 2 End-to-End Golden & Parity テストスイート。
//!
//! 検証項目:
//! 1. `enum` 代数的データ型と `match`（入れ子パターン、`let` 分解、網羅性検査、Z3 分岐条件伝播）
//! 2. ジェネリクス単相化（`struct` / `enum` / `fn` / `type` / `trait` / `impl` / `<R: Effect>`）と物理表現アンボクシング維持
//! 3. `Option<T>` / `Result<T, E>`、`?` 早期リターン伝播、`try`、実行時細分化検査 `refine<T>(x)`
//! 4. マルチファイル `use` モジュール解決、`pub` 可視性境界、曖昧インポート検出、CLI マルチファイル実行

use hibana::core::{IntRep, PhysicalRep};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn run_node_js(label: &str, js_code: &str) -> (bool, String, String) {
    let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut path = std::env::temp_dir();
    path.push(format!(
        "hibana_v02_p2_{label}_{}_{id}.mjs",
        std::process::id()
    ));
    fs::write(&path, js_code).expect("write temp mjs");
    let out = Command::new("node")
        .arg(&path)
        .output()
        .expect("node must be available in nix develop");
    let _ = fs::remove_file(&path);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn assert_eval_js_parity(
    label: &str,
    src: &str,
    base_dir: Option<&Path>,
    expected_stdout: &str,
) -> String {
    let eval_out =
        hibana::eval_with_dir(src, base_dir).unwrap_or_else(|e| panic!("{label} eval failed: {e}"));
    let js_code = hibana::to_js_with_dir(src, base_dir)
        .unwrap_or_else(|e| panic!("{label} to_js failed: {e}"));
    let (ok, node_stdout, node_stderr) = run_node_js(label, &js_code);
    assert!(
        ok,
        "{label} node failed:\nstderr: {node_stderr}\nJS:\n{js_code}"
    );
    assert_eq!(
        eval_out.stdout, expected_stdout,
        "{label} eval stdout mismatch"
    );
    assert_eq!(
        eval_out.stdout, node_stdout,
        "{label} Eval vs Node.js stdout mismatch"
    );
    js_code
}

struct TempWorkspace(PathBuf);

impl TempWorkspace {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("hibana_v02_mod_{name}_{}_{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for (rel, content) in files {
            let p = dir.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, content).unwrap();
        }
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn golden_enum_and_nested_pattern_matching_with_z3_branch_propagation() {
    // 1. v0.1 `tests/programs/types/enum.hb` オラクル完全一致
    let enum_src = include_str!("../../../tests/programs/types/enum.hb");
    assert_eval_js_parity(
        "v01-enum-oracle",
        enum_src,
        None,
        "13\n6\nCircle(Point { x: 1, y: 0 }, 2)\n",
    );

    // 2. v0.1 `tests/programs/basics/match.hb` オラクル完全一致
    let match_src = include_str!("../../../tests/programs/basics/match.hb");
    assert_eval_js_parity(
        "v01-match-oracle",
        match_src,
        None,
        "nice\ncool\nok\ntwo\nnested\n",
    );

    // 3. 入れ子パターン・`let` 構造体分解・Z3 分岐条件伝播（先行リテラル否定 `d != 0` と構築子フィールド細分化条件伝播）
    let nested_and_z3_src = r#"
use std -> *

type Pos = int[v -> v > 0]
struct Point { x: int, y: int }
struct UserId(int)
struct Positive { n: Pos }
enum Shape {
    Circle(center: Point, r: Pos)
    Rect(a: Point, b: Point)
    Empty
}

// match リテラル分岐の否定 `d != 0` が後続アームの Z3 事実に積まれ、ゼロ除算証明を通過する
fn safe_div_match(a: int, d: int) -> int {
    match d {
        0 -> -1
        _ -> a / d
    }
}

// 複数リテラル分岐の否定も累積される（`d != 0` かつ `d != -1` で 64bit 除算もオーバーフロー無検査に昇格）
fn safe_div_multi(a: int, d: int) -> int {
    match d {
        0  -> 0
        -1 -> 1
        _  -> a / d
    }
}

// バリアントのフィールドおよび入れ子構造体フィールドの細分化条件 `r > 0` / `n > 0` が腕内に伝播する
fn inv_shape(s: Shape) -> int {
    match s {
        Shape::Circle(Point { x: 0, y: 0 }, r) -> 1000 / r
        Shape::Circle(c, r) -> (c.x + c.y) + 100 / r
        Shape::Rect(Point { x: x1, y: y1 }, Point { x: x2, y: y2 }) -> (x2 - x1) * (y2 - y1)
        Shape::Empty -> 0
    }
}

fn per_opt(p: Option<Positive>) -> int {
    match p {
        Some(Positive { n }) -> 100 / n
        None -> 0
    }
}

fn nested_opt_bool(a: Option<int>, b: bool) -> String {
    match Some(a) {
        Some(Some(0)) -> 'zero'
        Some(Some(n)) -> if b { 'yes:' + n.to_string() } else { 'no:' + n.to_string() }
        Some(None) -> 'none'
        None -> 'unreachable'
    }
}

fn main() {
    put(safe_div_match(42, 0))
    put(safe_div_match(42, 6))
    put(safe_div_multi(90, -1))
    put(safe_div_multi(90, 9))
    put(inv_shape(Shape::Circle(Point { x: 0, y: 0 }, 5)))
    put(inv_shape(Shape::Circle(Point { x: 3, y: 4 }, 2)))
    put(inv_shape(Shape::Rect(Point { x: 1, y: 1 }, Point { x: 4, y: 3 })))
    put(inv_shape(Shape::Empty))
    put(per_opt(Some(Positive { n: 4 })))
    put(per_opt(None))
    put(nested_opt_bool(Some(0), true))
    put(nested_opt_bool(Some(7), true))
    put(nested_opt_bool(Some(7), false))
    put(nested_opt_bool(None, false))

    let p = Point { x: 10, y: 20 }
    let Point { x, y } = p
    put(x + y)
    let Point { x: a, y: _ } = p
    put(a)
    let UserId(uid) = UserId(99)
    put(uid)
}
"#;
    assert_eval_js_parity(
        "nested-patterns-and-z3-branch",
        nested_and_z3_src,
        None,
        concat!(
            "-1\n7\n1\n10\n",
            "200\n57\n6\n0\n",
            "25\n0\n",
            "zero\nyes:7\nno:7\nnone\n",
            "30\n10\n99\n",
        ),
    );

    // 4. 非網羅 `match` のコンパイルエラー（不足バリアント・不足リテラル既定腕を診断）
    let non_exhaustive_enum = r#"
enum Color { Red, Green, Blue }
fn code(c: Color) -> int {
    match c {
        Color::Red -> 1
        Color::Green -> 2
    }
}
"#;
    let err_enum = hibana::compile_to_core(non_exhaustive_enum).unwrap_err();
    assert!(
        err_enum.msg.contains("網羅していません") && err_enum.msg.contains("Blue"),
        "expected missing Blue diagnostic, got: {err_enum}"
    );

    let non_exhaustive_nested = r#"
use std -> *
fn check_nested(x: Option<Option<int>>) -> int {
    match x {
        Some(Some(n)) -> n
        None -> 0
    }
}
"#;
    let err_nested = hibana::compile_to_core(non_exhaustive_nested).unwrap_err();
    assert!(
        err_nested.msg.contains("網羅していません") && err_nested.msg.contains("None"),
        "expected missing Some(None) diagnostic, got: {err_nested}"
    );

    let non_exhaustive_bool = r#"
fn check_b(b: bool) -> int {
    match b {
        true -> 1
    }
}
"#;
    let err_bool = hibana::compile_to_core(non_exhaustive_bool).unwrap_err();
    assert!(
        err_bool.msg.contains("網羅していません") && err_bool.msg.contains("false"),
        "expected missing false diagnostic, got: {err_bool}"
    );

    let non_exhaustive_int = r#"
fn check_i(n: int) -> int {
    match n {
        0 -> 0
        1 -> 1
    }
}
"#;
    let err_int = hibana::compile_to_core(non_exhaustive_int).unwrap_err();
    assert!(
        err_int.msg.contains("網羅していません") && err_int.msg.contains("_"),
        "expected missing _ diagnostic, got: {err_int}"
    );

    // 5. `0` を除外していない `match` ではゼロ除算が Z3 により拒否されること（健全性検証）
    let unsafe_match_div = r#"
fn bad_div(a: int, d: int) -> int {
    match d {
        1 -> a
        _ -> a / d
    }
}
"#;
    let err_div = hibana::compile_to_core(unsafe_match_div).unwrap_err();
    assert!(
        err_div.msg.contains("0 で割らないことを証明できません"),
        "expected Z3 div-by-zero rejection, got: {err_div}"
    );
}

#[test]
fn golden_generics_monomorphization_unboxing_traits_and_effect_polymorphism() {
    // 1. v0.1 `tests/programs/types/struct.hb` オラクル完全一致（Pair<A, B>、Pos * Pos -> Pos、タプル構造体）
    let struct_src = include_str!("../../../tests/programs/types/struct.hb");
    assert_eval_js_parity(
        "v01-struct-oracle",
        struct_src,
        None,
        "Point { x: 21, y: 12 }\n33\none\n12\n170\nRgb(255, 128, 0)\n",
    );

    // 2. v0.1 `tests/programs/types/trait.hb` オラクル完全一致（条件付き impl<A: Describe> for Vec<A>、既定メソッド、Ord: Eq、Convert<T>）
    let trait_src = include_str!("../../../tests/programs/types/trait.hb");
    assert_eval_js_parity(
        "v01-trait-oracle",
        trait_src,
        None,
        concat!(
            "int 1\n",
            "int 2!\n",
            "(1, 2)\n",
            "POINT\n",
            "[int 1;int 2;]\n",
            "[(3, 4);] [(3, 4);]\n",
            "true\n",
            "true\n",
            "P5,0\n",
            "7\n",
            "to_string: P1,2\n",
            "true\n",
            "n3!\n",
            "w\n",
        ),
    );

    // 3. v0.1 `tests/programs/effects/poly.hb` オラクル完全一致（`<R: Effect>` 効果多相と `with Fail` による `map` 早期脱出）
    let poly_src = include_str!("../../../tests/programs/effects/poly.hb");
    assert_eval_js_parity(
        "v01-effect-poly-oracle",
        poly_src,
        None,
        "[2, 4, 6]\n[2, 4]\n6\nitem 1\nitem 2\n[2, 3]\n0\n",
    );

    // 4. ジェネリック細分化型エイリアス `type NonEmpty<T> = Vec<T>[v -> len(v) > 0]` と単相化後の物理アンボクシング検証
    let mono_unbox_src = r#"
use std -> *

type Byte = int[x -> 0 <= x && x <= 255]
type NonEmpty<T> = Vec<T>[v -> len(v) > 0]

fn id<T>(x: T) -> T { x }

fn head<T>(xs: NonEmpty<T>) -> T {
    xs[0]
}

fn main() {
    let b: Byte = 200
    let b2 = id(b)
    let bytes: NonEmpty<Byte> = [10, 20, b2]
    let id_bytes = id(bytes)
    put(head(id_bytes))

    let big: int = 50000000000000000
    put(id(big))

    let strs: NonEmpty<String> = ['hibana', 'v02']
    put(head(strs))
}
"#;
    let core = hibana::compile_to_core(mono_unbox_src).unwrap();

    // `id<T>` が `Byte` (`Int(UInt8)`), `Vec<Byte>` (`Vec(Int(UInt8))`), `int` (`Int(Int64)`) ごとに単相化され、
    // 一切ボクシングされていないことを Core IR 上で直接検証する！
    let id_fns: Vec<_> = core.functions.iter().filter(|f| f.name == "id").collect();
    assert_eq!(
        id_fns.len(),
        3,
        "id<T> should be monomorphized into 3 concrete functions"
    );
    assert!(
        id_fns
            .iter()
            .any(|f| f.params[0].rep == PhysicalRep::Int(IntRep::UInt8)
                && f.ret == PhysicalRep::Int(IntRep::UInt8)),
        "id<Byte> must remain unboxed Int(UInt8)"
    );
    assert!(
        id_fns.iter().any(|f| {
            f.params[0].rep == PhysicalRep::Vec(Box::new(PhysicalRep::Int(IntRep::UInt8)))
                && f.ret == PhysicalRep::Vec(Box::new(PhysicalRep::Int(IntRep::UInt8)))
        }),
        "id<NonEmpty<Byte>> must remain unboxed Vec(Int(UInt8)) / Uint8Array"
    );
    assert!(
        id_fns
            .iter()
            .any(|f| f.params[0].rep == PhysicalRep::Int(IntRep::Int64)
                && f.ret == PhysicalRep::Int(IntRep::Int64)),
        "id<int> must specialize to Int(Int64)"
    );

    let js = assert_eval_js_parity(
        "mono-unbox-and-nonempty",
        mono_unbox_src,
        None,
        "10\n50000000000000000\nhibana\n",
    );
    assert!(
        js.contains("Uint8Array.from("),
        "Vec<Byte> must emit Uint8Array in JS:\n{js}"
    );

    // 空配列を `head` に渡すと Z3 が `len(v) > 0` 違反でコンパイル時に棄却する
    let bad_empty = r#"
type NonEmpty<T> = Vec<T>[v -> len(v) > 0]
fn head<T>(xs: NonEmpty<T>) -> T { xs[0] }
fn main() {
    let empty: Vec<int> = []
    put(head(empty))
}
"#;
    let err_empty = hibana::compile_to_core(bad_empty).unwrap_err();
    assert!(
        err_empty.msg.contains("細分化型の条件を証明できません"),
        "expected Z3 rejection on empty NonEmpty<int>, got: {err_empty}"
    );
}

#[test]
fn golden_option_result_question_mark_and_runtime_refine() {
    // 1. v0.1 `tests/programs/stdlib/result_propagation.hb` オラクル完全一致
    let res_prop_src = include_str!("../../../tests/programs/stdlib/result_propagation.hb");
    assert_eval_js_parity(
        "v01-result-propagation-oracle",
        res_prop_src,
        None,
        "14\nbad\nstd::Some(104)\nstd::None\nstd::Some(206)\nstd::None\n",
    );

    // 2. `try`、`Option::unwrap`、`unwrap_or`、および実行時細分化検査 `refine<T>(v)`（外側 `mut` 変数の評価前スナップショットを含む）
    let refine_and_std_src = r#"
use std -> *

type Title = String[s -> 1 <= len(s) && len(s) <= 5]
type Positive = int[n -> n > 0]

fn title(s: String) -> Result<Title, String> {
    refine<Title>(s)
}

fn require_pos_double(x: int) -> Result<Positive, String> {
    let p = refine<Positive>(x)?
    Ok(p * 2)
}

fn bound_check(limit: int, x: int) -> Result<int[n -> n > limit], String> {
    refine<int[n -> n > limit]>(x)
}

fn risky(n: int) -> int with Fail<String> {
    if n < 0 {
        Fail::fail('negative')
    }
    n * 10
}

fn main() {
    for s in ['ok', '', 'toolong'] {
        put(match title(s) {
            Ok(v)  -> 'ok:' + v
            Err(_) -> 'bad'
        })
    }

    put(require_pos_double(6))
    put(match require_pos_double(0) { Ok(_) -> 'ok', Err(_) -> 'err' })

    put(try { risky(4) })
    put(try { risky(-1) })
    put(Some(77).unwrap())
    put(unwrap_or(None, 99))

    // 外側変数と `mut` スナップショット検証（v0.1 runtime_refine.hb 準拠）
    put(bound_check(3, 5))
    put(match bound_check(3, 2) { Ok(_) -> 'ok', Err(_) -> 'err' })

    let mut m = 10
    let r = refine<int[n -> n < m]>({
        m = 0
        5
    })
    put(r)
    put(m)

    for lo in [1, 7] {
        put(match refine<int[n -> lo <= n && n < lo + 5]>(3) {
            Ok(v)  -> v
            Err(_) -> -1
        })
    }
}
"#;
    assert_eval_js_parity(
        "runtime-refine-and-try",
        refine_and_std_src,
        None,
        concat!(
            "ok:ok\nbad\nbad\n",
            "std::Ok(12)\nerr\n",
            "std::Ok(40)\nstd::Err(\"negative\")\n77\n99\n",
            "std::Ok(5)\nerr\n",
            "std::Ok(5)\n0\n",
            "3\n-1\n",
        ),
    );

    // 3. `?` を互換でない戻り値型の関数で使った場合のコンパイルエラー検証
    let bad_q_opt = r#"
use std -> *
fn bad(x: Option<int>) -> int {
    let v = x?
    v + 1
}
"#;
    let err_q = hibana::compile_to_core(bad_q_opt).unwrap_err();
    assert!(
        err_q.msg.contains("Option"),
        "expected Option '?' return type error, got: {err_q}"
    );

    let bad_q_res = r#"
use std -> *
fn step() -> Result<int, int> { Err(404) }
fn caller() -> Result<int, String> {
    let v = step()?
    Ok(v)
}
"#;
    let err_res = hibana::compile_to_core(bad_q_res).unwrap_err();
    assert!(
        err_res.msg.contains("型が一致しません"),
        "expected Result error-type mismatch rejection, got: {err_res}"
    );
}

#[test]
fn golden_multifile_use_resolution_visibility_and_ambiguity() {
    // 1. v0.1 `tests/programs/modules/modules.hb`（+ `support/math.hb`, `support/numbers.hb`）の読み取り専用オラクル実行
    let v01_modules_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/programs/modules");
    let v01_modules_src = fs::read_to_string(v01_modules_dir.join("modules.hb")).unwrap();
    assert_eval_js_parity(
        "v01-modules-oracle",
        &v01_modules_src,
        Some(&v01_modules_dir),
        "42\n6\n",
    );

    // 2. `pub` 境界・モジュール修飾表示名（`dep::Chosen(3)`）・選択インポート・CLI 実行の一致検証
    let dep_src = r#"
fn hidden() -> int { 41 }
struct Secret { value: int }
type Hidden = int
enum Private { PrivateValue }
trait Internal { fn value(self) -> int }

pub type Count = int[n -> n >= 0]
pub struct Point { value: Count }
pub enum Choice { Chosen(value: int), EmptyChoice }
pub capability Log {
    fn log(message: String) with {}
}

fn leaf_log() { Log::log('from-dep') }
pub fn exported_with_log() with Log { leaf_log() }

pub fn answer() -> Count with {} {
    let h = hidden()
    if h >= 0 { h + 1 } else { 0 }
}
"#;
    let main_src = r#"
use dep
use dep -> { EmptyChoice }

fn main() {
    let p = dep::Point { value: dep::answer() }
    put(p.value)
    put(dep::Chosen(3))
    put(EmptyChoice)
    with dep::Log { log(msg) -> put('[LOG] ' + msg) } in {
        dep::exported_with_log()
    }
}
"#;
    let ws = TempWorkspace::new("visibility", &[("dep.hb", dep_src), ("main.hb", main_src)]);
    assert_eval_js_parity(
        "multifile-visibility-and-effects",
        main_src,
        Some(ws.path()),
        "42\ndep::Chosen(3)\ndep::EmptyChoice\n[LOG] from-dep\n",
    );

    // CLI バイナリ（`hibana <path>`、`hibana check <path>`、`hibana build <path> -t js -o -`）でもマルチファイル `use` が解決・実行でき、旧 `hibana js` が拒否されることを検証
    let bin = env!("CARGO_BIN_EXE_hibana");
    let main_path = ws.path().join("main.hb");
    let cli_eval = Command::new(bin).arg(&main_path).output().unwrap();
    assert!(cli_eval.status.success());
    assert_eq!(
        String::from_utf8_lossy(&cli_eval.stdout),
        "42\ndep::Chosen(3)\ndep::EmptyChoice\n[LOG] from-dep\n"
    );
    let cli_check = Command::new(bin)
        .arg("check")
        .arg(&main_path)
        .output()
        .unwrap();
    assert!(cli_check.status.success());
    let cli_js = Command::new(bin)
        .args(["build", main_path.to_str().unwrap(), "-t", "js", "-o", "-"])
        .output()
        .unwrap();
    assert!(cli_js.status.success());
    let (node_ok, node_out, _) =
        run_node_js("cli-multifile", &String::from_utf8_lossy(&cli_js.stdout));
    assert!(node_ok);
    assert_eq!(
        node_out,
        "42\ndep::Chosen(3)\ndep::EmptyChoice\n[LOG] from-dep\n"
    );
    let legacy_js = Command::new(bin)
        .arg("js")
        .arg(&main_path)
        .output()
        .unwrap();
    assert!(!legacy_js.status.success());

    // 3. 非公開シンボルへのアクセスは `dep::name` / `use dep -> { name }` / `use dep -> *` いずれもコンパイルエラー
    for bad_src in [
        "use dep\nfn main() { put(dep::hidden()) }",
        "use dep -> { hidden }\nfn main() { put(hidden()) }",
        "use dep -> *\nfn main() { let _ = Secret { value: 1 } }",
        "use dep -> *\nfn main() { let _: Hidden = 1 }",
        "use dep -> *\nfn main() { let _ = PrivateValue }",
        "use dep -> { Private::PrivateValue }\nfn main() {}",
    ] {
        let err = hibana::compile_to_core_with_dir(bad_src, Some(ws.path())).unwrap_err();
        assert!(
            err.msg.contains("非公開") || err.msg.contains("見つかりません"),
            "expected visibility error for `{bad_src}`, got: {err}"
        );
    }

    // 4. `pub fn` / `pub trait` / `pub capability` の `with` 省略エラーと、非公開効果推論が `with {}` 境界で止まることの検証
    for missing_with in [
        "pub fn f() -> int { 1 }",
        "pub trait Bad { fn act(self) -> int }",
        "pub capability BadCap { fn act() -> int }",
    ] {
        let err = hibana::compile_to_core(missing_with).unwrap_err();
        assert!(
            err.msg.contains("with を明示"),
            "expected explicit `with` error, got: {err}"
        );
    }

    let leaky_dep = r#"
pub capability Log { fn log(m: String) with {} }
fn leaf() { Log::log('x') }
pub fn exported() with {} { leaf() }
"#;
    let ws_leak = TempWorkspace::new("leaky", &[("dep.hb", leaky_dep)]);
    let err_leak = hibana::compile_to_core_with_dir("use dep\nfn main() {}", Some(ws_leak.path()))
        .unwrap_err();
    assert!(
        err_leak.msg.contains("要求") || err_leak.msg.contains("with"),
        "expected leaked effect rejection in dep.hb, got: {err_leak}"
    );
    assert_eq!(err_leak.file_name.as_deref(), Some("dep.hb"));

    // 5. 複数モジュールからの同名未修飾インポートは曖昧エラー、モジュール修飾なら成功
    let ws_ambig = TempWorkspace::new(
        "ambig",
        &[
            ("alpha.hb", "pub fn pick() -> int with {} { 10 }"),
            ("beta.hb", "pub fn pick() -> int with {} { 20 }"),
        ],
    );
    let err_ambig = hibana::compile_to_core_with_dir(
        "use alpha -> *\nuse beta -> *\nfn main() { put(pick()) }",
        Some(ws_ambig.path()),
    )
    .unwrap_err();
    assert!(
        err_ambig.msg.contains("曖昧"),
        "expected ambiguous import error, got: {err_ambig}"
    );

    assert_eval_js_parity(
        "qualified-disambiguation",
        "use alpha\nuse beta\nfn main() { put(alpha::pick() + beta::pick()) }",
        Some(ws_ambig.path()),
        "30\n",
    );
}
