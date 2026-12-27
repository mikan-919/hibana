//! Hibana v0.5.1 `verify` 構文・`.spec.hb` 自動ペアリング・純 Rust シンボリック証明・反例生成・空虚前提/循環補題拒否・4 バックエンド完全ゼロコスト消去 統合テストスイート。

mod common;

use hibana::{BuildTarget, TargetOs, build_file_for_target, emit_wasm_main_runner_mjs};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hibana_v060_verify_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn hibana_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_hibana"))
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

#[test]
fn arithmetic_branch_adt_struct_vec_and_multifn_laws_prove_cleanly() {
    let src = r#"
use std -> *

pub struct Ledger {
    alice: int,
    bob: int,
}

pub fn clamp(x: int, lo: int, hi: int) -> int with {} {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

pub fn transfer(s: Ledger, amount: int) -> Result<Ledger, String> with {} {
    if amount < 0 {
        Err('negative')
    } else if s.alice < amount {
        Err('insufficient')
    } else {
        Ok(Ledger {
            alice: s.alice - amount,
            bob: s.bob + amount,
        })
    }
}

pub fn encode_zig(x: int) -> int with {} {
    if x >= 0 {
        x * 2
    } else {
        (-x) * 2 - 1
    }
}

pub fn decode_zig(z: int) -> int with {} {
    if z % 2 == 0 {
        z / 2
    } else {
        -((z + 1) / 2)
    }
}

fn sum_n(n: int) -> int {
    if n <= 0 {
        0
    } else {
        n + sum_n(n - 1)
    }
}

fn lemma_sum_n_closed_form(n: int[k -> k >= 0]) {
    if n == 0 {
        assert(2 * sum_n(0) == 0)
    } else {
        lemma_sum_n_closed_form(n - 1)
    }
    assert(sum_n(n) >= n)
}

enum Tree {
    Leaf(v: int),
    Branch(left: Tree, right: Tree),
}

fn tree_mirror(t: Tree) -> Tree {
    match t {
        Leaf(v) -> Leaf(v),
        Branch(l, r) -> Branch(tree_mirror(r), tree_mirror(l)),
    }
}

verify 'zero args constant proof' () {
    assert(clamp(15, 0, 10) == 10)
}

verify 'clamp bounds and idempotence' (x: int, lo: int, hi: int[h -> lo <= h]) {
    let y = clamp(x, lo, hi)
    assert(lo <= y && y <= hi)
    assert(clamp(y, lo, hi) == y)
}

verify 'ledger transfer conservation and non-negativity' (s: Ledger, amount: int) {
    assume(s.alice >= 0 && s.bob >= 0)
    match transfer(s, amount) {
        Ok(next) -> {
            assert(next.alice >= 0 && next.bob >= 0)
            assert(next.alice + next.bob == s.alice + s.bob)
        },
        Err(_) -> assert(amount < 0 || s.alice < amount),
    }
}

verify 'zigzag roundtrip across encode and decode' (x: int) {
    let z = encode_zig(x)
    assert(z >= 0)
    assert(decode_zig(z) == x)
}

verify 'vec length push and set_at read-over-write' (xs: Vec<int>, v: int, w: int, i: int, j: int) {
    assume(0 <= i && i < len(xs))
    assume(0 <= j && j < len(xs) && i != j)
    let empty: Vec<int> = []
    assert(len(empty) == 0)
    assert(len([7, 8, 9, 10]) == 4)
    let p = xs.push(v)
    assert(p.len() == xs.len() + 1)
    assert(p[xs.len()] == v)
    let u = xs.set_at(i, w)
    assert(u.len() == xs.len())
    assert(u[i] == w)
    assert(u[j] == xs[j])
}

verify 'inductive lemma proves sum_n >= n and mirror involution on depth-1 tree' (n: int[k -> k >= 0], a: int, b: int) {
    lemma_sum_n_closed_form(n)
    assert(sum_n(n) >= n)
    let t = Branch(Leaf(a), Leaf(b))
    assert(tree_mirror(tree_mirror(t)) == t)
}

fn main() {
    println(decode_zig(encode_zig(-17)).to_string())
}
"#;
    hibana::check_source_with_dir(src, None).expect("all proofs should pass");
    let out = hibana::eval(src).expect("eval");
    assert_eq!(out.stdout, "-17\n");
}

#[test]
fn bug_injection_emits_concrete_counterexample_and_blocks_compile() {
    let dir = make_temp_dir("counterexample");
    let hb = dir.join("clamp.hb");
    let spec = dir.join("clamp.spec.hb");

    fs::write(
        &hb,
        r#"pub fn clamp(x: int, lo: int, hi: int) -> int with {} {
    if x < lo {
        lo
    } else if x >= hi {
        hi + 1
    } else {
        x
    }
}

fn main() {
    println(clamp(5, 0, 5).to_string())
}
"#,
    )
    .unwrap();

    fs::write(
        &spec,
        r#"verify 'clamp stays within bounds' (x: int, lo: int, hi: int[h -> lo <= h]) {
    let y = clamp(x, lo, hi)
    assert(lo <= y && y <= hi)
}
"#,
    )
    .unwrap();

    let err = hibana::check_file(&hb).expect_err("buggy clamp must be rejected by companion spec");
    let rendered = err.to_string();
    assert!(
        rendered.contains("証明失敗 ['clamp stays within bounds']"),
        "rendered: {rendered}"
    );
    assert!(rendered.contains("反例"), "rendered: {rendered}");
    assert!(rendered.contains("x ="), "rendered: {rendered}");
    assert!(rendered.contains("lo ="), "rendered: {rendered}");
    assert!(rendered.contains("hi ="), "rendered: {rendered}");

    // CLI `hibana check clamp.hb` と `hibana build clamp.hb` も `.spec.hb` を CLI 引数に渡さなくても失敗すること
    let check_cmd = Command::new(hibana_bin())
        .arg("check")
        .arg(&hb)
        .output()
        .unwrap();
    assert!(!check_cmd.status.success());
    let stderr = String::from_utf8_lossy(&check_cmd.stderr);
    assert!(stderr.contains("証明失敗"), "stderr: {stderr}");
    assert!(stderr.contains("反例"), "stderr: {stderr}");

    let build_cmd = Command::new(hibana_bin())
        .args(["build", hb.to_str().unwrap(), "-t", "js"])
        .output()
        .unwrap();
    assert!(!build_cmd.status.success());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn vacuous_preconditions_cyclic_lemmas_and_spec_impurity_are_rejected() {
    let vac1 = r#"
verify 'vacuous assume' (x: int) {
    assume(x > 0 && x < 0)
    assert(1 == 2)
}
"#;
    let e1 = hibana::check_source_with_dir(vac1, None)
        .unwrap_err()
        .to_string();
    assert!(
        e1.contains("前提条件が矛盾しているため空虚な仕様です"),
        "e1: {e1}"
    );

    let vac2 = r#"
verify 'vacuous refinement' (a: int[x -> x >= 10], b: int[y -> y <= 5 && a <= y]) {
    assert(a == b)
}
"#;
    let e2 = hibana::check_source_with_dir(vac2, None)
        .unwrap_err()
        .to_string();
    assert!(
        e2.contains("前提条件が矛盾しているため空虚な仕様です"),
        "e2: {e2}"
    );

    let cyc = r#"
use std -> { assert }

fn lemma_even(n: int) {
    lemma_odd(n)
    assert(n == n)
}

fn lemma_odd(n: int) {
    lemma_even(n)
    assert(n == n)
}

verify 'cyclic lemma' (n: int) {
    lemma_even(n)
    assert(n == n)
}
"#;
    let e3 = hibana::check_source_with_dir(cyc, None)
        .unwrap_err()
        .to_string();
    assert!(e3.contains("循環"), "e3: {e3}");

    let impure_verify = r#"
fn log_and_inc(x: int) -> int {
    println(x.to_string())
    x + 1
}

verify 'impure call in verify' (x: int) {
    assert(log_and_inc(x) > x)
}
"#;
    assert!(hibana::check_source_with_dir(impure_verify, None).is_err());

    // `.hb` から `.spec.hb` を `use` することの禁止・`.spec.hb` 内の副作用/Ref/main 禁止
    let dir = make_temp_dir("purity_gate");
    fs::write(
        dir.join("helper.spec.hb"),
        "fn spec_fn(x: int) -> int { x + 1 }\n",
    )
    .unwrap();
    fs::write(
        dir.join("bad_use.hb"),
        "use helper.spec -> *\nfn main() {}\n",
    )
    .unwrap();
    assert!(hibana::check_file(&dir.join("bad_use.hb")).is_err());

    fs::write(
        dir.join("impure.spec.hb"),
        "fn bad() { let r = Ref::new(1); r.set(2) }\n",
    )
    .unwrap();
    let e_ref = hibana::check_file(&dir.join("impure.spec.hb"))
        .unwrap_err()
        .to_string();
    assert!(e_ref.contains("Ref"), "e_ref: {e_ref}");

    fs::write(
        dir.join("has_main.spec.hb"),
        "fn main() { println('bad') }\n",
    )
    .unwrap();
    assert!(hibana::check_file(&dir.join("has_main.spec.hb")).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn companion_spec_auto_applies_on_use_and_entry_with_exact_zero_byte_overhead_across_4_backends() {
    let dir_plain = make_temp_dir("zero_overhead_plain");
    let dir_spec = make_temp_dir("zero_overhead_spec");

    let math_hb = r#"pub fn clamp(x: int, lo: int, hi: int) -> int with {} {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

fn secret_double(v: int) -> int {
    v * 2
}
"#;

    let math_spec_hb = r#"struct SpecGhost {
    lo: int,
    hi: int,
}

fn ghost_width(g: SpecGhost) -> int {
    g.hi - g.lo
}

verify 'math clamp bounds and private access' (x: int, lo: int, hi: int[h -> lo <= h]) {
    let y = clamp(x, lo, hi)
    let g = SpecGhost { lo: lo, hi: hi }
    assert(ghost_width(g) >= 0)
    assert(lo <= y && y <= hi)
    assert(secret_double(y) == y + y)
}
"#;

    let main_hb = r#"use math -> { clamp }

fn score(a: int, b: int) -> int {
    clamp(a + b, 0, 100)
}

fn main() {
    println(score(45, 80).to_string())
}
"#;

    let main_spec_hb = r#"verify 'main score is bounded 0..=100' (a: int, b: int) {
    let s = score(a, b)
    assert(0 <= s && s <= 100)
}
"#;

    // 1. `.spec.hb` なしのディレクトリ
    fs::write(dir_plain.join("math.hb"), math_hb).unwrap();
    fs::write(dir_plain.join("main.hb"), main_hb).unwrap();

    // 2. `.spec.hb` 付き（`main.spec.hb` + `use` 先の `math.spec.hb`）のディレクトリ
    fs::write(dir_spec.join("math.hb"), math_hb).unwrap();
    fs::write(dir_spec.join("math.spec.hb"), math_spec_hb).unwrap();
    fs::write(dir_spec.join("main.hb"), main_hb).unwrap();
    fs::write(dir_spec.join("main.spec.hb"), main_spec_hb).unwrap();

    let plain_main = dir_plain.join("main.hb");
    let spec_main = dir_spec.join("main.hb");

    // 4 バックエンド出力（JS / WASM / Linux ELF64 / Windows PE32+）が 1 バイトの差もなく完全一致すること!
    let js_plain = build_file_for_target(&plain_main, BuildTarget::Js).unwrap();
    let js_spec = build_file_for_target(&spec_main, BuildTarget::Js).unwrap();
    assert_eq!(
        js_plain, js_spec,
        "JS output must have 0-byte diff with .spec.hb"
    );

    let wasm_plain = build_file_for_target(&plain_main, BuildTarget::Wasm).unwrap();
    let wasm_spec = build_file_for_target(&spec_main, BuildTarget::Wasm).unwrap();
    assert_eq!(
        wasm_plain, wasm_spec,
        "WASM output must have 0-byte diff with .spec.hb"
    );

    let elf_plain = build_file_for_target(&plain_main, BuildTarget::LinuxX64).unwrap();
    let elf_spec = build_file_for_target(&spec_main, BuildTarget::LinuxX64).unwrap();
    assert_eq!(
        elf_plain, elf_spec,
        "Linux ELF64 output must have 0-byte diff with .spec.hb"
    );

    let pe_plain = build_file_for_target(&plain_main, BuildTarget::WindowsX64).unwrap();
    let pe_spec = build_file_for_target(&spec_main, BuildTarget::WindowsX64).unwrap();
    assert_eq!(
        pe_plain, pe_spec,
        "Windows PE32+ output must have 0-byte diff with .spec.hb"
    );

    // 実行動作も 4 バックエンドすべてで `"100\n"` を出力すること
    let host = hibana::default_host_externs(Some(&dir_spec));
    let ev = hibana::eval_file_with_host(&spec_main, &host).unwrap();
    assert_eq!(ev.stdout, "100\n");

    let (js_ok, js_out, js_err) =
        run_node_script(&dir_spec, "app.mjs", std::str::from_utf8(&js_spec).unwrap());
    assert!(js_ok, "JS failed: {js_err}");
    assert_eq!(js_out, "100\n");

    fs::write(dir_spec.join("app.wasm"), &wasm_spec).unwrap();
    let runner = emit_wasm_main_runner_mjs("./app.wasm");
    let (wasm_ok, wasm_out, wasm_err) = run_node_script(&dir_spec, "run_wasm.mjs", &runner);
    assert!(wasm_ok, "WASM failed: {wasm_err}");
    assert_eq!(wasm_out, "100\n");

    if let Some(TargetOs::LinuxX64) = common::host_exec_target() {
        let bin =
            common::write_native_binary(&dir_spec, "main_spec", TargetOs::LinuxX64, &elf_spec);
        let out = Command::new(&bin).current_dir(&dir_spec).output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), "100\n");
    }

    // `use` されている `math.hb` にバグを入れたとき、`main.hb` だけをビルドしても `math.spec.hb` が発動してブロックすること!
    fs::write(
        dir_spec.join("math.hb"),
        r#"pub fn clamp(x: int, lo: int, hi: int) -> int with {} {
    x
}

