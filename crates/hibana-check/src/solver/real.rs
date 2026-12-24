//! `float` 細分化型のための厳密有理数（`i128` 既約分数）Fourier-Motzkin 線形ソルバ。

use super::term::SymTerm;
use hibana_core::CmpOp;
use std::collections::HashMap;
use std::str::FromStr;

const MAX_REAL_INEQS: usize = 256;
const MAX_REAL_DISEQS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rat {
    num: i128,
    den: i128,
}

impl Rat {
    const ZERO: Self = Self { num: 0, den: 1 };
    const ONE: Self = Self { num: 1, den: 1 };

    fn new(mut num: i128, mut den: i128) -> Option<Self> {
        if den == 0 {
            return None;
        }
        if num == 0 {
            return Some(Self::ZERO);
        }
        if den < 0 {
            num = num.checked_neg()?;
            den = den.checked_neg()?;
        }
        let g = gcd_u128(num.unsigned_abs(), den.unsigned_abs());
        let gi = i128::try_from(g).ok()?;
        Some(Self {
            num: num / gi,
            den: den / gi,
        })
    }

    fn from_f64(x: f64) -> Option<Self> {
        if !x.is_finite() {
            return None;
        }
        if x == 0.0 {
            return Some(Self::ZERO);
        }
        let s = format!("{x}");
        if let Some((ip, fp)) = s.split_once('.') {
            if fp.len() <= 28 {
                let neg = ip.starts_with('-');
                let digits = format!("{}{}", ip.trim_start_matches('-'), fp);
                let trimmed = digits.trim_start_matches('0');
                if trimmed.is_empty() {
                    return Some(Self::ZERO);
                }
                let abs_n = i128::from_str(trimmed).ok()?;
                let n = if neg { abs_n.checked_neg()? } else { abs_n };
                let d = 10i128.checked_pow(fp.len() as u32)?;
                return Self::new(n, d);
            }
        } else if let Ok(n) = i128::from_str(&s) {
            return Self::new(n, 1);
        }
        None
    }

    fn neg(self) -> Option<Self> {
        Some(Self {
            num: self.num.checked_neg()?,
            den: self.den,
        })
    }

    fn add(self, other: Self) -> Option<Self> {
        let g = i128::try_from(gcd_u128(self.den.unsigned_abs(), other.den.unsigned_abs())).ok()?;
        let da = self.den / g;
        let db = other.den / g;
        let num = self
            .num
            .checked_mul(db)?
            .checked_add(other.num.checked_mul(da)?)?;
        let den = da.checked_mul(other.den)?;
        Self::new(num, den)
    }

    fn sub(self, other: Self) -> Option<Self> {
        self.add(other.neg()?)
    }

    fn mul(self, other: Self) -> Option<Self> {
        if self.num == 0 || other.num == 0 {
            return Some(Self::ZERO);
        }
        let g1 =
            i128::try_from(gcd_u128(self.num.unsigned_abs(), other.den.unsigned_abs())).ok()?;
        let g2 =
            i128::try_from(gcd_u128(other.num.unsigned_abs(), self.den.unsigned_abs())).ok()?;
        let num = (self.num / g1).checked_mul(other.num / g2)?;
        let den = (self.den / g2).checked_mul(other.den / g1)?;
        Self::new(num, den)
    }

    fn div(self, other: Self) -> Option<Self> {
        if other.num == 0 {
            return None;
        }
        self.mul(Self::new(other.den, other.num)?)
    }

    fn is_pos(self) -> bool {
        self.num > 0
    }

    fn is_zero(self) -> bool {
        self.num == 0
    }
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

type RealLin = (Rat, Vec<(usize, Rat)>);

/// `const_term + ∑ coeff_i * var_i (< or <=) 0`
#[derive(Debug, Clone)]
struct RealIneq {
    const_term: Rat,
    terms: Vec<(usize, Rat)>,
    strict: bool,
}

struct RealArena {
    atoms: HashMap<SymTerm, usize>,
}

impl RealArena {
    fn intern(&mut self, t: &SymTerm) -> usize {
        let next = self.atoms.len();
        *self.atoms.entry(t.clone()).or_insert(next)
    }

