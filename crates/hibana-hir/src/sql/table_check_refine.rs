//! SQL 複数列テーブル `CHECK (...)` 制約から構造体横断細分化型・`INSERT` 依存引数細分化型への変換。

use super::ast::{SqlBaseType, SqlBinOp, SqlExpr, SqlExprKind, SqlUnaryOp};
use super::check_refine::{convert_sql_const_expr, safe_binder_name};
use super::schema::{ColumnSchema, TableSchema, collect_mentioned_cols};
use hibana_span::Span;
use hibana_syntax::lexer::SyntaxContext;
use hibana_syntax::{BinaryOp, Expr, ExprKind, TypeExpr, TypeExprKind, UnaryOp};

enum MultiColTarget {
    StructField { binder: String, field: String },
    Expr(Expr),
}

/// テーブルの複数列 `CHECK (...)` 制約（参照列すべてが `NOT NULL` のもの）を
/// `StructName[__r -> P(__r)]` の構造体横断細分化型へ変換する。変換可能な制約がなければ `None` を返す。
pub(crate) fn table_multi_col_refined_type_expr(
    tbl: &TableSchema,
    base_struct_ty: TypeExpr,
    ctx: SyntaxContext,
) -> Option<TypeExpr> {
    if tbl.table_checks.is_empty() {
        return None;
    }
    let binder = "__r".to_string();
    let map_col = |cname: &str, _sp: Span| -> Option<(SqlBaseType, MultiColTarget)> {
        let col = tbl.find_col(cname)?;
        if !col.not_null {
            return None;
        }
        Some((
            col.base_ty,
            MultiColTarget::StructField {
                binder: binder.clone(),
                field: col.name.clone(),
            },
        ))
    };
    let mut combined: Option<Expr> = None;
    for (tchk, _) in &tbl.table_checks {
        if let Some(p) = convert_multi_pred(tchk, &map_col, ctx) {
            combined = Some(conjoin_expr_opt(combined, p));
        }
    }
    let pred = combined?;
    let sp = tbl.span.merge(pred.span);
    Some(TypeExpr {
        kind: TypeExprKind::Refine {
            base: Box::new(base_struct_ty),
            binder,
            binder_ctx: ctx,
            pred: Box::new(pred),
        },
        span: sp,
    })
}

/// `INSERT INTO tbl (...) VALUES (...)` の 1 行において、複数列 `table_checks` を
/// 末尾側の非 NULL バインド引数に対する依存細分化述語（例: `end_day: int[end_day -> start_day <= end_day]`）へ変換する。
pub(crate) fn extract_insert_multi_col_param_preds(
    tbl: &TableSchema,
    target_cols: &[&ColumnSchema],
    row_vals: &[SqlExpr],
    bind_to_param: &[usize],
    param_names_and_nullable: &[(String, bool)],
    ctx: SyntaxContext,
) -> Vec<(usize, Expr)> {
    if tbl.table_checks.is_empty() || target_cols.len() != row_vals.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (tchk, _) in &tbl.table_checks {
        let mut max_pidx: Option<usize> = None;
        let mut ok = true;
        let mut mentioned = Vec::new();
        collect_mentioned_cols(tchk, &mut mentioned);
        if mentioned.len() < 2 {
            continue;
        }
        for mcol in &mentioned {
            let Some(pos) = target_cols
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(mcol))
            else {
                ok = false;
                break;
            };
            if !target_cols[pos].not_null {
                ok = false;
                break;
            }
            if let SqlExprKind::Bind(bidx) = row_vals[pos].kind {
                let pidx = bind_to_param[bidx];
                if param_names_and_nullable[pidx].1 {
                    ok = false;
                    break;
                }
                max_pidx = Some(max_pidx.map_or(pidx, |prev| prev.max(pidx)));
            }
        }
        let Some(anchor_pidx) = max_pidx else {
            continue;
        };
        if !ok {
            continue;
        }
        let anchor_binder = safe_binder_name(&param_names_and_nullable[anchor_pidx].0);
        let map_col = |cname: &str, sp: Span| -> Option<(SqlBaseType, MultiColTarget)> {
            let pos = target_cols
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(cname))?;
            let col = target_cols[pos];
            if !col.not_null {
                return None;
            }
            let vexpr = &row_vals[pos];
            match &vexpr.kind {
                SqlExprKind::Bind(bidx) => {
                    let pidx = bind_to_param[*bidx];
                    if param_names_and_nullable[pidx].1 {
                        return None;
                    }
                    let vname = if pidx == anchor_pidx {
                        anchor_binder.clone()
                    } else {
                        param_names_and_nullable[pidx].0.clone()
                    };
                    Some((
                        col.base_ty,
                        MultiColTarget::Expr(Expr {
                            kind: ExprKind::Path(vec![vname], ctx),
                            span: sp,
                        }),
                    ))
                }
                _ => {
                    let lit = convert_sql_const_expr(vexpr, col.base_ty, ctx)?;
                    Some((col.base_ty, MultiColTarget::Expr(lit)))
                }
            }
        };
        if let Some(pred) = convert_multi_pred(tchk, &map_col, ctx) {
            out.push((anchor_pidx, pred));
        }
    }
    out
}

