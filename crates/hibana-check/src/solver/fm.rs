//! 差分制約グラフ（Bellman-Ford）と GCD 切り詰め付き Fourier-Motzkin 厳密整数消去。

use super::interval::Interval;
use std::collections::{HashMap, HashSet};

const MAX_DISEQ_SPLITS: usize = 6;
const MAX_FM_INEQS: usize = 320;
const SMALL_DOMAIN_SPAN: i128 = 24;

/// 標準形整数線形不等式 `const_term + ∑ coeff_i * var_i <= 0`。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct IntLe {
    pub const_term: i128,
    pub terms: Vec<(usize, i128)>,
}

pub(crate) fn add_lin(a: IntLe, b: IntLe, b_sign: i128) -> Option<IntLe> {
    let const_term = if b_sign == 1 {
        a.const_term.checked_add(b.const_term)?
    } else {
        a.const_term.checked_sub(b.const_term)?
    };
    let mut terms = a.terms;
    for (id, c) in b.terms {
        let sc = c.checked_mul(b_sign)?;
        if let Some(slot) = terms.iter_mut().find(|(k, _)| *k == id) {
            slot.1 = slot.1.checked_add(sc)?;
        } else {
            terms.push((id, sc));
        }
    }
    terms.retain(|(_, c)| *c != 0);
    terms.sort_unstable_by_key(|(id, _)| *id);
    Some(IntLe { const_term, terms })
}

pub(crate) fn mul_lin(mut a: IntLe, k: i128) -> Option<IntLe> {
    if k == 0 {
        return Some(IntLe {
            const_term: 0,
            terms: Vec::new(),
        });
    }
    a.const_term = a.const_term.checked_mul(k)?;
    for (_, c) in &mut a.terms {
        *c = c.checked_mul(k)?;
    }
    Some(a)
}

pub(crate) fn subst_var_in_lin(lin: &IntLe, var: usize, rep: &IntLe) -> Option<IntLe> {
    let pos = lin.terms.iter().position(|(v, _)| *v == var)?;
    let coeff = lin.terms[pos].1;
    let mut base_terms = lin.terms.clone();
    base_terms.remove(pos);
    let base = IntLe {
        const_term: lin.const_term,
        terms: base_terms,
    };
    let scaled_rep = mul_lin(rep.clone(), coeff)?;
    add_lin(base, scaled_rep, 1)
}

pub(crate) fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// `const_term + ∑ a_i x_i <= 0` を係数の最大公約数 `g > 1` で整数切り詰めする。
pub(crate) fn tighten_gcd(mut ineq: IntLe) -> Option<IntLe> {
    if ineq.terms.is_empty() {
        return Some(ineq);
    }
    let mut g = 0u128;
    for (_, c) in &ineq.terms {
        g = gcd_u128(g, c.unsigned_abs());
        if g == 1 {
            return Some(ineq);
        }
    }
    if g <= 1 {
        return Some(ineq);
    }
    let g_i = i128::try_from(g).ok()?;
    let neg_c = ineq.const_term.checked_neg()?;
    let new_rhs = neg_c.div_euclid(g_i);
    ineq.const_term = new_rhs.checked_neg()?;
    for (_, c) in &mut ineq.terms {
        *c /= g_i;
    }
    Some(ineq)
}

