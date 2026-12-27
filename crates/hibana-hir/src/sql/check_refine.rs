//! SQL 単一列 `CHECK (...)` 制約から Hibana 細分化型 `TypeExpr` への直接 AST 変換。
//! 複数列テーブル `CHECK (...)` 制約は `table_check_refine` モジュールで変換する。

use super::ast::{SqlBaseType, SqlBinOp, SqlExpr, SqlExprKind, SqlUnaryOp};
use super::schema::ColumnSchema;
use hibana_span::Span;
use hibana_syntax::lexer::SyntaxContext;
use hibana_syntax::{BinaryOp, Expr, ExprKind, TypeExpr, TypeExprKind, UnaryOp};

/// カラム定義（`CHECK` 制約を含む）から非 NULL 時の Hibana `TypeExpr` を構築する。
pub(crate) fn column_non_null_type_expr(col: &ColumnSchema, ctx: SyntaxContext) -> TypeExpr {
    let base = base_type_expr(col.base_ty, ctx, col.span);
    let binder = safe_binder_name(&col.name);
    let mut combined_pred: Option<Expr> = None;
    for (chk, _) in &col.checks {
        if let Some(p) = convert_check_pred(chk, &col.name, col.base_ty, &binder, ctx) {
            combined_pred = Some(match combined_pred {
                None => p,
                Some(prev) => {
                    let sp = prev.span.merge(p.span);
                    Expr {
                        kind: ExprKind::Binary {
                            op: BinaryOp::And,
                            lhs: Box::new(prev),
                            rhs: Box::new(p),
                        },
                        span: sp,
                    }
                }
            });
        }
    }
    match combined_pred {
        Some(pred) => {
            let sp = col.span.merge(pred.span);
            TypeExpr {
                kind: TypeExprKind::Refine {
                    base: Box::new(base),
                    binder,
                    binder_ctx: ctx,
                    pred: Box::new(pred),
                },
                span: sp,
            }
        }
        None => base,
    }
}

/// `LIMIT :n` / `OFFSET :n` 用の `int[n -> n >= 0]` 細分化型を構築する。
pub(crate) fn non_negative_int_type(param_name: &str, ctx: SyntaxContext, span: Span) -> TypeExpr {
    let binder = safe_binder_name(param_name);
    let base = base_type_expr(SqlBaseType::Int, ctx, span);
    let pred = Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Ge,
            lhs: Box::new(Expr {
                kind: ExprKind::Path(vec![binder.clone()], ctx),
                span,
            }),
            rhs: Box::new(Expr {
                kind: ExprKind::Int(0),
                span,
            }),
        },
        span,
    };
    TypeExpr {
        kind: TypeExprKind::Refine {
            base: Box::new(base),
            binder,
            binder_ctx: ctx,
            pred: Box::new(pred),
        },
        span,
    }
}

pub(crate) fn base_type_expr(base_ty: SqlBaseType, ctx: SyntaxContext, span: Span) -> TypeExpr {
    match base_ty {
        SqlBaseType::Int => named_type("int", Vec::new(), ctx, span),
        SqlBaseType::Bool => named_type("bool", Vec::new(), ctx, span),
        SqlBaseType::Float => named_type("float", Vec::new(), ctx, span),
        SqlBaseType::Text => named_type("String", Vec::new(), ctx, span),
        SqlBaseType::Blob => named_type(
            "Vec",
            vec![named_type("Byte", Vec::new(), ctx, span)],
            ctx,
            span,
        ),
    }
}

pub(crate) fn wrap_option_type(inner: TypeExpr, ctx: SyntaxContext, span: Span) -> TypeExpr {
    named_type("Option", vec![inner], ctx, span)
}

pub(crate) fn named_type(
    name: &str,
    args: Vec<TypeExpr>,
    ctx: SyntaxContext,
    span: Span,
) -> TypeExpr {
    TypeExpr {
        kind: TypeExprKind::Named {
            module: None,
            name: name.to_string(),
            args,
            ctx,
        },
        span,
    }
}

