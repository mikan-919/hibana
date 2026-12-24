//! Phase 3 End-to-End Golden & Parity テストスイート。
//!
//! 検証項目:
//! 1. 一方通行衛生マクロ（`syntax` / `macro` / `quote` / `.do()`）の v0.1 全マクロテストスイート完全一致（Eval == Node.js）
//! 2. モジュール越しのマクロ解決・衛生マーク権限境界・アポストロフィ保持 `Text`・宣言マクロ・`std::math` 優先解決
//! 3. マクロ定義時の静的 `syn<Kind>` 検査エラーおよびマクロ展開後コードに対する Z3 細分化型コンパイル時棄却
//! 4. `Ref<T>` 可変参照セル（`new_ref` / `read` / `write` / 同一性 `==`）と `Ref<T>` 厳密不変性（共変サブタイプ拒否）
//! 5. `for .. in`（`a..b` 範囲境界伝播と `Vec<T>` 要素細分化述語維持）、`**` 右結合べき乗、テンプレート文字列、文字列 API、`std::math`
//! 6. `examples/first.hb` ショーケース（Eval == Node.js == `hibana test` == `hibana fmt` べき等性）
//! 7. `hibana test`（`test` / `describe` / `it` 成功・失敗集計・構文制約・CLI 終了コード）と `hibana fmt` 決定論的整形べき等性

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn run_node_js(label: &str, js_code: &str) -> (bool, String, String) {
    let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut path = std::env::temp_dir();
    path.push(format!(
        "hibana_v02_p3_{label}_{}_{id}.mjs",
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
        let dir = std::env::temp_dir().join(format!(
            "hibana_v02_p3_mod_{name}_{}_{id}",
            std::process::id()
        ));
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
fn golden_v01_macro_suites_eval_and_js_parity() {
    // 1. macros.hb: unless, pow, sum (括弧差し込み -sum(1 + 2) == -3), syntax Pair + $( ... )*
    let macros_src = include_str!("../../../tests/programs/macros/macros.hb");
    assert_eval_js_parity(
        "v01-macros-oracle",
        macros_src,
        None,
        "1\n81\n11\n-3\na\n10\nb\n20\n",
    );

    // 2. hygiene.hb: let / 組込名 len / match 腕 / 無名関数引数 / 構造体フィールド名の衛生マーク分離
    let hygiene_src = include_str!("../../../tests/programs/macros/hygiene.hb");
    assert_eval_js_parity("v01-hygiene-oracle", hygiene_src, None, "11\n21\n11\n11\n");

    // 3. interpolation.hb: syntax Tag (~ 隣接), quote 内文字列補間 '${tag.ident}', quote 外文字列の素通し
    let interp_src = include_str!("../../../tests/programs/macros/interpolation.hb");
    assert_eval_js_parity(
        "v01-interpolation-oracle",
        interp_src,
        None,
        "[section] start: math\nbody\n[section] end\nx:y\nn = 6, ok = true, braces = <}>\nplain ${ text\n",
    );

    // 4. quoted_block.hb: quote 内の let result が呼び出し側の result を汚染しない
    let qblock_src = include_str!("../../../tests/programs/macros/quoted_block.hb");
    assert_eval_js_parity("v01-quoted-block-oracle", qblock_src, None, "2\n3\n10\n");

    // 5. template.hb: .do() 雛形マクロ（return が呼び出し元関数へ抜けずマクロの値になる一方、差し込んだ block 内の return は関数を抜ける）
    let tmpl_src = include_str!("../../../tests/programs/macros/template.hb");
    assert_eval_js_parity("v01-template-oracle", tmpl_src, None, "11\n6\n2\n7\n()\n");
}

#[test]
fn golden_cross_module_macros_permissions_and_apostrophe_text() {
    // 1. JSX 風 <label>Don't use this</label> のアポストロフィ保持 Text とフォーマッタ往復
    let labels_mod = r#"
macro Label ('<' ~ 'label' '>' body:Text '</' ~ 'label' ~ '>') {
    quote { ${str_of(body)} }
}
macro Literal ('literal' ~ value:String) {
    quote { $value }
}
"#;
    let labels_main = r#"use labels

fn main() {
    put(<label>Don't use this</label>)
    put(literal'普通の文字列')
    put('Don\'t')
}
"#;
    assert_eq!(hibana::format_source(labels_main).unwrap(), labels_main);
    let ws_labels = TempWorkspace::new("text-apostrophes", &[("labels.hb", labels_mod)]);
    assert_eval_js_parity(
        "text-apostrophes",
        labels_main,
        Some(ws_labels.path()),
        "Don't use this\n普通の文字列\nDon't\n",
    );

    // 2. モジュール別の syntax / macro 名前空間（left::Item, right.Item, local Item）
    let ws_names = TempWorkspace::new(
        "macro-names",
        &[
            (
                "left.hb",
                "syntax Item = number:Int\nmacro read('left' item:Item) { quote { $item.number } }",
            ),
            (
                "right.hb",
                "syntax Item = word:Ident\nmacro read('right' item:Item) { quote { '${item.word}' } }",
            ),
        ],
    );
    let names_main = r#"
use left
use right
use left -> {Item}
use right -> *
syntax Item = value:String
macro read('here' item:Item) { quote { $item.value } }
macro both('both' l:left::Item r:right.Item) {
    quote {
        put($l.number)
        put('${r.word}')
    }
}
fn main() {
    put(left 1)
    put(right apple)
    put(here 'local')
    both 2 pear
}
"#;
    assert_eval_js_parity(
        "module-scoped-syntax-and-macros",
        names_main,
        Some(ws_names.path()),
        "1\napple\nlocal\n2\npear\n",
    );
    let ambig_rule = hibana::compile_to_core_with_dir(
        "use left -> {Item}\nuse right -> {Item}\nsyntax Both = Item\nfn main() {}",
        Some(ws_names.path()),
    )
    .unwrap_err();
    assert!(
        ambig_rule.msg.contains("left::Item") && ambig_rule.msg.contains("right::Item"),
        "got: {ambig_rule}"
    );
    let unimported_rule = hibana::compile_to_core_with_dir(
        "use left\nsyntax Wrong = Item\nfn main() {}",
        Some(ws_names.path()),
    )
    .unwrap_err();
    assert!(
        unimported_rule.msg.contains("未定義の規則 Item"),
        "got: {unimported_rule}"
    );

    // 3. マクロ候補解決がトークンの出自モジュールに従うこと（a.hb 内の hidden_value + $value）
    let ws_scope = TempWorkspace::new(
        "macro-origin-scope",
        &[
            (
                "a.hb",
                "use hidden\nmacro pick('pick') { quote { 1 } }\nmacro wrap('wrap' value:Expr) { quote { hidden_value + $value } }\nfn wrap() -> int { 0 }",
            ),
            ("b.hb", "macro pick('pick') { quote { 10 } }"),
            (
                "hidden.hb",
                "macro hidden_value('hidden_value') { quote { 100 } }",
            ),
        ],
    );
    assert_eval_js_parity(
        "macro-origin-candidates",
        "use a -> {wrap}\nuse b -> {pick}\nfn main() {\n    let hidden_value = 2\n    put(wrap pick)\n    put(hidden_value)\n}",
        Some(ws_scope.path()),
        "110\n2\n",
    );
    let ambig_macro = hibana::compile_to_core_with_dir(
        "use b\nuse a\nfn main() { put(pick) }",
        Some(ws_scope.path()),
    )
    .unwrap_err();
    assert!(
        ambig_macro
            .msg
            .contains("Ambiguous macro match（a::pick, b::pick）"),
        "got: {ambig_macro}"
    );

    // 4. 宣言マクロ（-> Decl）の生成名が呼び出し元モジュールに属すること
    let ws_decl = TempWorkspace::new(
        "decl-macro",
        &[
            ("generated.hb", "use generator -> {install}\ninstall"),
            (
                "generator.hb",
                "macro install('install') -> Decl {\n    let exported = ident('answer')\n    quote {\n        fn hidden() -> int { 42 }\n        pub fn $exported() -> int with {} { hidden() }\n    }\n}",
            ),
        ],
    );
    assert_eval_js_parity(
        "decl-macro-imported",
        "use generated\nfn main() { put(generated::answer()) }",
        Some(ws_decl.path()),
        "42\n",
    );

    // 5. 衛生権限境界: マクロ展開コードは定義モジュールの非公開関数・非公開構造体を使えるが、呼び出し側が差し込んだ式は呼び出し側の権限のまま検査される
    let ws_perm = TempWorkspace::new(
        "macro-permissions",
        &[(
            "lib.hb",
            "fn helper(x: int) -> int { x * 10 }\nstruct Secret { v: int }\nmacro boxed('boxed' x:Expr) { quote { helper(Secret { v: $x }.v) + { let s = Secret { v: 1 }\n s.v } } }",
        )],
    );
    assert_eval_js_parity(
        "macro-private-def-permission",
        "use lib\nfn main() {\n    let v = 2\n    put(boxed v)\n}",
        Some(ws_perm.path()),
        "21\n",
    );
    let caller_leak = hibana::compile_to_core_with_dir(
        "use lib\nfn main() { put(boxed lib::helper(1)) }",
        Some(ws_perm.path()),
    )
    .unwrap_err();
    assert!(
        caller_leak.msg.contains("非公開"),
        "caller-spliced private access must fail, got: {caller_leak}"
    );

    // 6. 公開宣言に非公開型を露出させた場合の拒否
    for (dep_code, decl_name) in [
        (
            "struct Secret { v: int }\npub struct Wrapper { s: Secret }",
            "dep::Wrapper",
        ),
        (
            "struct Secret { v: int }\npub fn leak() -> Secret with {} { Secret { v: 1 } }",
            "dep::leak",
        ),
        (
            "enum Secret { A }\npub enum Choice { Hidden(s: Secret) }",
            "dep::Choice",
        ),
        (
            "trait Internal { fn value(self) -> int }\npub fn need() -> int with Internal { Internal::value() }",
            "dep::need",
        ),
    ] {
        let ws_priv = TempWorkspace::new("pub-leak", &[("dep.hb", dep_code)]);
        let err = hibana::compile_to_core_with_dir("use dep\nfn main() {}", Some(ws_priv.path()))
            .unwrap_err();
        assert!(
            err.msg
                .contains(&format!("公開宣言 {decl_name} に非公開型")),
            "expected private-type leak error for {decl_name}, got: {err}"
        );
    }

    // 7. 組込 `std` / `std::math` がローカルの `std.hb` / `std/math.hb` より優先されること
    let ws_builtin = TempWorkspace::new(
        "builtin-precedence",
        &[("std.hb", "@"), ("std/math.hb", "@")],
    );
    assert_eval_js_parity(
        "builtin-std-math-precedence",
        "use std\nuse std::math\nfn main() { put(math::sqrt(9.0)) }",
        Some(ws_builtin.path()),
        "3\n",
    );
}

#[test]
fn golden_macro_static_validation_and_z3_rejection_after_expansion() {
    // 1. マクロ定義時の静的 syn<Kind> 検査エラー（未呼出でもコンパイル時に検出）
    for (bad_macro, needle) in [
        (
            "macro m('m' x:Expr) { quote { $y } }\nfn main() {}",
            "未定義の変数 y",
        ),
        (
            "macro m('m' x:Expr) { quote { $x.missing } }\nfn main() {}",
            "syn<Expr> にフィールドは無い",
        ),
        (
            "syntax Pair = k:Ident '=' v:Expr\nmacro m('m' p:Pair) { quote { $p.missing } }\nfn main() {}",
            "フィールド missing は無い",
        ),
        (
            "macro m('m' xs:Expr*) { quote { $xs } }\nfn main() {}",
            "配列の束縛なので $( ... )* の中で展開",
        ),
        (
            "macro m('m' x:Expr) { quote { $( $x )* } }\nfn main() {}",
            "$( ... )* の中に配列の束縛がありません",
        ),
        (
            "macro m('m' x:Expr) { int_of(x) }\nfn main() {}",
            "int_of には Int の束縛が必要",
        ),
        ("macro m('m' x:Expr) { 1 }\nfn main() {}", "syn が必要"),
        (
            "macro m('m' x:Expr) { let y = x.do()\n quote { 1 } }\nfn main() {}",
            "quote と .do() は同じマクロで混ぜられません",
        ),
    ] {
        let err = hibana::compile_to_core(bad_macro).unwrap_err();
        assert!(
            err.msg.contains(needle),
            "expected `{needle}` for `{bad_macro}`, got: {err}"
        );
    }

    // 2. マクロ展開後のコードに対しても Z3 細分化型検証が厳密に働き、違反を静的に棄却する
    let z3_reject_in_macro = r#"
macro Unless('unless' expr:Expr block:Block) {
    quote { if !($expr) $block }
}
type NonZero = int[x -> x != 0]
fn safe_div(a: int, b: NonZero) -> int { a / b }

fn main() {
    let d = 0
    // !(d == 1) からは d != 0 が導けないため、マクロ展開後に Z3 がコンパイル時棄却する
    unless d == 1 {
        put(safe_div(10, d))
    }
}
"#;
    let err_z3 = hibana::compile_to_core(z3_reject_in_macro).unwrap_err();
    assert!(
        err_z3.msg.contains("細分化型の条件を証明できません"),
        "expected Z3 refinement rejection inside macro expansion, got: {err_z3}"
    );
}

#[test]
fn golden_ref_invariance_for_loops_pow_strings_and_math() {
    // 1. v0.1 basics/ref.hb（Ref<T> + クロージャ共有 + with ハンドラ共有 + 同一性 ==）
    let ref_src = include_str!("../../../tests/programs/basics/ref.hb");
    assert_eval_js_parity("v01-ref-oracle", ref_src, None, "2\n[\"a\", \"b\"]\ntrue\n");

    // 2. v0.1 basics/capture.hb（無名関数は let mut 変数を値キャプチャし、Ref<T> と明確に区別される）
    let cap_src = include_str!("../../../tests/programs/basics/capture.hb");
    assert_eval_js_parity("v01-capture-oracle", cap_src, None, "1\n2\n");

    // 3. Ref<T> の厳密な不変性（Invariance）: Ref<Pos> を Ref<int> に渡すことも、Ref<int> を Ref<Pos> に渡すことも静的に拒否する！
    let ref_covariant_bad = r#"
type Pos = int[x -> x > 0]
fn clobber(r: Ref<int>) {
    write(r, -5)
}
fn main() {
    let rp: Ref<Pos> = new_ref(10)
    clobber(rp)
}
"#;
    let err_cov = hibana::compile_to_core(ref_covariant_bad).unwrap_err();
    assert!(
        err_cov.msg.contains("不変") || err_cov.msg.contains("細分化型の条件を証明できません"),
        "Ref<Pos> -> Ref<int> must be rejected for soundness, got: {err_cov}"
    );

    let ref_contravariant_bad = r#"
type Pos = int[x -> x > 0]
fn read_pos(r: Ref<Pos>) -> Pos {
    read(r)
}
fn main() {
    let ri: Ref<int> = new_ref(10)
    put(read_pos(ri))
}
"#;
    let err_contra = hibana::compile_to_core(ref_contravariant_bad).unwrap_err();
    assert!(
        err_contra.msg.contains("不変")
            || err_contra.msg.contains("細分化型の条件を証明できません"),
        "Ref<int> -> Ref<Pos> must be rejected, got: {err_contra}"
    );

    // 一方、同じ細分化型 `Ref<Pos>` 同士の受け渡しと `write(rp, 0)` の細分化違反検出は正しく機能する
    let ref_write_bad = r#"
type Pos = int[x -> x > 0]
fn main() {
    let rp: Ref<Pos> = new_ref(10)
    write(rp, 0)
}
"#;
    let err_write = hibana::compile_to_core(ref_write_bad).unwrap_err();
    assert!(
        err_write.msg.contains("細分化型の条件を証明できません"),
        "write(Ref<Pos>, 0) must fail Z3 check, got: {err_write}"
    );

    // 4. v0.1 basics/loop_control.hb（while + for i in a..b + for x in Vec + with ネスト内 break/continue + 終端1回評価）
    let loop_src = include_str!("../../../tests/programs/basics/loop_control.hb");
    assert_eval_js_parity(
        "v01-loop-control-oracle",
        loop_src,
        None,
        "10\n12\n30\n32\n4\n101\n1\n9\n1\n2\n0\n",
    );

    // 5. `for x in xs` で `Vec<Pos>` の要素細分化条件 `x > 0` が Z3 に保持され、ゼロ除算証明を通過すること
    let for_refined_vec = r#"
type Pos = int[v -> v > 0]
fn main() {
    let xs: Vec<Pos> = [2, 5, 10]
    let mut total = 0
    for x in xs {
        // x: Pos (x > 0) が保たれるため Z3 が x != 0 を証明する
        total = total + (100 / x)
    }
    put(total)
}
"#;
    assert_eval_js_parity(
        "for-vec-preserves-refinement",
        for_refined_vec,
        None,
        "80\n",
    );

    // 6. v0.1 basics/pow.hb（`**` が単項 `-` より強く右結合: `-2 ** 2 == -4`, `2 ** 3 ** 2 == 512`）
    let pow_src = include_str!("../../../tests/programs/basics/pow.hb");
    assert_eval_js_parity(
        "v01-pow-oracle",
        pow_src,
        None,
        "1024\n-4\n-8\n512\n12\n1\n4503599627370496\n-1\n1\n",
    );

    // 7. v0.1 basics/strings.hb（`split` UTF-8 コードポイント分割、`slice`、`starts_with`、`for i in 0..len(parts)` 境界証明省略）
    let strings_src = include_str!("../../../tests/programs/basics/strings.hb");
    assert_eval_js_parity(
        "v01-strings-oracle",
        strings_src,
        None,
        concat!(
            "Hello, hibana!\n",
            "4\n",
            "user\n42\nposts\n",
            "[][user][42][posts]\n",
            "[]\n",
            "[\"a\", \"b\", \"c\"]\n",
            "[\"a\", \"é\", \"🙂\"]\n",
            "[\"a\", \"\", \"b\"]\n",
            "[\"\"]\n",
            "hib3true\n",
            "id is 42\n",
        ),
    );
}

#[test]
fn golden_examples_first_hb_test_runner_and_fmt_idempotency() {
    // 1. examples/first.hb の Eval == Node.js 出力一致・組込テスト成功・fmt べき等性
    let first_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first.hb");
    let first_src = fs::read_to_string(&first_path).expect("read examples/first.hb");
    assert_eval_js_parity(
        "examples-first-hb",
        &first_src,
        first_path.parent(),
        concat!(
            "Hello, world!\n",
            "[section] start: math test\n",
            "20.248456731316587\n",
            "6\n",
            "[section] end: math test\n",
            "uid = 1\n",
            "100 / d = 20\n",
            "Circle at (0, 0), r=10\n",
            "[DEBUG] Empty shape\n",
            "sum of digits = 16\n",
            "digit: 7\n",
            "error: not a digit\n",
        ),
    );

    let first_tests = hibana::run_tests_with_dir(&first_src, first_path.parent()).unwrap();
    assert_eq!(first_tests.total, 1);
    assert_eq!(first_tests.passed, 1);

    let fmt1 = hibana::format_source(&first_src).expect("format first.hb");
    let fmt2 = hibana::format_source(&fmt1).expect("format first.hb twice");
    assert_eq!(fmt1, fmt2, "hibana fmt must be strictly idempotent");

    // 整形後のソースも意味が変わらず同じ出力を返すこと
    assert_eval_js_parity(
        "examples-first-formatted",
        &fmt1,
        first_path.parent(),
        concat!(
            "Hello, world!\n",
            "[section] start: math test\n",
            "20.248456731316587\n",
            "6\n",
            "[section] end: math test\n",
            "uid = 1\n",
            "100 / d = 20\n",
            "Circle at (0, 0), r=10\n",
            "[DEBUG] Empty shape\n",
            "sum of digits = 16\n",
            "digit: 7\n",
            "error: not a digit\n",
        ),
    );

    // 2. `test` / `describe` / `it` の詳細な意味論（setup のケースごとの独立再実行、失敗カウント、CLI 終了コード）
    let suite_src = r#"
use std -> *

test '単体テスト' {
    assert_eq(2 + 3, 5)
}

test '配列操作' {
    let cell = new_ref(10)
    describe '更新と独立性' {
        it '1 回目の加算' {
            write(cell, read(cell) + 5)
            assert_eq(read(cell), 15)
        }
        it '2 回目も初期値 10 から始まる' {
            assert_eq(read(cell), 10)
        }
    }
}
"#;
    let summary = hibana::run_tests(suite_src).unwrap();
    assert_eq!(summary.total, 3);
    assert_eq!(summary.passed, 3);
    assert_eq!(summary.cases[0].name, "単体テスト");
    assert_eq!(
        summary.cases[1].name,
        "配列操作 / 更新と独立性 / 1 回目の加算"
    );
    assert_eq!(
        summary.cases[2].name,
        "配列操作 / 更新と独立性 / 2 回目も初期値 10 から始まる"
    );

    // 失敗を含むテストスイートを CLI `hibana test` で実行すると失敗件数を表示して終了コード 1 を返す
    let failing_suite = r#"
use std -> *

test 'pass case' {
    assert_eq(1, 1)
}

test 'fail case' {
    assert_eq(1, 2)
}
"#;
    let ws_cli = TempWorkspace::new(
        "cli-test-and-fmt",
        &[
            ("ok_suite.hb", suite_src),
            ("fail_suite.hb", failing_suite),
            ("messy.hb", "fn   main( ){\nlet   x=1 +  2\nput( x )\n}\n"),
        ],
    );
    let bin = env!("CARGO_BIN_EXE_hibana");

    let ok_cmd = Command::new(bin)
        .arg("test")
        .arg(ws_cli.path().join("ok_suite.hb"))
        .output()
        .unwrap();
    assert!(
        ok_cmd.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok_cmd.stderr)
    );
    let ok_stdout = String::from_utf8_lossy(&ok_cmd.stdout);
    assert!(ok_stdout.contains("3 件中 3 件が成功"), "got: {ok_stdout}");

    let fail_cmd = Command::new(bin)
        .arg("test")
        .arg(ws_cli.path().join("fail_suite.hb"))
        .output()
        .unwrap();
    assert_eq!(fail_cmd.status.code(), Some(1));
    let fail_stdout = String::from_utf8_lossy(&fail_cmd.stdout);
    assert!(
        fail_stdout.contains("ok   pass case")
            && fail_stdout.contains("失敗 fail case")
            && fail_stdout.contains("2 件中 1 件が成功"),
        "got: {fail_stdout}"
    );

    // `describe` ブロックの後に通常の文を書いた場合や `it` が空の場合は構文エラーになること
    for bad_test in [
        "test 'bad' {\n    describe 'g' { it 'a' {} }\n    let x = 1\n}",
        "test 'empty' {\n    describe 'g' {}\n}",
    ] {
        assert!(
            hibana::run_tests(bad_test).is_err(),
            "expected test syntax rejection for:\n{bad_test}"
        );
    }

    // CLI `hibana fmt` の in-place 整形とべき等性検証
    let messy_path = ws_cli.path().join("messy.hb");
    let fmt_cmd = Command::new(bin)
        .arg("fmt")
        .arg(&messy_path)
        .output()
        .unwrap();
    assert!(fmt_cmd.status.success());
    let formatted_once = fs::read_to_string(&messy_path).unwrap();
    assert_eq!(
        formatted_once,
        "fn main() {\n    let x = 1 + 2\n    put(x)\n}\n"
    );
    let fmt_cmd2 = Command::new(bin)
        .arg("fmt")
        .arg(&messy_path)
        .output()
        .unwrap();
    assert!(fmt_cmd2.status.success());
    assert_eq!(fs::read_to_string(&messy_path).unwrap(), formatted_once);
}
