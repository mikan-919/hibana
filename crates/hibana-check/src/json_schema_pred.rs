//! `std::json::schema` 向けの細分化述語抽出（有限リテラル `enum`/`const`・浮動小数点区間・構造体横断条件文字列）。

use crate::smt::SymTerm;
use hibana_core::CmpOp;

pub(crate) fn format_sym_pred(term: &SymTerm, self_var: &SymTerm) -> String {
    match term {
        SymTerm::Int(n) => n.to_string(),
        SymTerm::FloatBits(b) => format!("{}", f64::from_bits(*b)),
        SymTerm::Bool(b) => b.to_string(),
        SymTerm::Str(s) => format!("'{s}'"),
        t if t == self_var => "self".into(),
        SymTerm::Var(v) | SymTerm::FloatVar(v) => format!("v{}", v.0),
        SymTerm::Opaque(id) => format!("opaque_{id}"),
        SymTerm::VariantTag(inner) => format!("{}.tag()", format_sym_pred(inner, self_var)),
        SymTerm::Field(inner, fname) => format!("{}.{fname}", format_sym_pred(inner, self_var)),
        SymTerm::Len(inner) => format!("len({})", format_sym_pred(inner, self_var)),
        SymTerm::Neg(x) => format!("-{}", format_sym_pred(x, self_var)),
        SymTerm::Not(x) => format!("!({})", format_sym_pred(x, self_var)),
        SymTerm::Add(a, b) => format!(
            "({} + {})",
            format_sym_pred(a, self_var),
            format_sym_pred(b, self_var)
        ),
        SymTerm::Sub(a, b) => format!(
            "({} - {})",
            format_sym_pred(a, self_var),
            format_sym_pred(b, self_var)
        ),
        SymTerm::Mul(a, b) => format!(
            "({} * {})",
            format_sym_pred(a, self_var),
            format_sym_pred(b, self_var)
        ),
        SymTerm::And(a, b) => format!(
            "{} && {}",
            format_sym_pred(a, self_var),
            format_sym_pred(b, self_var)
        ),
        SymTerm::Or(a, b) => format!(
            "({} || {})",
            format_sym_pred(a, self_var),
            format_sym_pred(b, self_var)
        ),
        SymTerm::Cmp(op, a, b) => {
            let op_s = match op {
                CmpOp::Eq => "==",
                CmpOp::Ne => "!=",
                CmpOp::Lt => "<",
                CmpOp::Le => "<=",
                CmpOp::Gt => ">",
                CmpOp::Ge => ">=",
            };
            format!(
                "{} {op_s} {}",
                format_sym_pred(a, self_var),
                format_sym_pred(b, self_var)
            )
        }
        SymTerm::App(name, args) => {
            let ps: Vec<String> = args.iter().map(|a| format_sym_pred(a, self_var)).collect();
            format!("{name}({})", ps.join(", "))
        }
    }
}

pub(crate) fn extract_finite_int_domain(facts: &[SymTerm], target: &SymTerm) -> Option<Vec<i64>> {
    let mut allowed: Option<Vec<i64>> = None;
    for f in facts {
        let mut set = Vec::new();
        if collect_int_or_lits(f, target, &mut set) && !set.is_empty() {
            allowed = Some(match allowed {
                None => set,
                Some(prev) => prev.into_iter().filter(|x| set.contains(x)).collect(),
            });
        }
    }
    allowed.filter(|v| !v.is_empty())
}

