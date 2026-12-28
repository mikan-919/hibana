//! `match` パターン行列の特化・展開操作と決定木葉キャスト補助。

use crate::refine::{cast_block_rep, cast_expr_rep};
use crate::smt::SymTerm;
use crate::ty::{Ty, join_int_rep};
use hibana_core::{Block, Expr, ExprKind, LocalId, PhysicalRep};
use hibana_hir::{HirExpr, HirLocalId, HirPat, HirPatKind};
use hibana_span::Span;

#[derive(Clone)]
pub(crate) struct Occ {
    pub local_id: LocalId,
    pub ty: Ty,
    pub rep: PhysicalRep,
    pub sym: SymTerm,
}

#[derive(Clone)]
pub(crate) struct MatrixRow<'p> {
    pub pats: Vec<&'p HirPat>,
    pub binds: Vec<(HirLocalId, String, Occ)>,
    pub body: &'p HirExpr,
    pub arm_span: Span,
}

static DUMMY_WILDCARD: HirPat = HirPat {
    kind: HirPatKind::Wildcard,
    span: Span {
        source: hibana_span::SourceId(0),
        start: hibana_span::Pos {
            line: 0,
            column: 0,
            offset: 0,
        },
        end: hibana_span::Pos {
            line: 0,
            column: 0,
            offset: 0,
        },
    },
};

pub(crate) fn specialize_struct_rows<'p>(
    rows: &[Vec<&'p HirPat>],
    arity: usize,
) -> Vec<Vec<&'p HirPat>> {
    let mut out = Vec::new();
    for r in rows {
        match &r[0].kind {
            HirPatKind::Struct { fields, .. } => {
                let mut nr: Vec<&'p HirPat> = fields.iter().collect();
                nr.extend_from_slice(&r[1..]);
                out.push(nr);
            }
            HirPatKind::Wildcard | HirPatKind::Bind(..) => {
                let mut nr = vec![&DUMMY_WILDCARD; arity];
                nr.extend_from_slice(&r[1..]);
                out.push(nr);
            }
            _ => {}
        }
    }
    out
}

pub(crate) fn specialize_variant_rows<'p>(
    rows: &[Vec<&'p HirPat>],
    v_idx: usize,
    arity: usize,
) -> Vec<Vec<&'p HirPat>> {
    let mut out = Vec::new();
    for r in rows {
        match &r[0].kind {
            HirPatKind::Variant {
                variant_index,
                fields,
                ..
            } if *variant_index == v_idx => {
                let mut nr: Vec<&'p HirPat> = fields.iter().collect();
                nr.extend_from_slice(&r[1..]);
                out.push(nr);
            }
            HirPatKind::Wildcard | HirPatKind::Bind(..) => {
                let mut nr = vec![&DUMMY_WILDCARD; arity];
                nr.extend_from_slice(&r[1..]);
                out.push(nr);
            }
            _ => {}
        }
    }
    out
}

pub(crate) fn specialize_bool_rows<'p>(
    rows: &[Vec<&'p HirPat>],
    val: bool,
) -> Vec<Vec<&'p HirPat>> {
    let mut out = Vec::new();
    for r in rows {
        match &r[0].kind {
            HirPatKind::Bool(b) if *b == val => out.push(r[1..].to_vec()),
            HirPatKind::Wildcard | HirPatKind::Bind(..) => out.push(r[1..].to_vec()),
            _ => {}
        }
    }
    out
}

pub(crate) fn specialize_int_rows<'p>(rows: &[Vec<&'p HirPat>], val: i64) -> Vec<Vec<&'p HirPat>> {
    let mut out = Vec::new();
    for r in rows {
        match &r[0].kind {
            HirPatKind::Int(n) if *n == val => out.push(r[1..].to_vec()),
            HirPatKind::Wildcard | HirPatKind::Bind(..) => out.push(r[1..].to_vec()),
            _ => {}
        }
    }
    out
}

pub(crate) fn specialize_str_rows<'p>(rows: &[Vec<&'p HirPat>], val: &str) -> Vec<Vec<&'p HirPat>> {
    let mut out = Vec::new();
    for r in rows {
        match &r[0].kind {
            HirPatKind::Str(s) if s == val => out.push(r[1..].to_vec()),
            HirPatKind::Wildcard | HirPatKind::Bind(..) => out.push(r[1..].to_vec()),
            _ => {}
        }
    }
    out
}