    fn linearize(&mut self, t: &SymTerm) -> Option<(Rat, Vec<(usize, Rat)>)> {
        match t {
            SymTerm::FloatBits(bits) => Some((Rat::from_f64(f64::from_bits(*bits))?, Vec::new())),
            SymTerm::Int(n) => Some((Rat::new(*n, 1)?, Vec::new())),
            SymTerm::Neg(x) => {
                let (c, mut ts) = self.linearize(x)?;
                for (_, r) in &mut ts {
                    *r = r.neg()?;
                }
                Some((c.neg()?, ts))
            }
            SymTerm::Add(a, b) => combine_real(self.linearize(a)?, self.linearize(b)?, false),
            SymTerm::Sub(a, b) => combine_real(self.linearize(a)?, self.linearize(b)?, true),
            SymTerm::Mul(a, b) => {
                let la = self.linearize(a)?;
                let lb = self.linearize(b)?;
                if la.1.is_empty() {
                    return scale_real(lb, la.0);
                }
                if lb.1.is_empty() {
                    return scale_real(la, lb.0);
                }
                let id = self.intern(t);
                Some((Rat::ZERO, vec![(id, Rat::ONE)]))
            }
            other => {
                let id = self.intern(other);
                Some((Rat::ZERO, vec![(id, Rat::ONE)]))
            }
        }
    }
}

fn combine_real(
    a: (Rat, Vec<(usize, Rat)>),
    b: (Rat, Vec<(usize, Rat)>),
    sub: bool,
) -> Option<(Rat, Vec<(usize, Rat)>)> {
    let c = if sub { a.0.sub(b.0)? } else { a.0.add(b.0)? };
    let mut terms = a.1;
    for (v, r) in b.1 {
        let sr = if sub { r.neg()? } else { r };
        if let Some(slot) = terms.iter_mut().find(|(k, _)| *k == v) {
            slot.1 = slot.1.add(sr)?;
        } else {
            terms.push((v, sr));
        }
    }
    terms.retain(|(_, r)| !r.is_zero());
    terms.sort_unstable_by_key(|(k, _)| *k);
    Some((c, terms))
}

fn scale_real(mut a: (Rat, Vec<(usize, Rat)>), k: Rat) -> Option<(Rat, Vec<(usize, Rat)>)> {
    if k.is_zero() {
        return Some((Rat::ZERO, Vec::new()));
    }
    a.0 = a.0.mul(k)?;
    for (_, r) in &mut a.1 {
        *r = r.mul(k)?;
    }
    Some(a)
}

pub(crate) fn is_real_branch_unsat(cmps: &[(CmpOp, &SymTerm, &SymTerm)]) -> bool {
    let mut arena = RealArena {
        atoms: HashMap::new(),
    };
    let mut ineqs: Vec<RealIneq> = Vec::with_capacity(cmps.len() * 2);
    let mut diseqs: Vec<(Rat, Vec<(usize, Rat)>)> = Vec::new();

    for &(op, a, b) in cmps {
        let (Some(la), Some(lb)) = (arena.linearize(a), arena.linearize(b)) else {
            continue;
        };
        let Some(diff) = combine_real(la, lb, true) else {
            continue;
        };
        match op {
            CmpOp::Le => ineqs.push(RealIneq {
                const_term: diff.0,
                terms: diff.1,
                strict: false,
            }),
            CmpOp::Lt => ineqs.push(RealIneq {
                const_term: diff.0,
                terms: diff.1,
                strict: true,
            }),
            CmpOp::Ge => {
                if let Some(neg) = scale_real(diff, Rat { num: -1, den: 1 }) {
                    ineqs.push(RealIneq {
                        const_term: neg.0,
                        terms: neg.1,
                        strict: false,
                    });
                }
            }
            CmpOp::Gt => {
                if let Some(neg) = scale_real(diff, Rat { num: -1, den: 1 }) {
                    ineqs.push(RealIneq {
                        const_term: neg.0,
                        terms: neg.1,
                        strict: true,
                    });
                }
            }
            CmpOp::Eq => {
                if let Some(neg) = scale_real(diff.clone(), Rat { num: -1, den: 1 }) {
                    ineqs.push(RealIneq {
                        const_term: neg.0,
                        terms: neg.1,
                        strict: false,
                    });
                }
                ineqs.push(RealIneq {
                    const_term: diff.0,
                    terms: diff.1,
                    strict: false,
                });
            }
            CmpOp::Ne => diseqs.push(diff),
        }
    }

    solve_real(ineqs, &diseqs, 0)
}

fn solve_real(ineqs: Vec<RealIneq>, diseqs: &[(Rat, Vec<(usize, Rat)>)], depth: usize) -> bool {
    for d in diseqs {
        if d.1.is_empty() && d.0.is_zero() {
            return true;
        }
    }
    if is_real_fm_unsat(ineqs.clone()) {
        return true;
    }
    if depth >= MAX_REAL_DISEQS {
        return false;
    }
    for (idx, d) in diseqs.iter().enumerate() {
        if d.1.is_empty() {
            continue;
        }
        let Some(neg) = scale_real(d.clone(), Rat { num: -1, den: 1 }) else {
            continue;
        };
        let rest = &diseqs[idx + 1..];
        let mut left = ineqs.clone();
        left.push(RealIneq {
            const_term: d.0,
            terms: d.1.clone(),
            strict: true,
        });
        if !solve_real(left, rest, depth + 1) {
            continue;
        }
        let mut right = ineqs.clone();
        right.push(RealIneq {
            const_term: neg.0,
            terms: neg.1,
            strict: true,
        });
        if solve_real(right, rest, depth + 1) {
            return true;
        }
    }
    false
}

fn is_real_fm_unsat(mut ineqs: Vec<RealIneq>) -> bool {
    loop {
        if ineqs.len() > MAX_REAL_INEQS {
            return false;
        }
        let mut active_var: Option<usize> = None;
        for ineq in &ineqs {
            if ineq.terms.is_empty() {
                if ineq.const_term.is_pos() || (ineq.const_term.is_zero() && ineq.strict) {
                    return true;
                }
            } else if active_var.is_none() {
                active_var = Some(ineq.terms[0].0);
            }
        }
        let Some(var) = active_var else {
            return false;
        };

        let mut uppers: Vec<(RealLin, bool)> = Vec::new();
        let mut lowers: Vec<(RealLin, bool)> = Vec::new();
        let mut next: Vec<RealIneq> = Vec::new();

        for ineq in ineqs {
            if let Some(pos) = ineq.terms.iter().position(|(k, _)| *k == var) {
                let coeff = ineq.terms[pos].1;
                let mut rest_terms = ineq.terms;
                rest_terms.remove(pos);
                let abs_c = if coeff.is_pos() {
                    coeff
                } else {
                    match coeff.neg() {
                        Some(v) => v,
                        None => continue,
                    }
                };
                let inv = match Rat::ONE.div(abs_c) {
                    Some(v) => v,
                    None => continue,
                };
                let Some(norm_rest) = scale_real((ineq.const_term, rest_terms), inv) else {
                    continue;
                };
                if coeff.is_pos() {
                    uppers.push((norm_rest, ineq.strict));
                } else {
                    lowers.push((norm_rest, ineq.strict));
                }
            } else {
                next.push(ineq);
            }
        }

        for (u_rest, u_strict) in &uppers {
            for (l_rest, l_strict) in &lowers {
                let Some(sum) = combine_real(u_rest.clone(), l_rest.clone(), false) else {
                    continue;
                };
                let strict = *u_strict || *l_strict;
                if sum.1.is_empty() {
                    if sum.0.is_pos() || (sum.0.is_zero() && strict) {
                        return true;
                    }
                } else {
                    next.push(RealIneq {
                        const_term: sum.0,
                        terms: sum.1,
                        strict,
                    });
                }
            }
        }
        ineqs = next;
    }
}
