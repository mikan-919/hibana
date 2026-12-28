//! 非線形乗除算の McCormick 線形包絡境界注入と反例モデルの具体値検算（偽反例の排除）。

use super::engine::SymEngine;
use super::sym_val::render_counterexample_val;
use crate::smt::{SymTerm, SymVar};
use crate::solver::infer_interval;
use hibana_core::CmpOp;
use hibana_span::{Error, Span};
use std::collections::{BTreeSet, HashMap};

const MAX_MCCORMICK_BOUND: i128 = 1_000_000_000_000;

impl<'g, 'a> SymEngine<'g, 'a> {
    /// 変数同士の乗算 `a * b` に対し、合同性等式 `p == a * b` と区間から導かれる
    /// McCormick 線形包絡不等式を `facts` に注入する。
    pub(crate) fn symbolic_int_mul(
        &mut self,
        facts: &mut Vec<SymTerm>,
        a: SymTerm,
        b: SymTerm,
    ) -> SymTerm {
        if matches!(a, SymTerm::Int(_)) || matches!(b, SymTerm::Int(_)) {
            return SymTerm::mul(a, b);
        }
        if a == b {
            let sq = SymTerm::Var(self.g.fresh_sym_var());
            facts.push(SymTerm::cmp(
                CmpOp::Eq,
                sq.clone(),
                SymTerm::mul(a.clone(), b.clone()),
            ));
            facts.push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), sq.clone()));
            self.inject_mccormick_planes(facts, &sq, &a, &b);
            return sq;
        }

        let p = SymTerm::Var(self.g.fresh_sym_var());
        facts.push(SymTerm::cmp(
            CmpOp::Eq,
            p.clone(),
            SymTerm::mul(a.clone(), b.clone()),
        ));
        self.inject_mccormick_planes(facts, &p, &a, &b);
        p
    }

    fn inject_mccormick_planes(
        &mut self,
        facts: &mut Vec<SymTerm>,
        p: &SymTerm,
        a: &SymTerm,
        b: &SymTerm,
    ) {
        let iv_a = infer_interval(facts, a);
        let iv_b = infer_interval(facts, b);

        let lo_a = iv_a
            .lo
            .or_else(|| {
                self.g
                    .prover
                    .prove(facts, &SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), a.clone()))
                    .then_some(0)
            })
            .filter(|v| v.abs() <= MAX_MCCORMICK_BOUND);
        let hi_a = iv_a
            .hi
            .or_else(|| {
                self.g
                    .prover
                    .prove(facts, &SymTerm::cmp(CmpOp::Le, a.clone(), SymTerm::Int(0)))
                    .then_some(0)
            })
            .filter(|v| v.abs() <= MAX_MCCORMICK_BOUND);

        let lo_b = iv_b
            .lo
            .or_else(|| {
                self.g
                    .prover
                    .prove(facts, &SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), b.clone()))
                    .then_some(0)
            })
            .filter(|v| v.abs() <= MAX_MCCORMICK_BOUND);
        let hi_b = iv_b
            .hi
            .or_else(|| {
                self.g
                    .prover
                    .prove(facts, &SymTerm::cmp(CmpOp::Le, b.clone(), SymTerm::Int(0)))
                    .then_some(0)
            })
            .filter(|v| v.abs() <= MAX_MCCORMICK_BOUND);

        // 1. (a - la)(b - lb) >= 0  ==>  lb*a + la*b - la*lb <= p
        if let (Some(la), Some(lb)) = (lo_a, lo_b)
            && let Some(prod) = la.checked_mul(lb)
        {
            let rhs = SymTerm::sub(
                SymTerm::add(
                    SymTerm::mul(SymTerm::Int(lb), a.clone()),
                    SymTerm::mul(SymTerm::Int(la), b.clone()),
                ),
                SymTerm::Int(prod),
            );
            facts.push(SymTerm::cmp(CmpOp::Le, rhs, p.clone()));
        }

        // 2. (ha - a)(hb - b) >= 0  ==>  hb*a + ha*b - ha*hb <= p
        if let (Some(ha), Some(hb)) = (hi_a, hi_b)
            && let Some(prod) = ha.checked_mul(hb)
        {
            let rhs = SymTerm::sub(
                SymTerm::add(
                    SymTerm::mul(SymTerm::Int(hb), a.clone()),
                    SymTerm::mul(SymTerm::Int(ha), b.clone()),
                ),
                SymTerm::Int(prod),
            );
            facts.push(SymTerm::cmp(CmpOp::Le, rhs, p.clone()));
        }

        // 3. (ha - a)(b - lb) >= 0  ==>  p <= lb*a + ha*b - ha*lb
        if let (Some(ha), Some(lb)) = (hi_a, lo_b)
            && let Some(prod) = ha.checked_mul(lb)
        {
            let upper = SymTerm::sub(
                SymTerm::add(
                    SymTerm::mul(SymTerm::Int(lb), a.clone()),
                    SymTerm::mul(SymTerm::Int(ha), b.clone()),
                ),
                SymTerm::Int(prod),
            );
            facts.push(SymTerm::cmp(CmpOp::Le, p.clone(), upper));
        }

        // 4. (a - la)(hb - b) >= 0  ==>  p <= hb*a + la*b - la*hb
        if let (Some(la), Some(hb)) = (lo_a, hi_b)
            && let Some(prod) = la.checked_mul(hb)
        {
            let upper = SymTerm::sub(
                SymTerm::add(
                    SymTerm::mul(SymTerm::Int(hb), a.clone()),
                    SymTerm::mul(SymTerm::Int(la), b.clone()),
                ),
                SymTerm::Int(prod),
            );
            facts.push(SymTerm::cmp(CmpOp::Le, p.clone(), upper));
        }
    }

    /// 反例候補モデルを具体値検算し、真の反例であれば `証明失敗: 反例 ...` を、
    /// 非線形緩和に起因する偽反例であれば探索または `証明不能` エラーを構築する。
    pub(crate) fn build_counterexample_or_unknown_error(
        &mut self,
        facts: &[SymTerm],
        goal: &SymTerm,
        goal_desc: &str,
        span: Span,
    ) -> Error {
        let all_vars = collect_all_sym_vars(facts, goal, self.root_model_vars);
        let mut model = self
            .g
            .prover
            .find_counterexample_model(facts, goal, &all_vars);
        propagate_derived_equalities(facts, &mut model);

        let line = span.start.line;
        if self.root_params.is_empty() {
            let msg = if is_refuted_spurious_model(facts, goal, &model) {
                format!(
                    "証明不能 ['{}']: 非線形演算を含むため行 {} の {} を静的に証明できません",
                    self.verify_name, line, goal_desc
                )
            } else {
                format!(
                    "証明失敗 ['{}']: 行 {} の {} が偽になります",
                    self.verify_name, line, goal_desc
                )
            };
            return Error::new(msg).at(span).with_sources(&self.g.hir.sources);
        }

        let confirmed_model = if !is_refuted_spurious_model(facts, goal, &model) {
            Some(model)
        } else {
            search_concrete_counterexample(facts, goal, self.root_model_vars, &model)
        };

        let msg = if let Some(valid_model) = confirmed_model {
            let bindings: Vec<String> = self
                .root_params
                .iter()
                .map(|p| {
                    format!(
                        "{} = {}",
                        p.name,
                        render_counterexample_val(self.g, &p.val, &valid_model, facts)
                    )
                })
                .collect();
            format!(
                "証明失敗 ['{}']: 反例 {} のとき行 {} の {} が偽になります",
                self.verify_name,
                bindings.join(", "),
                line,
                goal_desc
            )
        } else {
            format!(
                "証明不能 ['{}']: 非線形演算を含むため行 {} の {} を静的に証明できません",
                self.verify_name, line, goal_desc
            )
        };
        Error::new(msg).at(span).with_sources(&self.g.hir.sources)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum EvalVal {
    Int(i128),
    Float(f64),
    Bool(bool),
}

fn collect_all_sym_vars(facts: &[SymTerm], goal: &SymTerm, roots: &[SymVar]) -> Vec<SymVar> {
    let mut set: BTreeSet<SymVar> = roots.iter().copied().collect();
    for f in facts {
        collect_term_vars(f, &mut set);
    }
    collect_term_vars(goal, &mut set);
    set.into_iter().collect()
}

fn collect_term_vars(t: &SymTerm, out: &mut BTreeSet<SymVar>) {
    match t {
        SymTerm::Var(v) | SymTerm::FloatVar(v) => {
            out.insert(*v);
        }
        SymTerm::Len(x)
        | SymTerm::VariantTag(x)
        | SymTerm::Field(x, _)
        | SymTerm::Neg(x)
        | SymTerm::Not(x) => {
            collect_term_vars(x, out);
        }
        SymTerm::Add(a, b)
        | SymTerm::Sub(a, b)
        | SymTerm::Mul(a, b)
        | SymTerm::Cmp(_, a, b)
        | SymTerm::And(a, b)
        | SymTerm::Or(a, b) => {
            collect_term_vars(a, out);
            collect_term_vars(b, out);
        }
        SymTerm::App(_, args) => {
            for x in args {
                collect_term_vars(x, out);
            }
        }
        SymTerm::Int(_)
        | SymTerm::FloatBits(_)
        | SymTerm::Bool(_)
        | SymTerm::Str(_)
        | SymTerm::Opaque(_) => {}
    }
}

/// `p == a * b` や `a == k * q + r` 等の決定論的補助変数を根変数割り当てから順方向に再計算する。
fn propagate_derived_equalities(facts: &[SymTerm], model: &mut HashMap<SymVar, SymTerm>) {
    for _ in 0..6 {
        let mut changed = false;
        for f in facts {
            let SymTerm::Cmp(CmpOp::Eq, lhs, rhs) = f else {
                continue;
            };
            // `Var(v) == rhs` (例: `p == a * b`)
            if let SymTerm::Var(v) = lhs.as_ref()
                && !matches!(rhs.as_ref(), SymTerm::Var(_))
                && let Some(ev) = eval_concrete(rhs, model)
            {
                let nt = eval_val_to_term(ev);
                if model.get(v) != Some(&nt) {
                    model.insert(*v, nt);
                    changed = true;
                }
            }
            // `a == k * Var(q) + Var(r)` (定数除算・剰余分解)
            if let SymTerm::Add(mul_part, rem_part) = rhs.as_ref()
                && let SymTerm::Mul(k_term, q_term) = mul_part.as_ref()
                && let (SymTerm::Int(k), SymTerm::Var(qv), SymTerm::Var(rv)) =
                    (k_term.as_ref(), q_term.as_ref(), rem_part.as_ref())
                && *k > 0
                && let Some(EvalVal::Int(av)) = eval_concrete(lhs, model)
            {
                let nq = SymTerm::Int(av / *k);
                let nr = SymTerm::Int(av % *k);
                if model.get(qv) != Some(&nq) || model.get(rv) != Some(&nr) {
                    model.insert(*qv, nq);
                    model.insert(*rv, nr);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
}

fn eval_val_to_term(v: EvalVal) -> SymTerm {
    match v {
        EvalVal::Int(n) => SymTerm::Int(n),
        EvalVal::Float(x) => SymTerm::float(x),
        EvalVal::Bool(b) => SymTerm::Bool(b),
    }
}

/// モデル上で前提が具体値として `false` になるか、目標が具体値として `true` になる場合のみ偽反例と判定する。
fn is_refuted_spurious_model(
    facts: &[SymTerm],
    goal: &SymTerm,
    model: &HashMap<SymVar, SymTerm>,
) -> bool {
    for f in facts {
        if eval_concrete(f, model) == Some(EvalVal::Bool(false)) {
            return true;
        }
    }
    eval_concrete(goal, model) == Some(EvalVal::Bool(true))
}

fn is_confirmed_concrete_cex(
    facts: &[SymTerm],
    goal: &SymTerm,
    model: &HashMap<SymVar, SymTerm>,
) -> bool {
    for f in facts {
        if eval_concrete(f, model) != Some(EvalVal::Bool(true)) {
            return false;
        }
    }
    eval_concrete(goal, model) == Some(EvalVal::Bool(false))
}

fn search_concrete_counterexample(
    facts: &[SymTerm],
    goal: &SymTerm,
    roots: &[SymVar],
    seed_model: &HashMap<SymVar, SymTerm>,
) -> Option<HashMap<SymVar, SymTerm>> {
    if roots.is_empty() || roots.len() > 4 {
        return None;
    }
    let mut cands_per_var: Vec<Vec<i128>> = Vec::with_capacity(roots.len());
    for &rv in roots {
        let iv = infer_interval(facts, &SymTerm::Var(rv));
        let mut pts = Vec::with_capacity(6);
        if let Some(SymTerm::Int(sv)) = seed_model.get(&rv) {
            pts.push(*sv);
        }
        if let Some(lo) = iv.lo {
            pts.push(lo);
            pts.push(lo.saturating_add(1));
        }
        if let Some(hi) = iv.hi {
            pts.push(hi);
            pts.push(hi.saturating_sub(1));
        }
        for base in [0i128, 1, -1, 2, -2] {
            let ok_lo = iv.lo.is_none_or(|l| base >= l);
            let ok_hi = iv.hi.is_none_or(|h| base <= h);
            if ok_lo && ok_hi {
                pts.push(base);
            }
        }
        pts.sort_unstable();
        pts.dedup();
        pts.truncate(5);
        if pts.is_empty() {
            return None;
        }
        cands_per_var.push(pts);
    }

    let mut idxs = vec![0usize; roots.len()];
    for _ in 0..128 {
        let mut trial = seed_model.clone();
        for (i, &rv) in roots.iter().enumerate() {
            trial.insert(rv, SymTerm::Int(cands_per_var[i][idxs[i]]));
        }
        propagate_derived_equalities(facts, &mut trial);
        if is_confirmed_concrete_cex(facts, goal, &trial) {
            return Some(trial);
        }
        let mut carry = true;
        for i in 0..roots.len() {
            if carry {
                idxs[i] += 1;
                if idxs[i] < cands_per_var[i].len() {
                    carry = false;
                } else {
                    idxs[i] = 0;
                }
            }
        }
        if carry {
            break;
        }
    }
    None
}

fn eval_concrete(t: &SymTerm, model: &HashMap<SymVar, SymTerm>) -> Option<EvalVal> {
    match t {
        SymTerm::Int(n) => Some(EvalVal::Int(*n)),
        SymTerm::FloatBits(b) => Some(EvalVal::Float(f64::from_bits(*b))),
        SymTerm::Bool(b) => Some(EvalVal::Bool(*b)),
        SymTerm::Var(v) | SymTerm::FloatVar(v) => match model.get(v)? {
            SymTerm::Int(n) => Some(EvalVal::Int(*n)),
            SymTerm::FloatBits(b) => Some(EvalVal::Float(f64::from_bits(*b))),
            SymTerm::Bool(b) => Some(EvalVal::Bool(*b)),
            _ => None,
        },
        SymTerm::Neg(x) => match eval_concrete(x, model)? {
            EvalVal::Int(n) => n.checked_neg().map(EvalVal::Int),
            EvalVal::Float(f) => Some(EvalVal::Float(-f)),
            EvalVal::Bool(_) => None,
        },
        SymTerm::Not(x) => match eval_concrete(x, model)? {
            EvalVal::Bool(b) => Some(EvalVal::Bool(!b)),
            _ => None,
        },
        SymTerm::Add(a, b) => match (eval_concrete(a, model)?, eval_concrete(b, model)?) {
            (EvalVal::Int(x), EvalVal::Int(y)) => x.checked_add(y).map(EvalVal::Int),
            (EvalVal::Float(x), EvalVal::Float(y)) => Some(EvalVal::Float(x + y)),
            _ => None,
        },
        SymTerm::Sub(a, b) => match (eval_concrete(a, model)?, eval_concrete(b, model)?) {
            (EvalVal::Int(x), EvalVal::Int(y)) => x.checked_sub(y).map(EvalVal::Int),
            (EvalVal::Float(x), EvalVal::Float(y)) => Some(EvalVal::Float(x - y)),
            _ => None,
        },
        SymTerm::Mul(a, b) => match (eval_concrete(a, model)?, eval_concrete(b, model)?) {
            (EvalVal::Int(x), EvalVal::Int(y)) => x.checked_mul(y).map(EvalVal::Int),
            (EvalVal::Float(x), EvalVal::Float(y)) => Some(EvalVal::Float(x * y)),
            _ => None,
        },
        SymTerm::App(name, args) if args.len() == 2 => match name.as_str() {
            "$div" => match (
                eval_concrete(&args[0], model)?,
                eval_concrete(&args[1], model)?,
            ) {
                (EvalVal::Int(x), EvalVal::Int(y)) if y != 0 => x.checked_div(y).map(EvalVal::Int),
                _ => None,
            },
            "$rem" => match (
                eval_concrete(&args[0], model)?,
                eval_concrete(&args[1], model)?,
            ) {
                (EvalVal::Int(x), EvalVal::Int(y)) if y != 0 => x.checked_rem(y).map(EvalVal::Int),
                _ => None,
            },
            "$pow" => match (
                eval_concrete(&args[0], model)?,
                eval_concrete(&args[1], model)?,
            ) {
                (EvalVal::Int(x), EvalVal::Int(y)) if y >= 0 => u32::try_from(y)
                    .ok()
                    .and_then(|e| x.checked_pow(e))
                    .map(EvalVal::Int),
                _ => None,
            },
            _ => None,
        },
        SymTerm::Cmp(op, a, b) => match (eval_concrete(a, model)?, eval_concrete(b, model)?) {
            (EvalVal::Int(x), EvalVal::Int(y)) => Some(EvalVal::Bool(match op {
                CmpOp::Eq => x == y,
                CmpOp::Ne => x != y,
                CmpOp::Lt => x < y,
                CmpOp::Le => x <= y,
                CmpOp::Gt => x > y,
                CmpOp::Ge => x >= y,
            })),
            (EvalVal::Float(x), EvalVal::Float(y)) => Some(EvalVal::Bool(match op {
                CmpOp::Eq => x == y,
                CmpOp::Ne => x != y,
                CmpOp::Lt => x < y,
                CmpOp::Le => x <= y,
                CmpOp::Gt => x > y,
                CmpOp::Ge => x >= y,
            })),
            (EvalVal::Bool(x), EvalVal::Bool(y)) => match op {
                CmpOp::Eq => Some(EvalVal::Bool(x == y)),
                CmpOp::Ne => Some(EvalVal::Bool(x != y)),
                _ => None,
            },
            _ => None,
        },
        SymTerm::And(a, b) => {
            let lhs = eval_concrete(a, model);
            let rhs = eval_concrete(b, model);
            if lhs == Some(EvalVal::Bool(false)) || rhs == Some(EvalVal::Bool(false)) {
                Some(EvalVal::Bool(false))
            } else if lhs == Some(EvalVal::Bool(true)) && rhs == Some(EvalVal::Bool(true)) {
                Some(EvalVal::Bool(true))
            } else {
                None
            }
        }
        SymTerm::Or(a, b) => {
            let lhs = eval_concrete(a, model);
            let rhs = eval_concrete(b, model);
            if lhs == Some(EvalVal::Bool(true)) || rhs == Some(EvalVal::Bool(true)) {
                Some(EvalVal::Bool(true))
            } else if lhs == Some(EvalVal::Bool(false)) && rhs == Some(EvalVal::Bool(false)) {
                Some(EvalVal::Bool(false))
            } else {
                None
            }
        }
        SymTerm::Str(_)
        | SymTerm::Len(_)
        | SymTerm::VariantTag(_)
        | SymTerm::Field(_, _)
        | SymTerm::App(_, _)
        | SymTerm::Opaque(_) => None,
    }
}
