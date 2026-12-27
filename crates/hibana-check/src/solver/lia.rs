//! DNF 連言枝展開・`len`/`field` 合同閉包・単位係数ガウス置換・非線形積区間注入。

use super::fm::{IntLe, add_lin, gcd_u128, mul_lin, solve_ineqs_and_diseqs, subst_var_in_lin};
use super::interval::Interval;
use super::real::is_real_branch_unsat;
use super::term::{SymTerm, SymVar, is_bool_term, is_real_term, is_str_term};
use hibana_core::CmpOp;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const MAX_DNF_BRANCHES: usize = 256;

#[derive(Debug, Clone)]
enum Lit {
    BoolAtom(SymTerm, bool),
    BoolEq(SymTerm, SymTerm, bool),
    RealCmp(CmpOp, SymTerm, SymTerm),
    StrCmp(CmpOp, SymTerm, SymTerm),
    IntCmp(CmpOp, SymTerm, SymTerm),
}

/// `term` に含まれる自由アトムが `facts` に現れるアトムと交差するか判定する。
pub(crate) fn term_mentions_fact_atoms(facts: &[SymTerm], term: &SymTerm) -> bool {
    if facts.is_empty() {
        return false;
    }
    let mut term_atoms = HashSet::new();
    collect_leaf_atoms(term, &mut term_atoms);
    if term_atoms.is_empty() {
        return false;
    }
    let mut fact_atoms = HashSet::new();
    for f in facts {
        collect_leaf_atoms(f, &mut fact_atoms);
    }
    term_atoms.iter().any(|a| fact_atoms.contains(a))
}

fn collect_leaf_atoms(t: &SymTerm, out: &mut HashSet<SymTerm>) {
    match t {
        SymTerm::Int(_) | SymTerm::FloatBits(_) | SymTerm::Bool(_) | SymTerm::Str(_) => {}
        SymTerm::Neg(x) | SymTerm::Not(x) => collect_leaf_atoms(x, out),
        SymTerm::Add(a, b)
        | SymTerm::Sub(a, b)
        | SymTerm::Mul(a, b)
        | SymTerm::Cmp(_, a, b)
        | SymTerm::And(a, b)
        | SymTerm::Or(a, b) => {
            collect_leaf_atoms(a, out);
            collect_leaf_atoms(b, out);
        }
        SymTerm::Len(x) | SymTerm::Field(x, _) => {
            out.insert(t.clone());
            collect_leaf_atoms(x, out);
        }
        SymTerm::App(_, args) => {
            out.insert(t.clone());
            for a in args {
                collect_leaf_atoms(a, out);
            }
        }
        SymTerm::Var(_) | SymTerm::FloatVar(_) | SymTerm::Opaque(_) => {
            out.insert(t.clone());
        }
    }
}