fn collect_int_or_lits(term: &SymTerm, target: &SymTerm, out: &mut Vec<i64>) -> bool {
    match term {
        SymTerm::Or(a, b) => {
            collect_int_or_lits(a, target, out) && collect_int_or_lits(b, target, out)
        }
        SymTerm::Cmp(CmpOp::Eq, a, b) => {
            let n_opt = if a.as_ref() == target {
                match b.as_ref() {
                    SymTerm::Int(n) => i64::try_from(*n).ok(),
                    _ => None,
                }
            } else if b.as_ref() == target {
                match a.as_ref() {
                    SymTerm::Int(n) => i64::try_from(*n).ok(),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(n) = n_opt {
                if !out.contains(&n) {
                    out.push(n);
                }
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

pub(crate) fn extract_finite_str_domain(
    facts: &[SymTerm],
    target: &SymTerm,
) -> Option<Vec<String>> {
    let mut allowed: Option<Vec<String>> = None;
    for f in facts {
        let mut set = Vec::new();
        if collect_str_or_lits(f, target, &mut set) && !set.is_empty() {
            allowed = Some(match allowed {
                None => set,
                Some(prev) => prev.into_iter().filter(|x| set.contains(x)).collect(),
            });
        }
    }
    allowed.filter(|v| !v.is_empty())
}

fn collect_str_or_lits(term: &SymTerm, target: &SymTerm, out: &mut Vec<String>) -> bool {
    match term {
        SymTerm::Or(a, b) => {
            collect_str_or_lits(a, target, out) && collect_str_or_lits(b, target, out)
        }
        SymTerm::Cmp(CmpOp::Eq, a, b) => {
            let s_opt = if a.as_ref() == target {
                match b.as_ref() {
                    SymTerm::Str(s) => Some(s.to_string()),
                    _ => None,
                }
            } else if b.as_ref() == target {
                match a.as_ref() {
                    SymTerm::Str(s) => Some(s.to_string()),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(s) = s_opt {
                if !out.contains(&s) {
                    out.push(s);
                }
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

#[derive(Default)]
pub(crate) struct FloatBounds {
    pub const_val: Option<f64>,
    pub lower: Option<(f64, bool)>,
    pub upper: Option<(f64, bool)>,
}

pub(crate) fn extract_float_bounds(facts: &[SymTerm], target: &SymTerm) -> FloatBounds {
    let mut b = FloatBounds::default();
    for f in facts {
        collect_float_fact(f, target, &mut b);
    }
    b
}

fn collect_float_fact(term: &SymTerm, target: &SymTerm, out: &mut FloatBounds) {
    match term {
        SymTerm::And(a, b) => {
            collect_float_fact(a, target, out);
            collect_float_fact(b, target, out);
        }
        SymTerm::Cmp(op, a, b) => {
            let as_f = |t: &SymTerm| -> Option<f64> {
                match t {
                    SymTerm::FloatBits(bits) => Some(f64::from_bits(*bits)),
                    SymTerm::Int(n) => Some(*n as f64),
                    _ => None,
                }
            };
            if a.as_ref() == target
                && let Some(v) = as_f(b)
                && v.is_finite()
            {
                match op {
                    CmpOp::Eq => out.const_val = Some(v),
                    CmpOp::Le => update_upper(&mut out.upper, v, false),
                    CmpOp::Lt => update_upper(&mut out.upper, v, true),
                    CmpOp::Ge => update_lower(&mut out.lower, v, false),
                    CmpOp::Gt => update_lower(&mut out.lower, v, true),
                    CmpOp::Ne => {}
                }
            } else if b.as_ref() == target
                && let Some(v) = as_f(a)
                && v.is_finite()
            {
                match op {
                    CmpOp::Eq => out.const_val = Some(v),
                    CmpOp::Le => update_lower(&mut out.lower, v, false),
                    CmpOp::Lt => update_lower(&mut out.lower, v, true),
                    CmpOp::Ge => update_upper(&mut out.upper, v, false),
                    CmpOp::Gt => update_upper(&mut out.upper, v, true),
                    CmpOp::Ne => {}
                }
            }
        }
        _ => {}
    }
}

fn update_lower(slot: &mut Option<(f64, bool)>, val: f64, strict: bool) {
    match slot {
        None => *slot = Some((val, strict)),
        Some((cur, cur_s)) => {
            if val > *cur || (val == *cur && strict && !*cur_s) {
                *slot = Some((val, strict));
            }
        }
    }
}

fn update_upper(slot: &mut Option<(f64, bool)>, val: f64, strict: bool) {
    match slot {
        None => *slot = Some((val, strict)),
        Some((cur, cur_s)) => {
            if val < *cur || (val == *cur && strict && !*cur_s) {
                *slot = Some((val, strict));
            }
        }
    }
}

pub(crate) fn refinement_mentions_field(ty: &crate::ty::Ty) -> bool {
    match ty {
        crate::ty::Ty::Refine { base, binder, pred } => {
            term_mentions_field_of(pred, &SymTerm::Var(*binder)) || refinement_mentions_field(base)
        }
        _ => false,
    }
}

fn term_mentions_field_of(term: &SymTerm, target: &SymTerm) -> bool {
    match term {
        SymTerm::Field(inner, _) => {
            inner.as_ref() == target || term_mentions_field_of(inner, target)
        }
        SymTerm::VariantTag(x) | SymTerm::Len(x) | SymTerm::Neg(x) | SymTerm::Not(x) => {
            term_mentions_field_of(x, target)
        }
        SymTerm::Add(a, b)
        | SymTerm::Sub(a, b)
        | SymTerm::Mul(a, b)
        | SymTerm::And(a, b)
        | SymTerm::Or(a, b)
        | SymTerm::Cmp(_, a, b) => {
            term_mentions_field_of(a, target) || term_mentions_field_of(b, target)
        }
        SymTerm::App(_, args) => args.iter().any(|a| term_mentions_field_of(a, target)),
        _ => false,
    }
}