fn secret_double(v: int) -> int {
    v * 2
}
"#,
    )
    .unwrap();
    let blocked = build_file_for_target(&spec_main, BuildTarget::LinuxX64);
    assert!(
        blocked.is_err(),
        "building main.hb must enforce math.spec.hb on imported math.hb"
    );

    let _ = fs::remove_dir_all(&dir_plain);
    let _ = fs::remove_dir_all(&dir_spec);
}

#[test]
fn cli_hibana_verify_strict_and_fmt_idempotency_work() {
    let dir = make_temp_dir("cli_verify_fmt");
    let sub = dir.join("pkg");
    fs::create_dir_all(&sub).unwrap();

    let raw_spec = "verify   ' messy   format '  ( x : int , lo : int , hi : int[ h -> lo <= h ] ) {\nassume( lo <= x )\nlet y = x\nassert( lo <= y )\n}\n";
    let spec_file = sub.join("rule.spec.hb");
    fs::write(&spec_file, raw_spec).unwrap();

    // 1. `hibana fmt` の 2 回適用完全べき等性
    let fmt1 = Command::new(hibana_bin())
        .arg("fmt")
        .arg(&spec_file)
        .output()
        .unwrap();
    assert!(fmt1.status.success());
    let after1 = fs::read_to_string(&spec_file).unwrap();
    assert!(
        after1.contains("verify ' messy   format ' (x: int, lo: int, hi: int[h -> lo <= h]) {"),
        "after1:\n{after1}"
    );
    let fmt2 = Command::new(hibana_bin())
        .arg("fmt")
        .arg(&spec_file)
        .output()
        .unwrap();
    assert!(fmt2.status.success());
    let after2 = fs::read_to_string(&spec_file).unwrap();
    assert_eq!(
        after1, after2,
        "hibana fmt must be strictly idempotent on .spec.hb"
    );

    // 2. `hibana verify <ディレクトリ> --strict` が再帰走査して成功し、件数を表示すること
    let ver_ok = Command::new(hibana_bin())
        .args(["verify", dir.to_str().unwrap(), "--strict"])
        .output()
        .unwrap();
    assert!(
        ver_ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ver_ok.stderr)
    );
    let v_stdout = String::from_utf8_lossy(&ver_ok.stdout);
    assert!(
        v_stdout.contains("1 件の verify を証明しました"),
        "stdout: {v_stdout}"
    );

    // 3. `verify` が 0 件のファイルに対して `--strict` は非ゼロ終了、非 `--strict` は正常終了すること
    let no_verify_dir = make_temp_dir("no_verify");
    let plain_hb = no_verify_dir.join("plain.hb");
    fs::write(&plain_hb, "fn add(a: int, b: int) -> int { a + b }\n").unwrap();

    let non_strict = Command::new(hibana_bin())
        .arg("verify")
        .arg(&no_verify_dir)
        .output()
        .unwrap();
    assert!(non_strict.status.success());

    let strict_fail = Command::new(hibana_bin())
        .args(["verify", no_verify_dir.to_str().unwrap(), "--strict"])
        .output()
        .unwrap();
    assert!(
        !strict_fail.status.success(),
        "--strict must exit non-zero when 0 verify blocks exist"
    );

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&no_verify_dir);
}

