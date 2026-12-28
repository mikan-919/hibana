//! 否定ゴールの充足枝からの具体反例割り当て抽出。

use super::lia::{Lit, expand_formula_into_branches, is_branch_unsat, prove_unsat_negated};
use super::term::{SymTerm, SymVar};
use hibana_core::CmpOp;
use std::collections::{HashMap, HashSet};

/// `facts ∧ ¬goal` が充足可能な枝から具体的な反例割り当てを構築する。
pub(crate) fn find_sat_assignment_for_negated(
    facts: &[SymTerm],
    goal: &SymTerm,
    target_vars: &[SymVar],
) -> HashMap<SymVar, SymTerm> {
    let mut clauses: Vec<SymTerm> = Vec::with_capacity(facts.len() + 1);
    clauses.extend_from_slice(facts);
    clauses.push(SymTerm::not(goal.clone()));

    let mut branches: Vec<Vec<Lit>> = vec![Vec::new()];
    for c in &clauses {
        let Some(next) = expand_formula_into_branches(c, branches.clone()) else {
            break;
        };
        branches = next;
    }

    for br in &branches {
        if is_branch_unsat(br) {
            continue;
        }
        return extract_model_from_sat_branch(br, clauses.as_slice(), target_vars);
    }
    extract_model_from_clauses(&clauses, target_vars)
}

fn extract_model_from_sat_branch(
    lits: &[Lit],
    clauses: &[SymTerm],
    target_vars: &[SymVar],
) -> HashMap<SymVar, SymTerm> {
    let mut out: HashMap<SymVar, SymTerm> = HashMap::new();
    let mut branch_facts = Vec::with_capacity(lits.len());
    for lit in lits {
        match lit {
            Lit::BoolAtom(SymTerm::Var(v), val) => {
                out.insert(*v, SymTerm::Bool(*val));
                branch_facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Var(*v),
                    SymTerm::Bool(*val),
                ));
            }
            Lit::IntCmp(op, a, b) => {
                branch_facts.push(SymTerm::cmp(*op, a.clone(), b.clone()));
            }
            Lit::RealCmp(op, a, b) | Lit::StrCmp(op, a, b) => {
                branch_facts.push(SymTerm::cmp(*op, a.clone(), b.clone()));
            }
            _ => {}
        }
    }
    for &tv in target_vars {
        if out.contains_key(&tv) {
            continue;
        }
        let chosen = pick_concrete_int_for_var(tv, &branch_facts, clauses);
        out.insert(tv, SymTerm::Int(chosen));
        branch_facts.push(SymTerm::cmp(
            CmpOp::Eq,
            SymTerm::Var(tv),
            SymTerm::Int(chosen),
        ));
    }
    out
}

fn extract_model_from_clauses(
    clauses: &[SymTerm],
    target_vars: &[SymVar],
) -> HashMap<SymVar, SymTerm> {
    let mut out = HashMap::new();
    let mut acc: Vec<SymTerm> = clauses.to_vec();
    for &tv in target_vars {
        let chosen = pick_concrete_int_for_var(tv, &acc, clauses);
        out.insert(tv, SymTerm::Int(chosen));
        acc.push(SymTerm::cmp(
            CmpOp::Eq,
            SymTerm::Var(tv),
            SymTerm::Int(chosen),
        ));
    }
    out
}

fn pick_concrete_int_for_var(
    tv: SymVar,
    active_facts: &[SymTerm],
    raw_clauses: &[SymTerm],
) -> i128 {
    let v_term = SymTerm::Var(tv);
    let iv = super::interval::infer_interval(active_facts, &v_term);
    let mut candidates: Vec<i128> = Vec::with_capacity(32);
    if let (Some(lo), Some(hi)) = (iv.lo, iv.hi)
        && lo <= hi
    {
        if lo <= 0 && 0 <= hi {
            candidates.push(0);
        }
        candidates.push(lo);
        candidates.push(hi);
        let mid = lo + (hi - lo) / 2;
        candidates.push(mid);
        for d in 1..=6 {
            if let Some(v) = lo.checked_add(d)
                && v <= hi
            {
                candidates.push(v);
            }
            if let Some(v) = hi.checked_sub(d)
                && v >= lo
            {
                candidates.push(v);
            }
        }
    } else if let Some(lo) = iv.lo {
        if lo <= 0 {
            candidates.push(0);
        }
        for d in [0, 1, 2, 3, 5, 10] {
            if let Some(v) = lo.checked_add(d) {
                candidates.push(v);
            }
        }
    } else if let Some(hi) = iv.hi {
        if 0 <= hi {
            candidates.push(0);
        }
        for d in [0, 1, 2, 3, 5, 10] {
            if let Some(v) = hi.checked_sub(d) {
                candidates.push(v);
            }
        }
    }
    for base in [0i128, 1, -1, 2, -2, 3, -3, 5, -5, 10, -10, 255, 256] {
        if iv.lo.is_none_or(|l| l <= base) && iv.hi.is_none_or(|h| base <= h) {
            candidates.push(base);
        }
    }
    let mut consts = Vec::new();
    for c in raw_clauses {
        collect_int_consts(c, &mut consts);
    }
    for c in consts {
        for delta in [-1i128, 0, 1] {
            if let Some(v) = c.checked_add(delta)
                && iv.lo.is_none_or(|l| l <= v)
                && iv.hi.is_none_or(|h| v <= h)
            {
                candidates.push(v);
            }
        }
    }

    let mut seen = HashSet::new();
    for cand in &candidates {
        if !seen.insert(*cand) {
            continue;
        }
        let mut probe = active_facts.to_vec();
        probe.push(SymTerm::cmp(CmpOp::Eq, v_term.clone(), SymTerm::Int(*cand)));
        if !prove_unsat_negated(&probe, &SymTerm::Bool(false)) {
            return *cand;
        }
    }
    candidates.first().copied().unwrap_or(0)
}

fn collect_int_consts(t: &SymTerm, out: &mut Vec<i128>) {
    match t {
        SymTerm::Int(n) => {
            if out.len() < 24 && !out.contains(n) {
                out.push(*n);
            }
        }
        SymTerm::Len(x)
        | SymTerm::VariantTag(x)
        | SymTerm::Field(x, _)
        | SymTerm::Neg(x)
        | SymTerm::Not(x) => {
            collect_int_consts(x, out);
        }
        SymTerm::App(_, args) => {
            for a in args {
                collect_int_consts(a, out);
            }
        }
        SymTerm::Add(a, b)
        | SymTerm::Sub(a, b)
        | SymTerm::Mul(a, b)
        | SymTerm::Cmp(_, a, b)
        | SymTerm::And(a, b)
        | SymTerm::Or(a, b) => {
            collect_int_consts(a, out);
            collect_int_consts(b, out);
        }
        _ => {}
    }
}