pub(crate) fn default_rows<'p>(rows: &[Vec<&'p HirPat>]) -> Vec<Vec<&'p HirPat>> {
    rows.iter()
        .filter(|r| matches!(r[0].kind, HirPatKind::Wildcard | HirPatKind::Bind(..)))
        .map(|r| r[1..].to_vec())
        .collect()
}

pub(crate) fn splice_vec<T: Clone>(orig: &[T], col: usize, inserted: &[T]) -> Vec<T> {
    let mut out = Vec::with_capacity(orig.len() - 1 + inserted.len());
    out.extend_from_slice(&orig[..col]);
    out.extend_from_slice(inserted);
    out.extend_from_slice(&orig[col + 1..]);
    out
}

pub(crate) fn remove_vec_at<T: Clone>(orig: &[T], col: usize) -> Vec<T> {
    splice_vec(orig, col, &[])
}

pub(crate) fn expand_matrix_struct<'p>(
    rows: &[MatrixRow<'p>],
    col: usize,
    piv: &Occ,
    arity: usize,
) -> Vec<MatrixRow<'p>> {
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let mut binds = r.binds.clone();
        let sub_pats: Vec<&'p HirPat> = match &r.pats[col].kind {
            HirPatKind::Struct { fields, .. } => fields.iter().collect(),
            HirPatKind::Bind(hid, name) => {
                binds.push((*hid, name.clone(), piv.clone()));
                vec![&DUMMY_WILDCARD; arity]
            }
            HirPatKind::Wildcard => vec![&DUMMY_WILDCARD; arity],
            _ => continue,
        };
        out.push(MatrixRow {
            pats: splice_vec(&r.pats, col, &sub_pats),
            binds,
            body: r.body,
            arm_span: r.arm_span,
        });
    }
    out
}

pub(crate) fn expand_matrix_variant<'p>(
    rows: &[MatrixRow<'p>],
    col: usize,
    piv: &Occ,
    v_idx: usize,
    arity: usize,
) -> Vec<MatrixRow<'p>> {
    let mut out = Vec::new();
    for r in rows {
        let mut binds = r.binds.clone();
        let sub_pats: Vec<&'p HirPat> = match &r.pats[col].kind {
            HirPatKind::Variant {
                variant_index,
                fields,
                ..
            } if *variant_index == v_idx => fields.iter().collect(),
            HirPatKind::Bind(hid, name) => {
                binds.push((*hid, name.clone(), piv.clone()));
                vec![&DUMMY_WILDCARD; arity]
            }
            HirPatKind::Wildcard => vec![&DUMMY_WILDCARD; arity],
            _ => continue,
        };
        out.push(MatrixRow {
            pats: splice_vec(&r.pats, col, &sub_pats),
            binds,
            body: r.body,
            arm_span: r.arm_span,
        });
    }
    out
}

pub(crate) fn expand_matrix_int_eq<'p>(
    rows: &[MatrixRow<'p>],
    col: usize,
    piv: &Occ,
    val: i64,
) -> Vec<MatrixRow<'p>> {
    let mut out = Vec::new();
    for r in rows {
        let mut binds = r.binds.clone();
        match &r.pats[col].kind {
            HirPatKind::Int(n) if *n == val => {}
            HirPatKind::Bind(hid, name) => binds.push((*hid, name.clone(), piv.clone())),
            HirPatKind::Wildcard => {}
            _ => continue,
        }
        out.push(MatrixRow {
            pats: remove_vec_at(&r.pats, col),
            binds,
            body: r.body,
            arm_span: r.arm_span,
        });
    }
    out
}

pub(crate) fn expand_matrix_int_ne<'p>(
    rows: &[MatrixRow<'p>],
    col: usize,
    val: i64,
) -> Vec<MatrixRow<'p>> {
    rows.iter()
        .filter(|r| !matches!(r.pats[col].kind, HirPatKind::Int(n) if n == val))
        .cloned()
        .collect()
}

pub(crate) fn expand_matrix_bool<'p>(
    rows: &[MatrixRow<'p>],
    col: usize,
    piv: &Occ,
    val: bool,
) -> Vec<MatrixRow<'p>> {
    let mut out = Vec::new();
    for r in rows {
        let mut binds = r.binds.clone();
        match &r.pats[col].kind {
            HirPatKind::Bool(b) if *b == val => {}
            HirPatKind::Bind(hid, name) => binds.push((*hid, name.clone(), piv.clone())),
            HirPatKind::Wildcard => {}
            _ => continue,
        }
        out.push(MatrixRow {
            pats: remove_vec_at(&r.pats, col),
            binds,
            body: r.body,
            arm_span: r.arm_span,
        });
    }
    out
}