#[test]
fn nonlinear_mccormick_fee_split_and_spurious_counterexample_guard() {
    // 1. Bounded nonlinear fee split (`price * fee_bps / 10000`) proves automatically via McCormick envelope
    let ok_src = r#"
use std -> { assert }

pub struct Wallet {
    buyer: int,
    seller: int,
    platform: int,
}

pub fn settle(w: Wallet, price: int, fee_bps: int) -> Wallet with {} {
    if price <= 0 || w.buyer < price {
        w
    } else {
        let fee = price * fee_bps / 10000
        let payout = price - fee
        Wallet {
            buyer: w.buyer - price,
            seller: w.seller + payout,
            platform: w.platform + fee,
        }
    }
}

verify 'nonlinear bps fee split conserves yen and stays non-negative' (
    wallet: Wallet,
    price: int,
    fee_bps: int[b -> 0 <= b && b <= 1000]
) {
    assume(wallet.buyer >= 0 && wallet.seller >= 0 && wallet.platform >= 0)
    let after = settle(wallet, price, fee_bps)
    assert(after.buyer >= 0 && after.seller >= 0 && after.platform >= 0)
    assert(after.buyer + after.seller + after.platform ==
        wallet.buyer + wallet.seller + wallet.platform)
}

fn main() {}
"#;
    hibana::check_source_with_dir(ok_src, None).expect("prove nonlinear bps fee split");

    // 2. False nonlinear claim (`x * y >= 0` for arbitrary ints) finds a genuine concrete counterexample
    let bad_mul = r#"
use std -> { assert }

verify 'false product sign' (x: int, y: int) {
    assert(x * y >= 0)
}
"#;
    let err_bad = hibana::check_source_with_dir(bad_mul, None)
        .unwrap_err()
        .to_string();
    assert!(
        err_bad.contains("証明失敗") && err_bad.contains("反例"),
        "expected confirmed counterexample, got: {err_bad}"
    );

    // 3. True cubic theorem exceeding linear McCormick bounds reports `証明不能` without printing a fake `反例`
    let unprovable_cubic = r#"
use std -> { assert }

verify 'fermat cubic' (
    x: int[a -> a >= 1],
    y: int[b -> b >= 1],
    z: int[c -> c >= 1]
) {
    assert(x * x * x + y * y * y != z * z * z)
}
"#;
    let err_cubic = hibana::check_source_with_dir(unprovable_cubic, None)
        .unwrap_err()
        .to_string();
    assert!(
        err_cubic.contains("証明不能") && !err_cubic.contains("反例"),
        "must not emit spurious counterexample on unprovable cubic theorem, got: {err_cubic}"
    );
}