/// `facts ∧ ¬goal` が充足不能であれば `true`（＝証明成功）を返す。
pub(crate) fn prove_unsat_negated(facts: &[SymTerm], goal: &SymTerm) -> bool {
    let mut clauses: Vec<SymTerm> = Vec::with_capacity(facts.len() + 1);
    clauses.extend_from_slice(facts);
    clauses.push(SymTerm::not(goal.clone()));

    let mut branches: Vec<Vec<Lit>> = vec![Vec::new()];
    for c in &clauses {
        let Some(next) = expand_formula_into_branches(c, branches) else {
            return false;
        };
        branches = next;
        if branches.is_empty() {
            return true;
        }
    }

    branches.iter().all(|b| is_branch_unsat(b))
}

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
            Lit::RealCmp(op, a, b) => {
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
        SymTerm::Len(x) | SymTerm::Field(x, _) | SymTerm::Neg(x) | SymTerm::Not(x) => {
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

fn expand_formula_into_branches(f: &SymTerm, branches: Vec<Vec<Lit>>) -> Option<Vec<Vec<Lit>>> {
    match f {
        SymTerm::Bool(true) => Some(branches),
        SymTerm::Bool(false) => Some(Vec::new()),
        SymTerm::And(a, b) => {
            let mid = expand_formula_into_branches(a, branches)?;
            expand_formula_into_branches(b, mid)
        }
        SymTerm::Or(a, b) => {
            let left = expand_formula_into_branches(a, branches.clone())?;
            let right = expand_formula_into_branches(b, branches)?;
            if left.len() + right.len() > MAX_DNF_BRANCHES {
                return None;
            }
            let mut merged = left;
            merged.extend(right);
            Some(merged)
        }
        SymTerm::Not(inner) => match inner.as_ref() {
            SymTerm::Bool(b) => expand_formula_into_branches(&SymTerm::Bool(!*b), branches),
            SymTerm::Not(x) => expand_formula_into_branches(x, branches),
            SymTerm::And(a, b) => {
                let de_morgan =
                    SymTerm::or(SymTerm::not((**a).clone()), SymTerm::not((**b).clone()));
                expand_formula_into_branches(&de_morgan, branches)
            }
            SymTerm::Or(a, b) => {
                let de_morgan =
                    SymTerm::and(SymTerm::not((**a).clone()), SymTerm::not((**b).clone()));
                expand_formula_into_branches(&de_morgan, branches)
            }
            SymTerm::Cmp(..) => {
                let flipped = SymTerm::not((**inner).clone());
                expand_formula_into_branches(&flipped, branches)
            }
            atom => {
                let mut out = branches;
                for br in &mut out {
                    br.push(Lit::BoolAtom(atom.clone(), false));
                }
                Some(out)
            }
        },
        SymTerm::Cmp(op, a, b) => {
            let lit = if is_bool_term(a) || is_bool_term(b) {
                match op {
                    CmpOp::Eq => Lit::BoolEq((**a).clone(), (**b).clone(), true),
                    CmpOp::Ne => Lit::BoolEq((**a).clone(), (**b).clone(), false),
                    _ => return Some(Vec::new()),
                }
            } else if is_real_term(a) || is_real_term(b) {
                Lit::RealCmp(*op, (**a).clone(), (**b).clone())
            } else if is_str_term(a) || is_str_term(b) {
                Lit::StrCmp(*op, (**a).clone(), (**b).clone())
            } else {
                Lit::IntCmp(*op, (**a).clone(), (**b).clone())
            };
            if let Lit::BoolEq(ba, bb, is_eq) = lit {
                let expanded = if is_eq {
                    SymTerm::or(
                        SymTerm::and(ba.clone(), bb.clone()),
                        SymTerm::and(SymTerm::not(ba), SymTerm::not(bb)),
                    )
                } else {
                    SymTerm::or(
                        SymTerm::and(ba.clone(), SymTerm::not(bb.clone())),
                        SymTerm::and(SymTerm::not(ba), bb),
                    )
                };
                return expand_formula_into_branches(&expanded, branches);
            }
            let mut out = branches;
            for br in &mut out {
                br.push(lit.clone());
            }
            Some(out)
        }
        atom => {
            let mut out = branches;
            for br in &mut out {
                br.push(Lit::BoolAtom(atom.clone(), true));
            }
            Some(out)
        }
    }
}

fn is_branch_unsat(lits: &[Lit]) -> bool {
    let mut bool_vals: HashMap<&SymTerm, bool> = HashMap::new();
    let mut real_atoms: HashSet<SymTerm> = HashSet::new();
    for lit in lits {
        if let Lit::RealCmp(_, a, b) = lit {
            collect_leaf_atoms(a, &mut real_atoms);
            collect_leaf_atoms(b, &mut real_atoms);
        }
    }
    let mut changed = !real_atoms.is_empty();
    while changed {
        changed = false;
        for lit in lits {
            if let Lit::IntCmp(_, a, b) = lit {
                let mut ca = HashSet::new();
                collect_leaf_atoms(a, &mut ca);
                collect_leaf_atoms(b, &mut ca);
                if ca.iter().any(|x| real_atoms.contains(x)) {
                    for x in ca {
                        if real_atoms.insert(x) {
                            changed = true;
                        }
                    }
                }
            }
        }
    }

    let mut real_cmps: Vec<(CmpOp, &SymTerm, &SymTerm)> = Vec::new();
    let mut str_cmps: Vec<(CmpOp, &SymTerm, &SymTerm)> = Vec::new();
    let mut int_cmps: Vec<(CmpOp, SymTerm, SymTerm)> = Vec::new();

    for lit in lits {
        match lit {
            Lit::BoolAtom(t, val) => {
                if let Some(&prev) = bool_vals.get(t) {
                    if prev != *val {
                        return true;
                    }
                } else {
                    bool_vals.insert(t, *val);
                }
            }
            Lit::BoolEq(..) => {}
            Lit::RealCmp(op, a, b) => real_cmps.push((*op, a, b)),
            Lit::StrCmp(op, a, b) => str_cmps.push((*op, a, b)),
            Lit::IntCmp(op, a, b) => {
                let mut ca = HashSet::new();
                collect_leaf_atoms(a, &mut ca);
                collect_leaf_atoms(b, &mut ca);
                if !real_atoms.is_empty() && ca.iter().any(|x| real_atoms.contains(x)) {
                    real_cmps.push((*op, a, b));
                } else {
                    int_cmps.push((*op, a.clone(), b.clone()));
                }
            }
        }
    }

    if !str_cmps.is_empty() && is_str_branch_unsat(&str_cmps) {
        return true;
    }
    if !real_cmps.is_empty() && is_real_branch_unsat(&real_cmps) {
        return true;
    }
    if int_cmps.is_empty() {
        return false;
    }
    is_int_branch_unsat(&int_cmps)
}

fn is_str_branch_unsat(cmps: &[(CmpOp, &SymTerm, &SymTerm)]) -> bool {
    let mut bound: HashMap<&SymTerm, &str> = HashMap::new();
    for _ in 0..=cmps.len() {
        let mut changed = false;
        for &(op, a, b) in cmps {
            if op == CmpOp::Eq {
                let sa = match a {
                    SymTerm::Str(s) => Some(s.as_ref()),
                    _ => bound.get(a).copied(),
                };
                let sb = match b {
                    SymTerm::Str(s) => Some(s.as_ref()),
                    _ => bound.get(b).copied(),
                };
                match (sa, sb) {
                    (Some(x), Some(y)) if x != y => return true,
                    (Some(x), None) => {
                        bound.insert(b, x);
                        changed = true;
                    }
                    (None, Some(y)) => {
                        bound.insert(a, y);
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
        if !changed {
            break;
        }
    }
    for &(op, a, b) in cmps {
        if a == b && matches!(op, CmpOp::Ne | CmpOp::Lt | CmpOp::Gt) {
            return true;
        }
        let sa = match a {
            SymTerm::Str(s) => Some(s.as_ref()),
            _ => bound.get(a).copied(),
        };
        let sb = match b {
            SymTerm::Str(s) => Some(s.as_ref()),
            _ => bound.get(b).copied(),
        };
        if let (Some(x), Some(y)) = (sa, sb) {
            let ok = match op {
                CmpOp::Eq => x == y,
                CmpOp::Ne => x != y,
                CmpOp::Lt => x < y,
                CmpOp::Le => x <= y,
                CmpOp::Gt => x > y,
                CmpOp::Ge => x >= y,
            };
            if !ok {
                return true;
            }
        }
    }
    false
}

struct IntArena {
    atom_ids: HashMap<SymTerm, usize>,
    atoms: Vec<SymTerm>,
}

impl IntArena {
    fn new() -> Self {
        Self {
            atom_ids: HashMap::new(),
            atoms: Vec::new(),
        }
    }

    fn intern(&mut self, t: &SymTerm) -> usize {
        if let Some(&id) = self.atom_ids.get(t) {
            return id;
        }
        let id = self.atoms.len();
        self.atoms.push(t.clone());
        self.atom_ids.insert(t.clone(), id);
        id
    }

    fn linearize(&mut self, t: &SymTerm) -> Option<IntLe> {
        match t {
            SymTerm::Int(c) => Some(IntLe {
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
            SymTerm::Add(a, b) => add_lin(self.linearize(a)?, self.linearize(b)?, 1),
            SymTerm::Sub(a, b) => add_lin(self.linearize(a)?, self.linearize(b)?, -1),
            SymTerm::Mul(a, b) => {
                if let SymTerm::Int(k) = **a {
                    return mul_lin(self.linearize(b)?, k);
                }
                if let SymTerm::Int(k) = **b {
                    return mul_lin(self.linearize(a)?, k);
                }
                let id = self.intern(t);
                Some(IntLe {
                    const_term: 0,
                    terms: vec![(id, 1)],
                })
            }
            other => {
                let id = self.intern(other);
                Some(IntLe {
                    const_term: 0,
                    terms: vec![(id, 1)],
                })
            }
        }
    }
}

fn canonicalize_congruence(cmps: &[(CmpOp, SymTerm, SymTerm)]) -> Vec<(CmpOp, SymTerm, SymTerm)> {
    let mut cur = cmps.to_vec();
    for _ in 0..8 {
        let mut eq_map: HashMap<SymTerm, SymTerm> = HashMap::new();
        for (op, a, b) in &cur {
            if *op == CmpOp::Eq && is_atomic_term(a) && is_atomic_term(b) && a != b {
                let ra = resolve_rep(a, &eq_map);
                let rb = resolve_rep(b, &eq_map);
                if ra != rb {
                    if matches!(ra, SymTerm::Int(_)) && matches!(rb, SymTerm::Int(_)) {
                        continue;
                    }
                    if matches!(ra, SymTerm::Int(_)) {
                        eq_map.insert(rb, ra);
                    } else {
                        eq_map.insert(ra, rb);
                    }
                }
            }
        }
        if eq_map.is_empty() {
            break;
        }
        let next: Vec<(CmpOp, SymTerm, SymTerm)> = cur
            .iter()
            .map(|(op, a, b)| {
                (
                    *op,
                    rewrite_congruence(a, &eq_map),
                    rewrite_congruence(b, &eq_map),
                )
            })
            .collect();
        if next == cur {
            break;
        }
        cur = next;
    }
    cur
}

fn is_atomic_term(t: &SymTerm) -> bool {
    matches!(
        t,
        SymTerm::Var(_)
            | SymTerm::Opaque(_)
            | SymTerm::Len(_)
            | SymTerm::Field(..)
            | SymTerm::App(..)
            | SymTerm::Int(_)
    )
}

fn resolve_rep(t: &SymTerm, map: &HashMap<SymTerm, SymTerm>) -> SymTerm {
    let mut cur = t.clone();
    for _ in 0..16 {
        if let Some(next) = map.get(&cur) {
            cur = next.clone();
        } else {
            break;
        }
    }
    cur
}

fn rewrite_congruence(t: &SymTerm, map: &HashMap<SymTerm, SymTerm>) -> SymTerm {
    let stepped = match t {
        SymTerm::Len(x) => SymTerm::Len(Rc::new(rewrite_congruence(x, map))),
        SymTerm::Field(x, f) => SymTerm::Field(Rc::new(rewrite_congruence(x, map)), f.clone()),
        SymTerm::App(name, args) => SymTerm::App(
            name.clone(),
            args.iter().map(|a| rewrite_congruence(a, map)).collect(),
        ),
        SymTerm::Neg(x) => SymTerm::neg(rewrite_congruence(x, map)),
        SymTerm::Add(a, b) => SymTerm::add(rewrite_congruence(a, map), rewrite_congruence(b, map)),
        SymTerm::Sub(a, b) => SymTerm::sub(rewrite_congruence(a, map), rewrite_congruence(b, map)),
        SymTerm::Mul(a, b) => SymTerm::mul(rewrite_congruence(a, map), rewrite_congruence(b, map)),
        other => other.clone(),
    };
    resolve_rep(&stepped, map)
}

fn is_int_branch_unsat(raw_cmps: &[(CmpOp, SymTerm, SymTerm)]) -> bool {
    let cmps = canonicalize_congruence(raw_cmps);
    let mut arena = IntArena::new();
    let mut ineqs: Vec<IntLe> = Vec::with_capacity(cmps.len() * 2);
    let mut eqs: Vec<IntLe> = Vec::new();
    let mut diseqs: Vec<IntLe> = Vec::new();

    for (op, a, b) in &cmps {
        let (Some(la), Some(lb)) = (arena.linearize(a), arena.linearize(b)) else {
            continue;
        };
        let Some(mut diff) = add_lin(la, lb, -1) else {
            continue;
        };
        match op {
            CmpOp::Le => ineqs.push(diff),
            CmpOp::Lt => {
                let Some(c) = diff.const_term.checked_add(1) else {
                    continue;
                };
                diff.const_term = c;
                ineqs.push(diff);
            }
            CmpOp::Ge => {
                if let Some(neg) = mul_lin(diff, -1) {
                    ineqs.push(neg);
                }
            }
            CmpOp::Gt => {
                if let Some(mut neg) = mul_lin(diff, -1)
                    && let Some(c) = neg.const_term.checked_add(1)
                {
                    neg.const_term = c;
                    ineqs.push(neg);
                }
            }
            CmpOp::Eq => {
                eqs.push(diff.clone());
                if let Some(neg) = mul_lin(diff.clone(), -1) {
                    ineqs.push(neg);
                }
                ineqs.push(diff);
            }
            CmpOp::Ne => diseqs.push(diff),
        }
    }

    for (id, atom) in arena.atoms.iter().enumerate() {
        if matches!(atom, SymTerm::Len(_)) {
            ineqs.push(IntLe {
                const_term: 0,
                terms: vec![(id, -1)],
            });
        }
    }

    inject_nonlinear_mul_bounds(&mut arena, &mut ineqs);

    if substitute_unit_equalities(&eqs, &mut ineqs, &mut diseqs) {
        return true;
    }

    solve_ineqs_and_diseqs(ineqs, &diseqs, 0)
}

fn inject_nonlinear_mul_bounds(arena: &mut IntArena, ineqs: &mut Vec<IntLe>) {
    let mul_atoms: Vec<(usize, SymTerm, SymTerm)> = arena
        .atoms
        .iter()
        .enumerate()
        .filter_map(|(id, t)| match t {
            SymTerm::Mul(a, b) => Some((id, (**a).clone(), (**b).clone())),
            _ => None,
        })
        .collect();
    if mul_atoms.is_empty() {
        return;
    }
    let var_bounds = extract_var_intervals(arena.atoms.len(), ineqs);
    for (mid, a, b) in mul_atoms {
        let (Some(la), Some(lb)) = (arena.linearize(&a), arena.linearize(&b)) else {
            continue;
        };
        let prod = eval_lin_interval(&la, &var_bounds).mul(eval_lin_interval(&lb, &var_bounds));
        if prod.is_empty() {
            ineqs.push(IntLe {
                const_term: 1,
                terms: Vec::new(),
            });
            return;
        }
        if let Some(lo) = prod.lo {
            ineqs.push(IntLe {
                const_term: lo,
                terms: vec![(mid, -1)],
            });
        }
        if let Some(hi) = prod.hi
            && let Some(neg_hi) = hi.checked_neg()
        {
            ineqs.push(IntLe {
                const_term: neg_hi,
                terms: vec![(mid, 1)],
            });
        }
    }
}

fn extract_var_intervals(num_vars: usize, ineqs: &[IntLe]) -> Vec<Interval> {
    let mut bounds = vec![Interval::TOP; num_vars];
    for ineq in ineqs {
        if ineq.terms.len() == 1 {
            let (v, c) = ineq.terms[0];
            if v >= num_vars {
                continue;
            }
            if let Some(neg_const) = ineq.const_term.checked_neg() {
                let iv = if c > 0 {
                    Interval::at_most(neg_const.div_euclid(c))
                } else if let Some(pos) = c.checked_neg() {
                    Interval::at_least(-neg_const.div_euclid(pos))
                } else {
                    Interval::TOP
                };
                bounds[v] = bounds[v].intersect(iv);
            }
        }
    }
    bounds
}

fn eval_lin_interval(lin: &IntLe, bounds: &[Interval]) -> Interval {
    let mut acc = Interval::point(lin.const_term);
    for &(v, c) in &lin.terms {
        let iv = bounds.get(v).copied().unwrap_or(Interval::TOP);
        acc = acc.add(iv.scale(c));
    }
    acc
}

fn substitute_unit_equalities(
    raw_eqs: &[IntLe],
    ineqs: &mut [IntLe],
    diseqs: &mut [IntLe],
) -> bool {
    let mut eqs = raw_eqs.to_vec();
    for _ in 0..eqs.len() {
        let mut chosen: Option<(usize, usize, IntLe)> = None;
        for (eidx, eq) in eqs.iter().enumerate() {
            if eq.terms.is_empty() {
                if eq.const_term != 0 {
                    return true;
                }
                continue;
            }
            let mut g = 0u128;
            for (_, c) in &eq.terms {
                g = gcd_u128(g, c.unsigned_abs());
            }
            if g > 1
                && let Ok(gi) = i128::try_from(g)
                && eq.const_term.rem_euclid(gi) != 0
            {
                return true;
            }
            if let Some(&(var, coeff)) = eq.terms.iter().find(|(_, c)| c.abs() == 1) {
                let rest_terms: Vec<(usize, i128)> = eq
                    .terms
                    .iter()
                    .copied()
                    .filter(|(v, _)| *v != var)
                    .collect();
                let rest = IntLe {
                    const_term: eq.const_term,
                    terms: rest_terms,
                };
                if let Some(rep) = mul_lin(rest, -coeff) {
                    chosen = Some((eidx, var, rep));
                    break;
                }
            }
        }
        let Some((eidx, var, rep)) = chosen else {
            break;
        };
        eqs.swap_remove(eidx);
        for target in &mut eqs {
            if let Some(next) = subst_var_in_lin(target, var, &rep) {
                *target = next;
            }
        }
        for target in ineqs.iter_mut() {
            if let Some(next) = subst_var_in_lin(target, var, &rep) {
                *target = next;
            }
        }
        for target in diseqs.iter_mut() {
            if let Some(next) = subst_var_in_lin(target, var, &rep) {
                *target = next;
            }
        }
    }
    false
}