/// 既存の非 NULL `TypeExpr` に、同じ `param_name`（`safe_binder_name`）を束縛変数とする細分化述語を追加合成する。
pub(crate) fn append_param_refinement(
    ty: TypeExpr,
    param_name: &str,
    extra_pred: Expr,
    ctx: SyntaxContext,
) -> TypeExpr {
    let sp = ty.span.merge(extra_pred.span);
    let target_binder = safe_binder_name(param_name);
    match ty.kind {
        TypeExprKind::Refine {
            base,
            binder,
            binder_ctx,
            pred,
        } if binder == target_binder => TypeExpr {
            kind: TypeExprKind::Refine {
                base,
                binder,
                binder_ctx,
                pred: Box::new(Expr {
                    kind: ExprKind::Binary {
                        op: BinaryOp::And,
                        lhs: pred,
                        rhs: Box::new(extra_pred),
                    },
                    span: sp,
                }),
            },
            span: sp,
        },
        other_kind => TypeExpr {
            kind: TypeExprKind::Refine {
                base: Box::new(TypeExpr {
                    kind: other_kind,
                    span: ty.span,
                }),
                binder: target_binder,
                binder_ctx: ctx,
                pred: Box::new(extra_pred),
            },
            span: sp,
        },
    }
}

fn conjoin_expr_opt(prev: Option<Expr>, next: Expr) -> Expr {
    match prev {
        None => next,
        Some(a) => {
            let sp = a.span.merge(next.span);
            Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::And,
                    lhs: Box::new(a),
                    rhs: Box::new(next),
                },
                span: sp,
            }
        }
    }
}

