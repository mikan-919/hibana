//! 純 Rust・外部 C/C++ 依存ゼロの無限精度整数・線形制約ソルバ。
//!
//! 3 段構成で細分化型の検証と物理表現アンボクシング（`IntRep` / `OverflowMode`）を高速に決定する:
//! 1. 単一パス不動点区間伝播（`interval.rs`）：非線形積の端点評価・正規化線形相殺を含め 1 パスで `[lo, hi]` と最小 `IntRep` を確定する。
//! 2. 差分制約グラフ + 厳密整数線形算術（`lia.rs`）：GCD 切り詰め付き Fourier-Motzkin 消去・単位係数置換・`!=` 分割・小区間整数探索・`len`/`field` 合同閉包。
//! 3. 厳密有理数ソルバ（`real.rs`）：`float` 細分化述語の `i128` 分数 Fourier-Motzkin 消去。

mod fm;
mod interval;
mod lia;
mod model;
mod real;
mod term;

pub use interval::{Interval, fast_interval, infer_interval};
pub use term::{SymTerm, SymVar};

use hibana_core::{CmpOp, IntRep, OverflowMode};
use std::collections::HashMap;

const MAX_SAFE_I128: i128 = 9_007_199_254_740_991;
const MIN_SAFE_I128: i128 = -9_007_199_254_740_991;

/// 純 Rust 無限精度制約証明器（外部 FFI・ヒープ状態ゼロ）。
#[derive(Debug, Default, Clone, Copy)]
pub struct Prover;

impl Prover {
    pub fn new() -> Self {
        Self
    }

