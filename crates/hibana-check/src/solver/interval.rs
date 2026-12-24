//! 単一パス不動点区間伝播 (`Interval`)。
//!
//! - 線形正規化（`(x - lo) + (hi - x)` -> `hi - lo`）により相殺する変数の偽の区間膨張（dependency problem）を防ぐ。
//! - 非線形乗算 `a * b`（有限 4 端点および片側無限区間 `[1, +∞) * [1, +∞) = [1, +∞)`）を厳密に評価する。
//! - 複数変数を含む線形制約 `c + ∑ a_i x_i <= 0` から各変数の上下界を数回の反復で引き締める。

use super::term::{SymTerm, is_bool_term, is_real_term};
use hibana_core::CmpOp;
use std::collections::HashMap;

/// 無限精度整数上の開・閉区間 `[lo, hi]`（`None` は `-∞` / `+∞`、`lo > hi` は空集合＝矛盾）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub lo: Option<i128>,
    pub hi: Option<i128>,
}

impl Interval {
    pub const TOP: Self = Self { lo: None, hi: None };

    pub const EMPTY: Self = Self {
        lo: Some(1),
        hi: Some(0),
    };

    pub fn point(v: i128) -> Self {
        Self {
            lo: Some(v),
            hi: Some(v),
        }
    }

    pub fn at_least(v: i128) -> Self {
        Self {
            lo: Some(v),
            hi: None,
        }
    }

    pub fn at_most(v: i128) -> Self {
        Self {
            lo: None,
            hi: Some(v),
        }
    }

    pub fn is_empty(self) -> bool {
        matches!((self.lo, self.hi), (Some(l), Some(h)) if l > h)
    }