pub(crate) fn solve_ineqs_and_diseqs(
    mut ineqs: Vec<IntLe>,
    diseqs: &[IntLe],
    split_depth: usize,
) -> bool {
    let mut cleaned = Vec::with_capacity(ineqs.len());
    for raw in ineqs.drain(..) {
        let Some(t) = tighten_gcd(raw) else {
            continue;
        };
        if t.terms.is_empty() {
            if t.const_term > 0 {
                return true;
            }
            continue;
        }
        cleaned.push(t);
    }
    cleaned.sort_unstable_by(|a, b| a.terms.cmp(&b.terms).then(a.const_term.cmp(&b.const_term)));
    cleaned.dedup_by(|a, b| {
        if a.terms == b.terms {
            b.const_term = b.const_term.max(a.const_term);
            true
        } else {
            false
        }
    });

    for d in diseqs {
        if d.terms.is_empty() && d.const_term == 0 {
            return true;
        }
    }

    if has_diff_logic_negative_cycle(&cleaned) {
        return true;
    }

    if is_fm_integer_unsat(cleaned.clone(), 0) {
        return true;
    }

    if split_depth >= MAX_DISEQ_SPLITS {
        return false;
    }
    let active_vars: HashSet<usize> = cleaned
        .iter()
        .flat_map(|i| i.terms.iter().map(|(v, _)| *v))
        .collect();
    for (idx, d) in diseqs.iter().enumerate() {
        if d.terms.is_empty() {
            continue;
        }
        if !active_vars.is_empty() && !d.terms.iter().any(|(v, _)| active_vars.contains(v)) {
            continue;
        }
        let Some(c_lt) = d.const_term.checked_add(1) else {
            continue;
        };
        let branch_lt = IntLe {
            const_term: c_lt,
            terms: d.terms.clone(),
        };
        let Some(mut branch_gt) = mul_lin(d.clone(), -1) else {
            continue;
        };
        let Some(c_gt) = branch_gt.const_term.checked_add(1) else {
            continue;
        };
        branch_gt.const_term = c_gt;

        let rest_diseqs = &diseqs[idx + 1..];
        let mut left_ineqs = cleaned.clone();
        left_ineqs.push(branch_lt);
        if !solve_ineqs_and_diseqs(left_ineqs, rest_diseqs, split_depth + 1) {
            continue;
        }
        let mut right_ineqs = cleaned.clone();
        right_ineqs.push(branch_gt);
        if solve_ineqs_and_diseqs(right_ineqs, rest_diseqs, split_depth + 1) {
            return true;
        }
    }

    false
}

fn has_diff_logic_negative_cycle(ineqs: &[IntLe]) -> bool {
    let mut var_map: HashMap<usize, usize> = HashMap::new();
    let mut edges: Vec<(usize, usize, i128)> = Vec::new();

    for ineq in ineqs {
        let Some(weight) = ineq.const_term.checked_neg() else {
            continue;
        };
        match *ineq.terms.as_slice() {
            [(v, 1)] => {
                let iv = next_dense_node(&mut var_map, v);
                edges.push((0, iv, weight));
            }
            [(v, -1)] => {
                let iv = next_dense_node(&mut var_map, v);
                edges.push((iv, 0, weight));
            }
            [(u, 1), (v, -1)] => {
                let iu = next_dense_node(&mut var_map, u);
                let iv = next_dense_node(&mut var_map, v);
                edges.push((iv, iu, weight));
            }
            [(u, -1), (v, 1)] => {
                let iu = next_dense_node(&mut var_map, u);
                let iv = next_dense_node(&mut var_map, v);
                edges.push((iu, iv, weight));
            }
            _ => {}
        }
    }

    let n = var_map.len() + 1;
    if edges.is_empty() || n <= 1 {
        return false;
    }
    let mut dist = vec![0i128; n];
    for step in 0..n {
        let mut updated = false;
        for &(u, v, w) in &edges {
            if let Some(cand) = dist[u].checked_add(w)
                && cand < dist[v]
            {
                if step == n - 1 {
                    return true;
                }
                dist[v] = cand;
                updated = true;
            }
        }
        if !updated {
            return false;
        }
    }
    false
}

fn next_dense_node(map: &mut HashMap<usize, usize>, var: usize) -> usize {
    let next = map.len() + 1;
    *map.entry(var).or_insert(next)
}