    /// `facts` の下で論理式 `goal` が恒真（`facts ∧ ¬goal` が充足不能）か判定する。
    pub fn prove(&mut self, facts: &[SymTerm], goal: &SymTerm) -> bool {
        match goal {
            SymTerm::Bool(true) => return true,
            SymTerm::Bool(false) if facts.is_empty() => return false,
            SymTerm::And(a, b) => return self.prove(facts, a) && self.prove(facts, b),
            _ => {}
        }
        if facts.contains(goal) {
            return true;
        }

        // 1. 単一パス区間伝播で即座に決着する比較式を O(N) で高速判定
        if interval::prove_by_interval(facts, goal) {
            return true;
        }

        // 2. α 正規化 + 関連仮定閉包（Early Cutoff）による 128bit 証明結果キャッシュ照会
        let cache_key = crate::cache::canonical_obligation_key(facts, goal);
        if let Some(cached) = crate::cache::lookup_obligation(cache_key) {
            return cached;
        }

        // 3. 完全な DNF 分岐 + 差分制約 + 厳密整数/有理数線形ソルバ
        let mut all_facts = Vec::with_capacity(facts.len() + 8);
        all_facts.extend_from_slice(facts);
        let mut lens = Vec::new();
        for f in facts {
            f.collect_lens(&mut lens);
        }
        goal.collect_lens(&mut lens);
        for l in lens {
            all_facts.push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), l));
        }

        let proved = lia::prove_unsat_negated(&all_facts, goal);
        crate::cache::store_obligation(cache_key, proved);
        proved
    }

    /// `facts` 自体が充足不能（矛盾）かどうかを判定する（空虚な証明の検出・到達不能分岐の枝刈り用）。
    pub fn is_unsat(&mut self, facts: &[SymTerm]) -> bool {
        self.prove(facts, &SymTerm::Bool(false))
    }

    /// `facts ∧ ¬goal` を満たす整数・真偽値・有理数の反例割り当て（`SymVar -> SymTerm`）を探索する。
    pub fn find_counterexample_model(
        &mut self,
        facts: &[SymTerm],
        goal: &SymTerm,
        target_vars: &[SymVar],
    ) -> HashMap<SymVar, SymTerm> {
        let mut all_facts = Vec::with_capacity(facts.len() + 8);
        all_facts.extend_from_slice(facts);
        let mut lens = Vec::new();
        for f in facts {
            f.collect_lens(&mut lens);
        }
        goal.collect_lens(&mut lens);
        for l in lens {
            all_facts.push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), l));
        }
        lia::find_sat_assignment_for_negated(&all_facts, goal, target_vars)
    }

    /// 整数項 `term` が `facts` の下で閉区間 `[lo, hi]` に収まるか証明する。
    pub fn prove_in_bounds(
        &mut self,
        facts: &[SymTerm],
        term: &SymTerm,
        lo: i128,
        hi: i128,
    ) -> bool {
        if let SymTerm::Int(c) = term {
            return lo <= *c && *c <= hi;
        }
        let iv = infer_interval(facts, term);
        if iv.is_empty() {
            return true;
        }
        if let (Some(ilo), Some(ihi)) = (iv.lo, iv.hi)
            && lo <= ilo
            && ihi <= hi
        {
            return true;
        }
        if !lia::term_mentions_fact_atoms(facts, term) {
            let lo_ok = iv.lo.is_some_and(|ilo| lo <= ilo);
            let hi_ok = iv.hi.is_some_and(|ihi| ihi <= hi);
            return lo_ok && hi_ok;
        }
        let lo_ok = iv.lo.is_some_and(|ilo| lo <= ilo)
            || self.prove(
                facts,
                &SymTerm::cmp(CmpOp::Le, SymTerm::Int(lo), term.clone()),
            );
        if !lo_ok {
            return false;
        }
        iv.hi.is_some_and(|ihi| ihi <= hi)
            || self.prove(
                facts,
                &SymTerm::cmp(CmpOp::Le, term.clone(), SymTerm::Int(hi)),
            )
    }

    /// 1 パスの区間推論を優先して `(IntRep, OverflowMode)` を一括決定する（4 回連続ソルバ呼び出しを排除）。
    pub fn select_int_rep_and_mode(
        &mut self,
        facts: &[SymTerm],
        term: &SymTerm,
    ) -> (IntRep, OverflowMode) {
        if let SymTerm::Int(c) = term {
            return classify_closed_bounds(*c, *c);
        }
        let iv = infer_interval(facts, term);
        if iv.is_empty() {
            return (IntRep::UInt8, OverflowMode::ProvenInBounds);
        }
        if let (Some(lo), Some(hi)) = (iv.lo, iv.hi) {
            return classify_closed_bounds(lo, hi);
        }
        if !lia::term_mentions_fact_atoms(facts, term) {
            return (IntRep::Int64, OverflowMode::Checked64);
        }
        // 選言や複数式に跨る関係制約がある場合のみ LIA へフォールバック
        if self.prove_in_bounds(facts, term, 0, 255) {
            (IntRep::UInt8, OverflowMode::ProvenInBounds)
        } else if self.prove_in_bounds(facts, term, i128::from(i32::MIN), i128::from(i32::MAX)) {
            (IntRep::Int32, OverflowMode::ProvenInBounds)
        } else if self.prove_in_bounds(facts, term, MIN_SAFE_I128, MAX_SAFE_I128) {
            (IntRep::Int53, OverflowMode::ProvenInBounds)
        } else if self.prove_in_bounds(facts, term, i128::from(i64::MIN), i128::from(i64::MAX)) {
            (IntRep::Int64, OverflowMode::ProvenInBounds)
        } else {
            (IntRep::Int64, OverflowMode::Checked64)
        }
    }

    /// `facts` の下で `term` に割り当て可能な最小の `IntRep` を 1 パス優先で決定する。
    pub fn best_int_rep(&mut self, facts: &[SymTerm], term: &SymTerm) -> IntRep {
        self.select_int_rep_and_mode(facts, term).0
    }

    /// `facts` の下で `term` が `i64::MIN..=i64::MAX` に収まるか証明する。
    pub fn prove_fits_i64(&mut self, facts: &[SymTerm], term: &SymTerm) -> bool {
        self.prove_in_bounds(facts, term, i128::from(i64::MIN), i128::from(i64::MAX))
    }
}

fn classify_closed_bounds(lo: i128, hi: i128) -> (IntRep, OverflowMode) {
    if 0 <= lo && hi <= 255 {
        (IntRep::UInt8, OverflowMode::ProvenInBounds)
    } else if i128::from(i32::MIN) <= lo && hi <= i128::from(i32::MAX) {
        (IntRep::Int32, OverflowMode::ProvenInBounds)
    } else if MIN_SAFE_I128 <= lo && hi <= MAX_SAFE_I128 {
        (IntRep::Int53, OverflowMode::ProvenInBounds)
    } else if i128::from(i64::MIN) <= lo && hi <= i128::from(i64::MAX) {
        (IntRep::Int64, OverflowMode::ProvenInBounds)
    } else {
        (IntRep::Int64, OverflowMode::Checked64)
    }
}