fn convert_check_pred(
    expr: &SqlExpr,
    col_name: &str,
    col_ty: SqlBaseType,
    binder: &str,
    ctx: SyntaxContext,
) -> Option<Expr> {
    match &expr.kind {
        SqlExprKind::Bool(b) => Some(Expr {
            kind: ExprKind::Bool(*b),
            span: expr.span,
        }),
        SqlExprKind::IsNull {
            expr: inner,
            negated: true,
        } if is_col_ref(inner, col_name) => None,
        SqlExprKind::Unary {
            op: SqlUnaryOp::Not,
            expr: inner,
        } => {
            let p = convert_check_pred(inner, col_name, col_ty, binder, ctx)?;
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
            let l = convert_check_pred(lhs, col_name, col_ty, binder, ctx);
            let r = convert_check_pred(rhs, col_name, col_ty, binder, ctx);
            match (l, r) {
                (Some(a), Some(b)) => Some(Expr {
                    kind: ExprKind::Binary {
                        op: BinaryOp::And,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                    },
                    span: expr.span,
                }),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }
        }
        SqlExprKind::Binary {
            op: SqlBinOp::Or,
            lhs,
            rhs,
        } => {
            if is_col_is_null(lhs, col_name) {
                return convert_check_pred(rhs, col_name, col_ty, binder, ctx);
            }
            if is_col_is_null(rhs, col_name) {
                return convert_check_pred(lhs, col_name, col_ty, binder, ctx);
            }
            let a = convert_check_pred(lhs, col_name, col_ty, binder, ctx)?;
            let b = convert_check_pred(rhs, col_name, col_ty, binder, ctx)?;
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
            let hint = infer_term_hint(lhs, col_name, col_ty)
                .or_else(|| infer_term_hint(rhs, col_name, col_ty))
                .unwrap_or(col_ty);
            let a = convert_check_term(lhs, col_name, col_ty, hint, binder, ctx)?;
            let b = convert_check_term(rhs, col_name, col_ty, hint, binder, ctx)?;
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
            let hint = infer_term_hint(target, col_name, col_ty).unwrap_or(col_ty);
            let t1 = convert_check_term(target, col_name, col_ty, hint, binder, ctx)?;
            let t2 = t1.clone();
            let lo = convert_check_term(low, col_name, col_ty, hint, binder, ctx)?;
            let hi = convert_check_term(high, col_name, col_ty, hint, binder, ctx)?;
            let ge = Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::Ge,
                    lhs: Box::new(t1),
                    rhs: Box::new(lo),
                },
                span: expr.span,
            };
            let le = Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::Le,
                    lhs: Box::new(t2),
                    rhs: Box::new(hi),
                },
                span: expr.span,
            };
            let both = Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::And,
                    lhs: Box::new(ge),
                    rhs: Box::new(le),
                },
                span: expr.span,
            };
            if *negated {
                Some(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(both),
                    },
                    span: expr.span,
                })
            } else {
                Some(both)
            }
        }
        SqlExprKind::InList {
            expr: target,
            list,
            negated,
        } => {
            let hint = infer_term_hint(target, col_name, col_ty).unwrap_or(col_ty);
            let t_expr = convert_check_term(target, col_name, col_ty, hint, binder, ctx)?;
            let mut acc: Option<Expr> = None;
            for item in list {
                let item_expr = convert_check_term(item, col_name, col_ty, hint, binder, ctx)?;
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

fn infer_term_hint(expr: &SqlExpr, col_name: &str, col_ty: SqlBaseType) -> Option<SqlBaseType> {
    match &expr.kind {
        SqlExprKind::Col { name, .. } if name.eq_ignore_ascii_case(col_name) => Some(col_ty),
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
        SqlExprKind::Unary { expr: inner, .. } => infer_term_hint(inner, col_name, col_ty),
        SqlExprKind::Binary { lhs, rhs, .. } => {
            let lh = infer_term_hint(lhs, col_name, col_ty);
            let rh = infer_term_hint(rhs, col_name, col_ty);
            if lh == Some(SqlBaseType::Float) || rh == Some(SqlBaseType::Float) {
                Some(SqlBaseType::Float)
            } else {
                lh.or(rh)
            }
        }
        _ => None,
    }
}

fn convert_check_term(
    expr: &SqlExpr,
    col_name: &str,
    col_ty: SqlBaseType,
    hint: SqlBaseType,
    binder: &str,
    ctx: SyntaxContext,
) -> Option<Expr> {
    match &expr.kind {
        SqlExprKind::Col { name, .. } if name.eq_ignore_ascii_case(col_name) => Some(Expr {
            kind: ExprKind::Path(vec![binder.to_string()], ctx),
            span: expr.span,
        }),
        SqlExprKind::Int(n) => {
            if hint == SqlBaseType::Float {
                Some(Expr {
                    kind: ExprKind::Float(*n as f64),
                    span: expr.span,
                })
            } else if hint == SqlBaseType::Bool && (*n == 0 || *n == 1) {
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
            SqlUnaryOp::Pos => convert_check_term(inner, col_name, col_ty, hint, binder, ctx),
            SqlUnaryOp::Neg => {
                let x = convert_check_term(inner, col_name, col_ty, hint, binder, ctx)?;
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
        SqlExprKind::Binary { op, lhs, rhs } => {
            let a = convert_check_term(lhs, col_name, col_ty, hint, binder, ctx)?;
            match op {
                SqlBinOp::Add | SqlBinOp::Sub | SqlBinOp::Mul => {
                    let b = convert_check_term(rhs, col_name, col_ty, hint, binder, ctx)?;
                    let hop = match op {
                        SqlBinOp::Add => BinaryOp::Add,
                        SqlBinOp::Sub => BinaryOp::Sub,
                        SqlBinOp::Mul => BinaryOp::Mul,
                        _ => unreachable!(),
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
                SqlBinOp::Div => {
                    if hint == SqlBaseType::Float {
                        let denom = match rhs.kind {
                            SqlExprKind::Float(d) if d != 0.0 => Some(d),
                            SqlExprKind::Int(n) if n != 0 => Some(n as f64),
                            _ => None,
                        }?;
                        return Some(Expr {
                            kind: ExprKind::Binary {
                                op: BinaryOp::Mul,
                                lhs: Box::new(a),
                                rhs: Box::new(Expr {
                                    kind: ExprKind::Float(1.0 / denom),
                                    span: rhs.span,
                                }),
                            },
                            span: expr.span,
                        });
                    }
                    if matches!(rhs.kind, SqlExprKind::Int(1)) {
                        return Some(a);
                    }
                    None
                }
                _ => None,
            }
        }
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
            let inner_hint = infer_term_hint(&args[0], col_name, col_ty).unwrap_or(col_ty);
            let inner = convert_check_term(&args[0], col_name, col_ty, inner_hint, binder, ctx)?;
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

pub(crate) fn convert_sql_const_expr(
    expr: &SqlExpr,
    hint: SqlBaseType,
    ctx: SyntaxContext,
) -> Option<Expr> {
    convert_check_term(expr, "", hint, hint, "", ctx)
}

fn is_col_ref(expr: &SqlExpr, col_name: &str) -> bool {
    matches!(&expr.kind, SqlExprKind::Col { name, .. } if name.eq_ignore_ascii_case(col_name))
}

fn is_col_is_null(expr: &SqlExpr, col_name: &str) -> bool {
    matches!(
        &expr.kind,
        SqlExprKind::IsNull {
            expr: inner,
            negated: false,
        } if is_col_ref(inner, col_name)
    )
}

pub(crate) fn safe_binder_name(col_name: &str) -> String {
    if matches!(
        col_name,
        "fn" | "pub"
            | "let"
            | "mut"
            | "if"
            | "else"
            | "while"
            | "for"
            | "in"
            | "break"
            | "continue"
            | "return"
            | "exit"
            | "match"
            | "type"
            | "struct"
            | "enum"
            | "trait"
            | "capability"
            | "impl"
            | "use"
            | "with"
            | "try"
            | "extern"
            | "syntax"
            | "macro"
            | "quote"
            | "true"
            | "false"
            | "len"
            | "refine"
    ) {
        format!("{col_name}_v")
    } else {
        col_name.to_string()
    }
}