    pub fn intersect(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::EMPTY;
        }
        let lo = match (self.lo, other.lo) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        let hi = match (self.hi, other.hi) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        Self { lo, hi }
    }

    pub fn hull(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let lo = match (self.lo, other.lo) {
            (Some(a), Some(b)) => Some(a.min(b)),
            _ => None,
        };
        let hi = match (self.hi, other.hi) {
            (Some(a), Some(b)) => Some(a.max(b)),
            _ => None,
        };
        Self { lo, hi }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn neg(self) -> Self {
        if self.is_empty() {
            return Self::EMPTY;
        }
        Self {
            lo: self.hi.and_then(i128::checked_neg),
            hi: self.lo.and_then(i128::checked_neg),
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn add(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::EMPTY;
        }
        let lo = match (self.lo, other.lo) {
            (Some(a), Some(b)) => a.checked_add(b),
            _ => None,
        };
        let hi = match (self.hi, other.hi) {
            (Some(a), Some(b)) => a.checked_add(b),
            _ => None,
        };
        Self { lo, hi }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn sub(self, other: Self) -> Self {
        self.add(other.neg())
    }

    pub fn scale(self, k: i128) -> Self {
        if self.is_empty() {
            return Self::EMPTY;
        }
        if k == 0 {
            return Self::point(0);
        }
        if k > 0 {
            Self {
                lo: self.lo.and_then(|v| v.checked_mul(k)),
                hi: self.hi.and_then(|v| v.checked_mul(k)),
            }
        } else {
            Self {
                lo: self.hi.and_then(|v| v.checked_mul(k)),
                hi: self.lo.and_then(|v| v.checked_mul(k)),
            }
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn mul(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::EMPTY;
        }
        if self == Self::point(0) || other == Self::point(0) {
            return Self::point(0);
        }
        if let (Some(a), Some(b), Some(c), Some(d)) = (self.lo, self.hi, other.lo, other.hi) {
            let (Some(p1), Some(p2), Some(p3), Some(p4)) = (
                a.checked_mul(c),
                a.checked_mul(d),
                b.checked_mul(c),
                b.checked_mul(d),
            ) else {
                return Self::TOP;
            };
            let lo = p1.min(p2).min(p3).min(p4);
            let hi = p1.max(p2).max(p3).max(p4);
            return Self {
                lo: Some(lo),
                hi: Some(hi),
            };
        }
        // 片側無限区間（例: `Pos * Pos` = `[1, +∞) * [1, +∞) -> [1, +∞)`）
        match (self.lo, self.hi, other.lo, other.hi) {
            (Some(a), _, Some(c), _) if a >= 0 && c >= 0 => Self {
                lo: a.checked_mul(c),
                hi: None,
            },
            (_, Some(b), _, Some(d)) if b <= 0 && d <= 0 => Self {
                lo: b.checked_mul(d),
                hi: None,
            },
            (Some(a), _, _, Some(d)) if a >= 0 && d <= 0 => Self {
                lo: None,
                hi: a.checked_mul(d),
            },
            (_, Some(b), Some(c), _) if b <= 0 && c >= 0 => Self {
                lo: None,
                hi: b.checked_mul(c),
            },
            _ => Self::TOP,
        }
    }
}

/// 線形結合 `const_term + ∑ coeff_i * atom_i`。
#[derive(Debug, Clone)]
struct LinForm {
    const_term: i128,
    terms: Vec<(usize, i128)>,
}

struct IntervalEnv {
    atom_ids: HashMap<SymTerm, usize>,
    atoms: Vec<SymTerm>,
    bounds: Vec<Interval>,
    /// `const_term + ∑ a_i x_i <= 0`
    rows: Vec<LinForm>,
}

impl IntervalEnv {
    fn new() -> Self {
        Self {
            atom_ids: HashMap::new(),
            atoms: Vec::new(),
            bounds: Vec::new(),
            rows: Vec::new(),
        }
    }

    fn intern(&mut self, atom: &SymTerm) -> usize {
        if let Some(&id) = self.atom_ids.get(atom) {
            return id;
        }
        let id = self.atoms.len();
        let init = match atom {
            SymTerm::Len(_) => Interval::at_least(0),
            _ => Interval::TOP,
        };
        self.atoms.push(atom.clone());
        self.atom_ids.insert(atom.clone(), id);
        self.bounds.push(init);
        id
    }

    fn linearize(&mut self, term: &SymTerm) -> Option<LinForm> {
        match term {
            SymTerm::Int(c) => Some(LinForm {
                const_term: *c,
                terms: Vec::new(),
            }),
            SymTerm::Neg(x) => {
                let mut inner = self.linearize(x)?;
                inner.const_term = inner.const_term.checked_neg()?;
                for (_, c) in &mut inner.terms {
                    *c = c.checked_neg()?;
                }
                Some(inner)
            }
            SymTerm::Add(a, b) => {
                let la = self.linearize(a)?;
                let lb = self.linearize(b)?;
                combine_lin(la, lb, 1)
            }
            SymTerm::Sub(a, b) => {
                let la = self.linearize(a)?;
                let lb = self.linearize(b)?;
                combine_lin(la, lb, -1)
            }
            SymTerm::Mul(a, b) => {
                if let SymTerm::Int(k) = **a {
                    return scale_lin(self.linearize(b)?, k);
                }
                if let SymTerm::Int(k) = **b {
                    return scale_lin(self.linearize(a)?, k);
                }
                let id = self.intern(term);
                Some(LinForm {
                    const_term: 0,
                    terms: vec![(id, 1)],
                })
            }
            other => {
                let id = self.intern(other);
                Some(LinForm {
                    const_term: 0,
                    terms: vec![(id, 1)],
                })
            }
        }
    }

    fn add_fact(&mut self, fact: &SymTerm) {
        match fact {
            SymTerm::Bool(false) => {
                let id = self.intern(&SymTerm::Opaque(u32::MAX));
                self.bounds[id] = Interval::EMPTY;
            }
            SymTerm::And(a, b) => {
                self.add_fact(a);
                self.add_fact(b);
            }
            SymTerm::Not(inner) => {
                let pushed = SymTerm::not((**inner).clone());
                if !matches!(pushed, SymTerm::Not(_)) {
                    self.add_fact(&pushed);
                }
            }
            SymTerm::Cmp(op, a, b) => {
                if is_real_term(a) || is_real_term(b) || is_bool_term(a) || is_bool_term(b) {
                    return;
                }
                match op {
                    CmpOp::Le | CmpOp::Lt | CmpOp::Ge | CmpOp::Gt | CmpOp::Eq => {
                        let Some(la) = self.linearize(a) else { return };
                        let Some(lb) = self.linearize(b) else { return };
                        match op {
                            CmpOp::Le => self.push_le(la, lb, 0),
                            CmpOp::Lt => self.push_le(la, lb, 1),
                            CmpOp::Ge => self.push_le(lb, la, 0),
                            CmpOp::Gt => self.push_le(lb, la, 1),
                            CmpOp::Eq => {
                                self.push_le(la.clone(), lb.clone(), 0);
                                self.push_le(lb, la, 0);
                            }
                            CmpOp::Ne => {}
                        }
                    }
                    CmpOp::Ne => {}
                }
            }
            _ => {}
        }
    }

    /// `la + delta <= lb` <=> `(la - lb + delta) <= 0`
    fn push_le(&mut self, la: LinForm, lb: LinForm, delta: i128) {
        let Some(mut diff) = combine_lin(la, lb, -1) else {
            return;
        };
        let Some(c) = diff.const_term.checked_add(delta) else {
            return;
        };
        diff.const_term = c;
        if diff.terms.is_empty() {
            if diff.const_term > 0 {
                let id = self.intern(&SymTerm::Opaque(u32::MAX));
                self.bounds[id] = Interval::EMPTY;
            }
            return;
        }
        if diff.terms.len() == 1 {
            let (id, coeff) = diff.terms[0];
            self.tighten_single(id, coeff, diff.const_term);
        } else {
            self.rows.push(diff);
        }
    }

    /// `const_term + coeff * x <= 0`
    fn tighten_single(&mut self, id: usize, coeff: i128, const_term: i128) -> bool {
        let Some(neg_c) = const_term.checked_neg() else {
            return false;
        };
        let constraint = if coeff > 0 {
            Interval::at_most(neg_c.div_euclid(coeff))
        } else if coeff < 0 {
            let pos = coeff.checked_neg().unwrap_or(1);
            // `-pos * x <= -const_term` <=> `pos * x >= const_term` <=> `x >= ceil(const_term / pos)`
            let lo = -neg_c.div_euclid(pos);
            Interval::at_least(lo)
        } else {
            return false;
        };
        let next = self.bounds[id].intersect(constraint);
        if next != self.bounds[id] {
            self.bounds[id] = next;
            true
        } else {
            false
        }
    }

    fn propagate(&mut self) {
        if self.bounds.iter().any(|b| b.is_empty()) {
            return;
        }
        for _round in 0..6 {
            let mut changed = false;
            // 非線形 `Mul` アトムの区間更新
            for id in 0..self.atoms.len() {
                if let SymTerm::Mul(a, b) = self.atoms[id].clone() {
                    let ia = self.eval_term(&a);
                    let ib = self.eval_term(&b);
                    let next = self.bounds[id].intersect(ia.mul(ib));
                    if next != self.bounds[id] {
                        self.bounds[id] = next;
                        changed = true;
                        if next.is_empty() {
                            return;
                        }
                    }
                }
            }
            // 多変数線形行 `c + ∑ a_j x_j <= 0` から各 `x_i` の上下界を引き締める
            let row_count = self.rows.len();
            for r in 0..row_count {
                let terms_len = self.rows[r].terms.len();
                let c0 = self.rows[r].const_term;
                for focus in 0..terms_len {
                    let (target_id, target_coeff) = self.rows[r].terms[focus];
                    // `target_coeff * x_target <= -(c0 + ∑_{j != focus} a_j x_j)`
                    // 右辺の最大値を求めるため、他項 `a_j x_j` の最小値 `rest_min` を足す
                    let mut rest_min: Option<i128> = Some(c0);
                    for j in 0..terms_len {
                        if j == focus {
                            continue;
                        }
                        let (jid, jc) = self.rows[r].terms[j];
                        let term_iv = self.bounds[jid].scale(jc);
                        rest_min = match (rest_min, term_iv.lo) {
                            (Some(acc), Some(lo)) => acc.checked_add(lo),
                            _ => None,
                        };
                        if rest_min.is_none() {
                            break;
                        }
                    }
                    if let Some(effective_const) = rest_min
                        && self.tighten_single(target_id, target_coeff, effective_const)
                    {
                        changed = true;
                        if self.bounds[target_id].is_empty() {
                            return;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn eval_term(&mut self, term: &SymTerm) -> Interval {
        if self.bounds.iter().any(|b| b.is_empty()) {
            return Interval::EMPTY;
        }
        if let Some(lin) = self.linearize(term) {
            let mut acc = Interval::point(lin.const_term);
            for (id, coeff) in lin.terms {
                let atom_iv = match &self.atoms[id].clone() {
                    SymTerm::Mul(a, b) => {
                        let prod = self.eval_term(a).mul(self.eval_term(b));
                        self.bounds[id].intersect(prod)
                    }
                    _ => self.bounds[id],
                };
                acc = acc.add(atom_iv.scale(coeff));
                if acc.is_empty() {
                    return Interval::EMPTY;
                }
            }
            return acc;
        }
        match term {
            SymTerm::Int(c) => Interval::point(*c),
            SymTerm::Len(_) => Interval::at_least(0),
            SymTerm::Neg(x) => self.eval_term(x).neg(),
            SymTerm::Add(a, b) => self.eval_term(a).add(self.eval_term(b)),
            SymTerm::Sub(a, b) => self.eval_term(a).sub(self.eval_term(b)),
            SymTerm::Mul(a, b) => self.eval_term(a).mul(self.eval_term(b)),
            _ => Interval::TOP,
        }
    }
}

fn combine_lin(a: LinForm, b: LinForm, b_sign: i128) -> Option<LinForm> {
    let const_term = if b_sign == 1 {
        a.const_term.checked_add(b.const_term)?
    } else {
        a.const_term.checked_sub(b.const_term)?
    };
    let mut map: Vec<(usize, i128)> = a.terms;
    for (id, coeff) in b.terms {
        let signed = coeff.checked_mul(b_sign)?;
        if let Some(slot) = map.iter_mut().find(|(k, _)| *k == id) {
            slot.1 = slot.1.checked_add(signed)?;
        } else {
            map.push((id, signed));
        }
    }
    map.retain(|(_, c)| *c != 0);
    map.sort_unstable_by_key(|(id, _)| *id);
    Some(LinForm {
        const_term,
        terms: map,
    })
}

fn scale_lin(mut f: LinForm, k: i128) -> Option<LinForm> {
    if k == 0 {
        return Some(LinForm {
            const_term: 0,
            terms: Vec::new(),
        });
    }
    f.const_term = f.const_term.checked_mul(k)?;
    for (_, c) in &mut f.terms {
        *c = c.checked_mul(k)?;
    }
    Some(f)
}

/// 単一パス不動点区間伝播で `term` の区間 `[lo, hi]` を推論する。
pub fn infer_interval(facts: &[SymTerm], term: &SymTerm) -> Interval {
    if let SymTerm::Int(c) = term {
        return Interval::point(*c);
    }
    let mut env = IntervalEnv::new();
    let mut lens = Vec::new();
    for f in facts {
        f.collect_lens(&mut lens);
        env.add_fact(f);
    }
    term.collect_lens(&mut lens);
    for l in &lens {
        env.intern(l);
    }
    // `term` 内の非線形 `Mul` アトムも事前に登録して伝播対象に含める
    let _ = env.linearize(term);
    env.propagate();
    env.eval_term(term)
}

/// 両端が有限な閉区間 `[lo, hi]` に確定した場合のみ `Some((lo, hi))` を返す。
pub fn fast_interval(facts: &[SymTerm], term: &SymTerm) -> Option<(i128, i128)> {
    let iv = infer_interval(facts, term);
    match (iv.lo, iv.hi) {
        (Some(l), Some(h)) if l <= h => Some((l, h)),
        _ => None,
    }
}

/// 区間伝播と線形相殺のみで `goal` が即座に恒真と判定できるか検査する。
pub(crate) fn prove_by_interval(facts: &[SymTerm], goal: &SymTerm) -> bool {
    let SymTerm::Cmp(op, a, b) = goal else {
        return false;
    };
    if is_real_term(a) || is_real_term(b) || is_bool_term(a) || is_bool_term(b) {
        return false;
    }
    // `a - b` を 1 つの項として評価することで `(x - lo) + (hi - x) >= 0` のような相殺を 1 パスで捉える
    let diff = SymTerm::sub((**a).clone(), (**b).clone());
    let iv = infer_interval(facts, &diff);
    if iv.is_empty() {
        return true;
    }
    match op {
        CmpOp::Le => iv.hi.is_some_and(|h| h <= 0),
        CmpOp::Lt => iv.hi.is_some_and(|h| h < 0),
        CmpOp::Ge => iv.lo.is_some_and(|l| l >= 0),
        CmpOp::Gt => iv.lo.is_some_and(|l| l > 0),
        CmpOp::Eq => iv.lo == Some(0) && iv.hi == Some(0),
        CmpOp::Ne => iv.hi.is_some_and(|h| h < 0) || iv.lo.is_some_and(|l| l > 0),
    }
}