pub(crate) fn expand_matrix_str_eq<'p>(
    rows: &[MatrixRow<'p>],
    col: usize,
    piv: &Occ,
    val: &str,
) -> Vec<MatrixRow<'p>> {
    let mut out = Vec::new();
    for r in rows {
        let mut binds = r.binds.clone();
        match &r.pats[col].kind {
            HirPatKind::Str(s) if s == val => {}
            HirPatKind::Bind(hid, name) => binds.push((*hid, name.clone(), piv.clone())),
            HirPatKind::Wildcard => {}
            _ => continue,
        }
        out.push(MatrixRow {
            pats: remove_vec_at(&r.pats, col),
            binds,
            body: r.body,
            arm_span: r.arm_span,
        });
    }
    out
}

pub(crate) fn expand_matrix_str_ne<'p>(
    rows: &[MatrixRow<'p>],
    col: usize,
    val: &str,
) -> Vec<MatrixRow<'p>> {
    rows.iter()
        .filter(|r| !matches!(&r.pats[col].kind, HirPatKind::Str(s) if s == val))
        .cloned()
        .collect()
}

pub(crate) fn join_rep(a: &PhysicalRep, b: &PhysicalRep) -> PhysicalRep {
    if *a == PhysicalRep::Never {
        return b.clone();
    }
    if *b == PhysicalRep::Never {
        return a.clone();
    }
    if let (PhysicalRep::Int(ra), PhysicalRep::Int(rb)) = (a, b) {
        return PhysicalRep::Int(join_int_rep(*ra, *rb));
    }
    a.clone()
}

pub(crate) fn join_leaf_types(leaves: &[(Ty, PhysicalRep)]) -> (Ty, PhysicalRep) {
    let mut acc_ty = Ty::Never;
    let mut acc_rep = PhysicalRep::Never;
    for (t, r) in leaves {
        if *t == Ty::Never {
            continue;
        }
        if acc_ty == Ty::Never {
            acc_ty = t.unrefine().clone();
            acc_rep = r.clone();
        } else {
            acc_rep = join_rep(&acc_rep, r);
        }
    }
    if acc_ty == Ty::Never {
        (Ty::Never, PhysicalRep::Never)
    } else {
        (acc_ty, acc_rep)
    }
}

pub(crate) fn cast_tree_leaves(expr: Expr, target_rep: &PhysicalRep, span: Span) -> Expr {
    if expr.rep == PhysicalRep::Never {
        return expr;
    }
    match expr.kind {
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            let tb = cast_tree_block(then_branch, target_rep, span);
            let eb = else_branch.map(|b| cast_tree_block(b, target_rep, span));
            Expr::new(
                ExprKind::If {
                    cond,
                    then_branch: tb,
                    else_branch: eb,
                },
                target_rep.clone(),
                expr.span,
            )
        }
        ExprKind::SwitchTag {
            scrutinee,
            enum_id,
            arms,
            default,
        } => {
            let new_arms = arms
                .into_iter()
                .map(|mut a| {
                    a.body = cast_tree_block(a.body, target_rep, span);
                    a
                })
                .collect();
            let new_def = default.map(|d| cast_tree_block(d, target_rep, span));
            Expr::new(
                ExprKind::SwitchTag {
                    scrutinee,
                    enum_id,
                    arms: new_arms,
                    default: new_def,
                },
                target_rep.clone(),
                expr.span,
            )
        }
        ExprKind::Block(mut b) => {
            if let Some(tail) = b.tail.take() {
                b.tail = Some(Box::new(cast_tree_leaves(*tail, target_rep, span)));
            }
            b.rep = target_rep.clone();
            Expr::new(ExprKind::Block(b), target_rep.clone(), expr.span)
        }
        _ => {
            if &expr.rep == target_rep {
                expr
            } else {
                cast_expr_rep(expr, target_rep, span)
            }
        }
    }
}

fn cast_tree_block(mut b: Block, target_rep: &PhysicalRep, span: Span) -> Block {
    if b.rep == PhysicalRep::Never {
        return b;
    }
    if let Some(tail) = b.tail.take() {
        b.tail = Some(Box::new(cast_tree_leaves(*tail, target_rep, span)));
        b.rep = target_rep.clone();
        b
    } else if &b.rep == target_rep {
        b
    } else {
        cast_block_rep(b, target_rep, span)
    }
}
