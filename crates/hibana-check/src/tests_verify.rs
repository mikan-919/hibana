//! `verify` 構文・シンボリック証明・反例生成・空虚な証明拒否・補題/再帰検査・ゼロコスト消去の単体テスト。

use crate::{check_and_lower, verify_hir_program};
use hibana_core::{Program, validate::validate_program};
use hibana_hir::load_and_lower;

fn check_ok(src: &str) -> Program {
    let hir = load_and_lower(src, None).expect("HIR lower failed");
    let prog = check_and_lower(&hir).expect("typecheck & verify failed");
    validate_program(&prog).expect("Core IR validation failed");
    prog
}

fn check_err(src: &str) -> String {
    match load_and_lower(src, None) {
        Ok(hir) => check_and_lower(&hir).unwrap_err().msg.clone(),
        Err(e) => e.msg.clone(),
    }
}

#[test]
fn verify_proves_clamp_and_erases_with_zero_core_ir_impact() {
    let base_src = r#"
pub fn clamp(x: int, lo: int, hi: int) -> int with {} {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

fn main() {
    println(clamp(10, 0, 5).to_string())
}
"#;
    let verified_src = r#"
pub fn clamp(x: int, lo: int, hi: int) -> int with {} {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

verify 'clamp stays within bounds' (x: int, lo: int, hi: int[h -> lo <= h]) {
    let y = clamp(x, lo, hi)
    assert(lo <= y && y <= hi)
}

verify 'clamp is idempotent' (x: int, lo: int, hi: int[h -> lo <= h]) {
    let y = clamp(x, lo, hi)
    assert(clamp(y, lo, hi) == y)
}

fn main() {
    println(clamp(10, 0, 5).to_string())
}
"#;
    let base_prog = check_ok(base_src);
    let hir = load_and_lower(verified_src, None).unwrap();
    let report = verify_hir_program(&hir).unwrap();
    assert_eq!(report.verified_count, 2);
    let verified_prog = check_ok(verified_src);
    assert_eq!(base_prog.structs.len(), verified_prog.structs.len());
    assert_eq!(base_prog.enums.len(), verified_prog.enums.len());
    assert_eq!(base_prog.functions.len(), verified_prog.functions.len());
}

#[test]
fn verify_generates_concrete_japanese_counterexample_on_bug() {
    let buggy = r#"
fn clamp_bug(x: int, lo: int, hi: int) -> int {
    if x < lo {
        lo
    } else if x >= hi {
        hi + 1
    } else {
        x
    }
}

verify 'clamp stays within bounds' (x: int, lo: int, hi: int[h -> lo <= h]) {
    let y = clamp_bug(x, lo, hi)
    assert(lo <= y && y <= hi)
}
"#;
    let err = check_err(buggy);
    assert!(
        err.contains("証明失敗 ['clamp stays within bounds']"),
        "err: {err}"
    );
    assert!(err.contains("反例"), "err: {err}");
    assert!(err.contains("x ="), "err: {err}");
    assert!(err.contains("lo ="), "err: {err}");
    assert!(err.contains("hi ="), "err: {err}");
}

#[test]
fn verify_rejects_vacuous_preconditions() {
    let vacuous_assume = r#"
verify 'contradictory assume' (x: int) {
    assume(x > 10)
    assume(x < 5)
    assert(x == 999)
}
"#;
    let err1 = check_err(vacuous_assume);
    assert!(
        err1.contains("前提条件が矛盾しているため空虚な仕様です"),
        "err1: {err1}"
    );

    let vacuous_refinement = r#"
verify 'contradictory refinement' (lo: int[a -> a > 10], hi: int[h -> h < 5 && lo <= h]) {
    assert(lo == hi)
}
"#;
    let err2 = check_err(vacuous_refinement);
    assert!(
        err2.contains("前提条件が矛盾しているため空虚な仕様です"),
        "err2: {err2}"
    );
}

#[test]
fn verify_proves_adt_option_result_struct_and_vec_read_over_write() {
    let src = r#"
struct Pair {
    left: int,
    right: int,
}

fn swap(p: Pair) -> Pair {
    Pair { left: p.right, right: p.left }
}

fn safe_sub(a: int, b: int) -> Option<int> {
    if a >= b {
        Some(a - b)
    } else {
        None
    }
}

verify 'swap roundtrip and sum conservation' (p: Pair) {
    let q = swap(p)
    assert(q.left + q.right == p.left + p.right)
    assert(swap(q) == p)
}

verify 'safe_sub non-negative when Some' (a: int, b: int) {
    match safe_sub(a, b) {
        Some(d) -> assert(d >= 0 && b + d == a),
        None -> assert(a < b),
    }
}

verify 'vec len push and set_at read over write' (xs: Vec<int>, v: int, w: int, i: int, j: int) {
    assume(0 <= i && i < len(xs))
    assume(0 <= j && j < len(xs) && i != j)
    let empty: Vec<int> = []
    assert(len(empty) == 0)
    assert(len([10, 20, 30]) == 3)
    let pushed = push(xs, v)
    assert(len(pushed) == len(xs) + 1)
    assert(pushed[len(xs)] == v)
    let updated = set_at(xs, i, w)
    assert(len(updated) == len(xs))
    assert(updated[i] == w)
    assert(updated[j] == xs[j])
}

verify 'u8_mask bounds and congruence' (a: int, b: int) {
    let m = a.u8_mask()
    assert(0 <= m && m <= 255)
    assume(a == b)
    assert(a.u8_mask() == b.u8_mask())
}
"#;
    let _ = check_ok(src);
}

#[test]
fn verify_supports_inductive_lemma_and_rejects_cyclic_or_nonterminating_lemmas() {
    let good = r#"
use std -> { assert }

fn sum_to(n: int) -> int {
    if n <= 0 {
        0
    } else {
        n + sum_to(n - 1)
    }
}

fn lemma_sum_nonneg(n: int[k -> k >= 0]) {
    if n == 0 {
        assert(sum_to(0) == 0)
    } else {
        lemma_sum_nonneg(n - 1)
        assert(sum_to(n) == n + sum_to(n - 1))
    }
    assert(sum_to(n) >= 0)
}

verify 'sum_to is non-negative for all n >= 0' (n: int[k -> k >= 0]) {
    lemma_sum_nonneg(n)
    assert(sum_to(n) >= 0)
}
"#;
    let _ = check_ok(good);

    let cyclic = r#"
use std -> { assert }

fn lemma_a(x: int) {
    lemma_b(x)
    assert(x == x)
}

fn lemma_b(x: int) {
    lemma_a(x)
    assert(x == x)
}

verify 'uses cyclic lemma' (x: int) {
    lemma_a(x)
    assert(x == x)
}
"#;
    let err_cyc = check_err(cyclic);
    assert!(err_cyc.contains("循環"), "err_cyc: {err_cyc}");

    let non_term = r#"
fn bad_rec(n: int) -> int {
    if n <= 0 {
        0
    } else {
        bad_rec(n + 1)
    }
}

verify 'calls non-terminating fn' (n: int) {
    assert(bad_rec(n) >= 0)
}
"#;
    let err_nt = check_err(non_term);
    assert!(err_nt.contains("停止"), "err_nt: {err_nt}");
}