fn convert_multi_pred<F>(expr: &SqlExpr, map_col: &F, ctx: SyntaxContext) -> Option<Expr>
where
    F: Fn(&str, Span) -> Option<(SqlBaseType, MultiColTarget)>,
{
    match &expr.kind {
        SqlExprKind::Bool(b) => Some(Expr {
            kind: ExprKind::Bool(*b),
            span: expr.span,
        }),
        SqlExprKind::Unary {
            op: SqlUnaryOp::Not,
            expr: inner,
        } => {
            let p = convert_multi_pred(inner, map_col, ctx)?;
            Some(Expr {
                kind: ExprKind::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(p),
                },
                span: expr.span,
            })
        }
        SqlExprKind::Binary {
            op: SqlBinOp::And,
            lhs,
            rhs,
        } => {
            let a = convert_multi_pred(lhs, map_col, ctx)?;
            let b = convert_multi_pred(rhs, map_col, ctx)?;
            Some(Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::And,
                    lhs: Box::new(a),
                    rhs: Box::new(b),
                },
                span: expr.span,
            })
        }
        SqlExprKind::Binary {
            op: SqlBinOp::Or,
            lhs,
            rhs,
        } => {
            let a = convert_multi_pred(lhs, map_col, ctx)?;
            let b = convert_multi_pred(rhs, map_col, ctx)?;
            Some(Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::Or,
                    lhs: Box::new(a),
                    rhs: Box::new(b),
                },
                span: expr.span,
            })
        }
        SqlExprKind::Binary { op, lhs, rhs } => {
            let hop = match op {
                SqlBinOp::Eq => BinaryOp::Eq,
                SqlBinOp::Ne => BinaryOp::Ne,
                SqlBinOp::Lt => BinaryOp::Lt,
                SqlBinOp::Le => BinaryOp::Le,
                SqlBinOp::Gt => BinaryOp::Gt,
                SqlBinOp::Ge => BinaryOp::Ge,
                _ => return None,
            };
            let hint = infer_multi_hint(lhs, map_col).or_else(|| infer_multi_hint(rhs, map_col));
            let a = convert_multi_term(lhs, map_col, hint, ctx)?;
            let b = convert_multi_term(rhs, map_col, hint, ctx)?;
            Some(Expr {
                kind: ExprKind::Binary {
                    op: hop,
                    lhs: Box::new(a),
                    rhs: Box::new(b),
                },
                span: expr.span,
            })
        }
        SqlExprKind::Between {
            expr: target,
            low,
            high,
            negated,
        } => {
            let hint = infer_multi_hint(target, map_col);
            let t1 = convert_multi_term(target, map_col, hint, ctx)?;
            let t2 = t1.clone();
            let lo = convert_multi_term(low, map_col, hint, ctx)?;
            let hi = convert_multi_term(high, map_col, hint, ctx)?;
            let both = Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::And,
                    lhs: Box::new(Expr {
                        kind: ExprKind::Binary {
                            op: BinaryOp::Ge,
                            lhs: Box::new(t1),
                            rhs: Box::new(lo),
                        },
                        span: expr.span,
                    }),
                    rhs: Box::new(Expr {
                        kind: ExprKind::Binary {
                            op: BinaryOp::Le,
                            lhs: Box::new(t2),
                            rhs: Box::new(hi),
                        },
                        span: expr.span,
                    }),
                },
                span: expr.span,
            };
            Some(if *negated {
                Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(both),
                    },
                    span: expr.span,
                }
            } else {
                both
            })
        }
        SqlExprKind::InList {
            expr: target,
            list,
            negated,
        } => {
            let hint = infer_multi_hint(target, map_col);
            let t_expr = convert_multi_term(target, map_col, hint, ctx)?;
            let mut acc: Option<Expr> = None;
            for item in list {
                let item_expr = convert_multi_term(item, map_col, hint, ctx)?;
                let cmp = Expr {
                    kind: ExprKind::Binary {
                        op: if *negated { BinaryOp::Ne } else { BinaryOp::Eq },
                        lhs: Box::new(t_expr.clone()),
                        rhs: Box::new(item_expr),
                    },
                    span: item.span,
                };
                acc = Some(match acc {
                    None => cmp,
                    Some(prev) => Expr {
                        kind: ExprKind::Binary {
                            op: if *negated {
                                BinaryOp::And
                            } else {
                                BinaryOp::Or
                            },
                            lhs: Box::new(prev),
                            rhs: Box::new(cmp),
                        },
                        span: expr.span,
                    },
                });
            }
            acc
        }
        _ => None,
    }
}

fn infer_multi_hint<F>(expr: &SqlExpr, map_col: &F) -> Option<SqlBaseType>
where
    F: Fn(&str, Span) -> Option<(SqlBaseType, MultiColTarget)>,
{
    match &expr.kind {
        SqlExprKind::Col { name, .. } => map_col(name, expr.span).map(|(bt, _)| bt),
        SqlExprKind::Float(_) => Some(SqlBaseType::Float),
        SqlExprKind::Str(_) => Some(SqlBaseType::Text),
        SqlExprKind::Bool(_) => Some(SqlBaseType::Bool),
        SqlExprKind::Call { name, .. }
            if matches!(
                name.to_ascii_uppercase().as_str(),
                "LENGTH" | "CHAR_LENGTH" | "CHARACTER_LENGTH" | "OCTET_LENGTH"
            ) =>
        {
            Some(SqlBaseType::Int)
        }
        SqlExprKind::Unary { expr: inner, .. } => infer_multi_hint(inner, map_col),
        SqlExprKind::Binary { lhs, rhs, .. } => {
            let lh = infer_multi_hint(lhs, map_col);
            let rh = infer_multi_hint(rhs, map_col);
            if lh == Some(SqlBaseType::Float) || rh == Some(SqlBaseType::Float) {
                Some(SqlBaseType::Float)
            } else {
                lh.or(rh)
            }
        }
        _ => None,
    }
}