fn is_fm_integer_unsat(mut ineqs: Vec<IntLe>, branch_depth: usize) -> bool {
    loop {
        if ineqs.len() > MAX_FM_INEQS {
            return false;
        }
        let mut active_vars: Vec<usize> = Vec::new();
        for ineq in &ineqs {
            if ineq.terms.is_empty() {
                if ineq.const_term > 0 {
                    return true;
                }
                continue;
            }
            for &(v, _) in &ineq.terms {
                if !active_vars.contains(&v) {
                    active_vars.push(v);
                }
            }
        }
        if active_vars.is_empty() {
            return false;
        }

        let mut best_var = active_vars[0];
        let mut best_pairs = usize::MAX;
        let mut best_non_unit = false;
        for &v in &active_vars {
            let mut pos = 0usize;
            let mut neg = 0usize;
            let mut non_unit_pos = false;
            let mut non_unit_neg = false;
            for ineq in &ineqs {
                if let Some(&(_, c)) = ineq.terms.iter().find(|(k, _)| *k == v) {
                    if c > 0 {
                        pos += 1;
                        if c > 1 {
                            non_unit_pos = true;
                        }
                    } else {
                        neg += 1;
                        if c < -1 {
                            non_unit_neg = true;
                        }
                    }
                }
            }
            let pairs = pos * neg;
            let both_non_unit = non_unit_pos && non_unit_neg;
            if (both_non_unit, pairs) < (best_non_unit, best_pairs) || best_pairs == usize::MAX {
                best_var = v;
                best_pairs = pairs;
                best_non_unit = both_non_unit;
            }
        }

        if best_non_unit
            && branch_depth < 2
            && let Some((lo, hi)) = direct_var_bounds(&ineqs, best_var)
        {
            if lo > hi {
                return true;
            }
            if hi.saturating_sub(lo) <= SMALL_DOMAIN_SPAN {
                return (lo..=hi).all(|val| {
                    let rep = IntLe {
                        const_term: val,
                        terms: Vec::new(),
                    };
                    let mut sub_ineqs = Vec::with_capacity(ineqs.len());
                    for item in &ineqs {
                        let next =
                            subst_var_in_lin(item, best_var, &rep).unwrap_or_else(|| item.clone());
                        if let Some(t) = tighten_gcd(next) {
                            if t.terms.is_empty() {
                                if t.const_term > 0 {
                                    return true;
                                }
                            } else {
                                sub_ineqs.push(t);
                            }
                        }
                    }
                    is_fm_integer_unsat(sub_ineqs, branch_depth + 1)
                });
            }
        }

        let mut uppers: Vec<(i128, IntLe)> = Vec::new();
        let mut lowers: Vec<(i128, IntLe)> = Vec::new();
        let mut next_ineqs: Vec<IntLe> = Vec::new();

        for ineq in ineqs {
            if let Some(pos) = ineq.terms.iter().position(|(k, _)| *k == best_var) {
                let coeff = ineq.terms[pos].1;
                let mut rest_terms = ineq.terms;
                rest_terms.remove(pos);
                let rest = IntLe {
                    const_term: ineq.const_term,
                    terms: rest_terms,
                };
                if coeff > 0 {
                    uppers.push((coeff, rest));
                } else if let Some(abs_c) = coeff.checked_neg() {
                    lowers.push((abs_c, rest));
                }
            } else {
                next_ineqs.push(ineq);
            }
        }

        for (u_coeff, u_rest) in &uppers {
            for (l_coeff, l_rest) in &lowers {
                let (Some(su), Some(sl)) = (
                    mul_lin(u_rest.clone(), *l_coeff),
                    mul_lin(l_rest.clone(), *u_coeff),
                ) else {
                    continue;
                };
                let Some(combined) = add_lin(su, sl, 1) else {
                    continue;
                };
                let Some(tight) = tighten_gcd(combined) else {
                    continue;
                };
                if tight.terms.is_empty() {
                    if tight.const_term > 0 {
                        return true;
                    }
                } else {
                    next_ineqs.push(tight);
                }
            }
        }

        next_ineqs
            .sort_unstable_by(|a, b| a.terms.cmp(&b.terms).then(a.const_term.cmp(&b.const_term)));
        next_ineqs.dedup_by(|a, b| {
            if a.terms == b.terms {
                b.const_term = b.const_term.max(a.const_term);
                true
            } else {
                false
            }
        });
        ineqs = next_ineqs;
    }
}

fn direct_var_bounds(ineqs: &[IntLe], var: usize) -> Option<(i128, i128)> {
    let mut iv = Interval::TOP;
    for ineq in ineqs {
        if ineq.terms.len() == 1 && ineq.terms[0].0 == var {
            let c = ineq.terms[0].1;
            let neg_const = ineq.const_term.checked_neg()?;
            let bound = if c > 0 {
                Interval::at_most(neg_const.div_euclid(c))
            } else {
                let pos = c.checked_neg()?;
                Interval::at_least(-neg_const.div_euclid(pos))
            };
            iv = iv.intersect(bound);
        }
    }
    Some((iv.lo?, iv.hi?))
}
