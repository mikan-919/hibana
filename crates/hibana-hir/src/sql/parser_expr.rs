//! SQL 式の再帰下降パーサ（論理演算・比較・`BETWEEN`・`IN`・`IS NULL`・`LIKE`・`CASE`・`CAST`・副問合せ）。

use super::ast::{BindToken, SqlBaseType, SqlBinOp, SqlExpr, SqlExprKind, SqlUnaryOp};
use super::lexer::SqlTok;
use super::parser::SqlParser;
use hibana_span::{Error, R};

impl<'a> SqlParser<'a> {
    pub(crate) fn parse_expr(&mut self) -> R<SqlExpr> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> R<SqlExpr> {
        let mut lhs = self.parse_and()?;
        while self.eat_kw("OR") {
            let rhs = self.parse_and()?;
            let span = lhs.span.merge(rhs.span);
            lhs = SqlExpr {
                kind: SqlExprKind::Binary {
                    op: SqlBinOp::Or,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> R<SqlExpr> {
        let mut lhs = self.parse_not()?;
        while self.eat_kw("AND") {
            let rhs = self.parse_not()?;
            let span = lhs.span.merge(rhs.span);
            lhs = SqlExpr {
                kind: SqlExprKind::Binary {
                    op: SqlBinOp::And,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_not(&mut self) -> R<SqlExpr> {
        if let Some(sp) = self.eat_kw_span("NOT") {
            if self.peek_kw("EXISTS") {
                self.eat_kw("EXISTS");
                self.expect_punct("(")?;
                let sub = self.parse_select_stmt()?;
                let end_sp = self.expect_punct(")")?;
                return Ok(SqlExpr {
                    kind: SqlExprKind::Exists {
                        subquery: Box::new(sub),
                    },
                    span: sp.merge(end_sp),
                });
            }
            let inner = self.parse_not()?;
            let span = sp.merge(inner.span);
            return Ok(SqlExpr {
                kind: SqlExprKind::Unary {
                    op: SqlUnaryOp::Not,
                    expr: Box::new(inner),
                },
                span,
            });
        }
        self.parse_predicate()
    }

    fn parse_predicate(&mut self) -> R<SqlExpr> {
        let mut lhs = self.parse_concat()?;
        loop {
            if self.eat_kw("IS") {
                let negated = self.eat_kw("NOT");
                if self.eat_kw("NULL") {
                    let span = lhs.span.merge(self.prev_span());
                    lhs = SqlExpr {
                        kind: SqlExprKind::IsNull {
                            expr: Box::new(lhs),
                            negated,
                        },
                        span,
                    };
                    continue;
                }
                if self.eat_kw("TRUE") {
                    let rhs = SqlExpr {
                        kind: SqlExprKind::Bool(true),
                        span: self.prev_span(),
                    };
                    let span = lhs.span.merge(rhs.span);
                    lhs = SqlExpr {
                        kind: SqlExprKind::Binary {
                            op: if negated { SqlBinOp::Ne } else { SqlBinOp::Eq },
                            lhs: Box::new(lhs),
                            rhs: Box::new(rhs),
                        },
                        span,
                    };
                    continue;
                }
                if self.eat_kw("FALSE") {
                    let rhs = SqlExpr {
                        kind: SqlExprKind::Bool(false),
                        span: self.prev_span(),
                    };
                    let span = lhs.span.merge(rhs.span);
                    lhs = SqlExpr {
                        kind: SqlExprKind::Binary {
                            op: if negated { SqlBinOp::Ne } else { SqlBinOp::Eq },
                            lhs: Box::new(lhs),
                            rhs: Box::new(rhs),
                        },
                        span,
                    };
                    continue;
                }
                return Err(
                    Error::new("'IS' の後には NULL, NOT NULL, TRUE, FALSE が必要です")
                        .at(self.cur_span()),
                );
            }

            let saved = self.pos;
            let negated = self.eat_kw("NOT");

            if self.eat_kw("BETWEEN") {
                let low = self.parse_concat()?;
                self.expect_kw("AND")?;
                let high = self.parse_concat()?;
                let span = lhs.span.merge(high.span);
                lhs = SqlExpr {
                    kind: SqlExprKind::Between {
                        expr: Box::new(lhs),
                        low: Box::new(low),
                        high: Box::new(high),
                        negated,
                    },
                    span,
                };
                continue;
            }

            if self.eat_kw("IN") {
                self.expect_punct("(")?;
                if self.peek_kw("SELECT") || self.peek_kw("WITH") {
                    let sub = self.parse_select_or_with_subquery()?;
                    let end_sp = self.expect_punct(")")?;
                    let span = lhs.span.merge(end_sp);
                    lhs = SqlExpr {
                        kind: SqlExprKind::InSubquery {
                            expr: Box::new(lhs),
                            subquery: Box::new(sub),
                        },
                        span,
                    };
                    if negated {
                        lhs = SqlExpr {
                            kind: SqlExprKind::Unary {
                                op: SqlUnaryOp::Not,
                                expr: Box::new(lhs),
                            },
                            span,
                        };
                    }
                } else {
                    let mut list = Vec::new();
                    if !self.peek_punct(")") {
                        loop {
                            list.push(self.parse_expr()?);
                            if !self.eat_punct(",") {
                                break;
                            }
                        }
                    }
                    let end_sp = self.expect_punct(")")?;
                    if list.is_empty() {
                        return Err(Error::new("IN (...) の要素が空です").at(end_sp));
                    }
                    let span = lhs.span.merge(end_sp);
                    lhs = SqlExpr {
                        kind: SqlExprKind::InList {
                            expr: Box::new(lhs),
                            list,
                            negated,
                        },
                        span,
                    };
                }
                continue;
            }

            if self.eat_kw("LIKE") || self.eat_kw("GLOB") {
                let is_glob = self.prev_is_kw("GLOB");
                let rhs = self.parse_concat()?;
                let span = lhs.span.merge(rhs.span);
                let mut e = SqlExpr {
                    kind: SqlExprKind::Binary {
                        op: if is_glob {
                            SqlBinOp::Glob
                        } else {
                            SqlBinOp::Like
                        },
                        lhs: Box::new(lhs),
                        rhs: Box::new(rhs),
                    },
                    span,
                };
                if negated {
                    e = SqlExpr {
                        kind: SqlExprKind::Unary {
                            op: SqlUnaryOp::Not,
                            expr: Box::new(e),
                        },
                        span,
                    };
                }
                lhs = e;
                continue;
            }

            if negated {
                self.pos = saved;
            }

            let cmp_op = if self.eat_punct("=") || self.eat_punct("==") {
                Some(SqlBinOp::Eq)
            } else if self.eat_punct("!=") || self.eat_punct("<>") {
                Some(SqlBinOp::Ne)
            } else if self.eat_punct("<=") {
                Some(SqlBinOp::Le)
            } else if self.eat_punct(">=") {
                Some(SqlBinOp::Ge)
            } else if self.eat_punct("<") {
                Some(SqlBinOp::Lt)
            } else if self.eat_punct(">") {
                Some(SqlBinOp::Gt)
            } else {
                None
            };
            if let Some(op) = cmp_op {
                let rhs = self.parse_concat()?;
                let span = lhs.span.merge(rhs.span);
                lhs = SqlExpr {
                    kind: SqlExprKind::Binary {
                        op,
                        lhs: Box::new(lhs),
                        rhs: Box::new(rhs),
                    },
                    span,
                };
                continue;
            }

            break;
        }
        Ok(lhs)
    }

    fn parse_concat(&mut self) -> R<SqlExpr> {
        let mut lhs = self.parse_add()?;
        while self.eat_punct("||") {
            let rhs = self.parse_add()?;
            let span = lhs.span.merge(rhs.span);
            lhs = SqlExpr {
                kind: SqlExprKind::Binary {
                    op: SqlBinOp::Concat,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_add(&mut self) -> R<SqlExpr> {
        let mut lhs = self.parse_mul()?;
        loop {
            let op = if self.eat_punct("+") {
                Some(SqlBinOp::Add)
            } else if self.eat_punct("-") {
                Some(SqlBinOp::Sub)
            } else {
                None
            };
            let Some(op) = op else {
                break;
            };
            let rhs = self.parse_mul()?;
            let span = lhs.span.merge(rhs.span);
            lhs = SqlExpr {
                kind: SqlExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> R<SqlExpr> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = if self.eat_punct("*") {
                Some(SqlBinOp::Mul)
            } else if self.eat_punct("/") {
                Some(SqlBinOp::Div)
            } else if self.eat_punct("%") {
                Some(SqlBinOp::Rem)
            } else {
                None
            };
            let Some(op) = op else {
                break;
            };
            let rhs = self.parse_unary()?;
            let span = lhs.span.merge(rhs.span);
            lhs = SqlExpr {
                kind: SqlExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    pub(crate) fn parse_unary(&mut self) -> R<SqlExpr> {
        if let Some(sp) = self.eat_punct_span("-") {
            let inner = self.parse_unary()?;
            let span = sp.merge(inner.span);
            if let SqlExprKind::Int(n) = inner.kind
                && let Some(neg) = n.checked_neg()
            {
                return Ok(SqlExpr {
                    kind: SqlExprKind::Int(neg),
                    span,
                });
            }
            if let SqlExprKind::Float(x) = inner.kind {
                return Ok(SqlExpr {
                    kind: SqlExprKind::Float(-x),
                    span,
                });
            }
            return Ok(SqlExpr {
                kind: SqlExprKind::Unary {
                    op: SqlUnaryOp::Neg,
                    expr: Box::new(inner),
                },
                span,
            });
        }
        if let Some(sp) = self.eat_punct_span("+") {
            let inner = self.parse_unary()?;
            let span = sp.merge(inner.span);
            return Ok(SqlExpr {
                kind: SqlExprKind::Unary {
                    op: SqlUnaryOp::Pos,
                    expr: Box::new(inner),
                },
                span,
            });
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> R<SqlExpr> {
        if let Some(sp) = self.eat_kw_span("NULL") {
            return Ok(SqlExpr {
                kind: SqlExprKind::Null,
                span: sp,
            });
        }
        if let Some(sp) = self.eat_kw_span("TRUE") {
            return Ok(SqlExpr {
                kind: SqlExprKind::Bool(true),
                span: sp,
            });
        }
        if let Some(sp) = self.eat_kw_span("FALSE") {
            return Ok(SqlExpr {
                kind: SqlExprKind::Bool(false),
                span: sp,
            });
        }
        if let Some(sp) = self
            .eat_kw_span("CURRENT_TIMESTAMP")
            .or_else(|| self.eat_kw_span("CURRENT_DATE"))
            .or_else(|| self.eat_kw_span("CURRENT_TIME"))
        {
            return Ok(SqlExpr {
                kind: SqlExprKind::Str("now".into()),
                span: sp,
            });
        }
        if let Some(sp) = self.eat_kw_span("EXISTS") {
            self.expect_punct("(")?;
            let sub = self.parse_select_or_with_subquery()?;
            let end_sp = self.expect_punct(")")?;
            return Ok(SqlExpr {
                kind: SqlExprKind::Exists {
                    subquery: Box::new(sub),
                },
                span: sp.merge(end_sp),
            });
        }
        if let Some(sp) = self.eat_kw_span("CAST") {
            self.expect_punct("(")?;
            let inner = self.parse_expr()?;
            self.expect_kw("AS")?;
            let (ty_words, ty_sp) = self.parse_sql_type_words()?;
            let target_ty = SqlBaseType::from_sql_words(&ty_words, ty_sp)?;
            let end_sp = self.expect_punct(")")?;
            return Ok(SqlExpr {
                kind: SqlExprKind::Cast {
                    expr: Box::new(inner),
                    target_ty,
                },
                span: sp.merge(end_sp),
            });
        }
        if let Some(sp) = self.eat_kw_span("CASE") {
            let operand = if !self.peek_kw("WHEN") {
                Some(Box::new(self.parse_expr()?))
            } else {
                None
            };
            let mut branches = Vec::new();
            while self.eat_kw("WHEN") {
                let w = self.parse_expr()?;
                self.expect_kw("THEN")?;
                let t = self.parse_expr()?;
                branches.push((w, t));
            }
            if branches.is_empty() {
                return Err(Error::new("CASE 式には少なくとも 1 つの WHEN 節が必要です").at(sp));
            }
            let else_expr = if self.eat_kw("ELSE") {
                Some(Box::new(self.parse_expr()?))
            } else {
                None
            };
            let end_sp = self.expect_kw("END")?;
            return Ok(SqlExpr {
                kind: SqlExprKind::Case {
                    operand,
                    branches,
                    else_expr,
                },
                span: sp.merge(end_sp),
            });
        }

        let cur = self.cur().clone();
        match cur.tok {
            SqlTok::Int(n) => {
                self.pos += 1;
                Ok(SqlExpr {
                    kind: SqlExprKind::Int(n),
                    span: cur.span,
                })
            }
            SqlTok::Float(x) => {
                self.pos += 1;
                Ok(SqlExpr {
                    kind: SqlExprKind::Float(x),
                    span: cur.span,
                })
            }
            SqlTok::Str(s) => {
                self.pos += 1;
                Ok(SqlExpr {
                    kind: SqlExprKind::Str(s),
                    span: cur.span,
                })
            }
            SqlTok::Blob => {
                self.pos += 1;
                Ok(SqlExpr {
                    kind: SqlExprKind::Blob,
                    span: cur.span,
                })
            }
            SqlTok::Bind(kind) => {
                self.pos += 1;
                let idx = self.active_binds.len();
                self.active_binds.push(BindToken {
                    kind,
                    span: cur.span,
                });
                self.active_bind_ranges.push((cur.byte_start, cur.byte_end));
                Ok(SqlExpr {
                    kind: SqlExprKind::Bind(idx),
                    span: cur.span,
                })
            }
            SqlTok::Punct("(") => {
                self.pos += 1;
                if self.peek_kw("SELECT") || self.peek_kw("WITH") {
                    let sub = self.parse_select_or_with_subquery()?;
                    let end_sp = self.expect_punct(")")?;
                    return Ok(SqlExpr {
                        kind: SqlExprKind::ScalarSubquery(Box::new(sub)),
                        span: cur.span.merge(end_sp),
                    });
                }
                let inner = self.parse_expr()?;
                let end_sp = self.expect_punct(")")?;
                Ok(SqlExpr {
                    kind: inner.kind,
                    span: cur.span.merge(end_sp),
                })
            }
            SqlTok::Ident(name) | SqlTok::QuotedIdent(name) => {
                self.pos += 1;
                if self.eat_punct("(") {
                    let mut distinct = false;
                    let mut star = false;
                    let mut args = Vec::new();
                    if self.eat_punct("*") {
                        star = true;
                    } else if !self.peek_punct(")") {
                        distinct = self.eat_kw("DISTINCT");
                        loop {
                            args.push(self.parse_expr()?);
                            if !self.eat_punct(",") {
                                break;
                            }
                        }
                    }
                    let end_sp = self.expect_punct(")")?;
                    // `FILTER (WHERE ...)` 句があれば解析する
                    if self.eat_kw("FILTER") {
                        self.expect_punct("(")?;
                        self.expect_kw("WHERE")?;
                        let filter_cond = self.parse_expr()?;
                        let _ = self.expect_punct(")")?;
                        args.push(filter_cond);
                    }
                    return Ok(SqlExpr {
                        kind: SqlExprKind::Call {
                            name,
                            distinct,
                            star,
                            args,
                        },
                        span: cur.span.merge(end_sp),
                    });
                }
                if self.eat_punct(".") {
                    let (col_name, col_sp) = self.expect_any_ident()?;
                    return Ok(SqlExpr {
                        kind: SqlExprKind::Col {
                            table: Some(name),
                            name: col_name,
                        },
                        span: cur.span.merge(col_sp),
                    });
                }
                Ok(SqlExpr {
                    kind: SqlExprKind::Col { table: None, name },
                    span: cur.span,
                })
            }
            _ => Err(Error::new("SQL 式が期待される位置に不正なトークンがあります").at(cur.span)),
        }
    }
}