fn convert_multi_term<F>(
    expr: &SqlExpr,
    map_col: &F,
    hint: Option<SqlBaseType>,
    ctx: SyntaxContext,
) -> Option<Expr>
where
    F: Fn(&str, Span) -> Option<(SqlBaseType, MultiColTarget)>,
{
    match &expr.kind {
        SqlExprKind::Col { name, .. } => {
            let (_, target) = map_col(name, expr.span)?;
            match target {
                MultiColTarget::StructField { binder, field } => Some(Expr {
                    kind: ExprKind::Field {
                        base: Box::new(Expr {
                            kind: ExprKind::Path(vec![binder], ctx),
                            span: expr.span,
                        }),
                        field,
                    },
                    span: expr.span,
                }),
                MultiColTarget::Expr(e) => Some(e),
            }
        }
        SqlExprKind::Int(n) => {
            if hint == Some(SqlBaseType::Float) {
                Some(Expr {
                    kind: ExprKind::Float(*n as f64),
                    span: expr.span,
                })
            } else if hint == Some(SqlBaseType::Bool) && (*n == 0 || *n == 1) {
                Some(Expr {
                    kind: ExprKind::Bool(*n == 1),
                    span: expr.span,
                })
            } else {
                Some(Expr {
                    kind: ExprKind::Int(*n),
                    span: expr.span,
                })
            }
        }
        SqlExprKind::Float(x) => Some(Expr {
            kind: ExprKind::Float(*x),
            span: expr.span,
        }),
        SqlExprKind::Bool(b) => Some(Expr {
            kind: ExprKind::Bool(*b),
            span: expr.span,
        }),
        SqlExprKind::Str(s) => Some(Expr {
            kind: ExprKind::Str(s.clone()),
            span: expr.span,
        }),
        SqlExprKind::Unary { op, expr: inner } => match op {
            SqlUnaryOp::Pos => convert_multi_term(inner, map_col, hint, ctx),
            SqlUnaryOp::Neg => {
                let x = convert_multi_term(inner, map_col, hint, ctx)?;
                Some(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Neg,
                        expr: Box::new(x),
                    },
                    span: expr.span,
                })
            }
            SqlUnaryOp::Not => None,
        },
        SqlExprKind::Binary { op, lhs, rhs } => match op {
            SqlBinOp::Add | SqlBinOp::Sub | SqlBinOp::Mul => {
                let a = convert_multi_term(lhs, map_col, hint, ctx)?;
                let b = convert_multi_term(rhs, map_col, hint, ctx)?;
                let hop = match op {
                    SqlBinOp::Add => BinaryOp::Add,
                    SqlBinOp::Sub => BinaryOp::Sub,
                    _ => BinaryOp::Mul,
                };
                Some(Expr {
                    kind: ExprKind::Binary {
                        op: hop,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                    },
                    span: expr.span,
                })
            }
            _ => None,
        },
        SqlExprKind::Call {
            name,
            distinct: false,
            star: false,
            args,
        } if args.len() == 1
            && matches!(
                name.to_ascii_uppercase().as_str(),
                "LENGTH" | "CHAR_LENGTH" | "CHARACTER_LENGTH" | "OCTET_LENGTH"
            ) =>
        {
            let inner_hint = infer_multi_hint(&args[0], map_col);
            let inner = convert_multi_term(&args[0], map_col, inner_hint, ctx)?;
            Some(Expr {
                kind: ExprKind::PathCall {
                    path: vec!["len".into()],
                    ctx,
                    type_args: Vec::new(),
                    args: vec![inner],
                },
                span: expr.span,
            })
        }
        _ => None,
    }
}
