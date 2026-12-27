//! SQL クエリ文パーサ（`WITH` CTE, `SELECT`, `FROM/JOIN`, `INSERT`, `UPDATE`, `DELETE`, `RETURNING`）。

use super::ast::{
    CteDef, DeleteStmt, FromClause, InsertSource, InsertStmt, JoinClause, JoinCond, JoinKind,
    OnConflictUpdate, SelectItem, SelectStmt, SqlExpr, TableFactor, UpdateStmt,
};
use super::lexer::SqlTok;
use super::parser::SqlParser;
use hibana_span::{Error, R, Span};

/// SQL 内でエイリアスなしのままテーブル名や式の後ろに続く句キーワード。
const CLAUSE_STOP_KWS: &[&str] = &[
    "WHERE",
    "GROUP",
    "HAVING",
    "ORDER",
    "LIMIT",
    "OFFSET",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "FULL",
    "CROSS",
    "NATURAL",
    "ON",
    "USING",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "RETURNING",
    "SET",
    "VALUES",
    "INTO",
    "FROM",
    "AS",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "AND",
    "OR",
];

impl<'a> SqlParser<'a> {
    pub(crate) fn parse_cte_list(&mut self) -> R<Vec<CteDef>> {
        let mut ctes = Vec::new();
        loop {
            let (name, name_sp) = self.expect_any_ident()?;
            let mut col_aliases = Vec::new();
            if self.eat_punct("(") {
                loop {
                    col_aliases.push(self.expect_any_ident()?);
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                self.expect_punct(")")?;
            }
            self.expect_kw("AS")?;
            let _ = self.eat_kw("NOT");
            let _ = self.eat_kw("MATERIALIZED");
            self.expect_punct("(")?;
            let query = self.parse_select_stmt()?;
            let end_sp = self.expect_punct(")")?;
            ctes.push(CteDef {
                name,
                col_aliases,
                query,
                span: name_sp.merge(end_sp),
            });
            if !self.eat_punct(",") {
                break;
            }
        }
        Ok(ctes)
    }

    pub(crate) fn parse_select_or_with_subquery(&mut self) -> R<SelectStmt> {
        if self.eat_kw("WITH") {
            let _ = self.eat_kw("RECURSIVE");
            let _ = self.parse_cte_list()?;
        }
        self.parse_select_stmt()
    }

    pub(crate) fn parse_select_stmt(&mut self) -> R<SelectStmt> {
        let start_sp = self.expect_kw("SELECT")?;
        let _ = self.eat_kw("DISTINCT") || self.eat_kw("ALL");

        let items = self.parse_select_items()?;
        let from = if self.eat_kw("FROM") {
            Some(self.parse_from_clause()?)
        } else {
            None
        };
        let where_expr = if self.eat_kw("WHERE") {
            Some(self.parse_expr()?)
        } else {
            None
        };
        let mut group_by = Vec::new();
        if self.eat_kw("GROUP") {
            self.expect_kw("BY")?;
            loop {
                group_by.push(self.parse_expr()?);
                if !self.eat_punct(",") {
                    break;
                }
            }
        }
        let having = if self.eat_kw("HAVING") {
            Some(self.parse_expr()?)
        } else {
            None
        };
        let mut order_by = Vec::new();
        if self.eat_kw("ORDER") {
            self.expect_kw("BY")?;
            loop {
                let e = self.parse_expr()?;
                let _ = self.eat_kw("ASC") || self.eat_kw("DESC");
                if self.eat_kw("NULLS") {
                    let _ = self.eat_kw("FIRST") || self.eat_kw("LAST");
                }
                order_by.push(e);
                if !self.eat_punct(",") {
                    break;
                }
            }
        }
        let mut limit = None;
        let mut offset = None;
        if self.eat_kw("LIMIT") {
            let first = self.parse_expr()?;
            if self.eat_punct(",") {
                offset = Some(first);
                limit = Some(self.parse_expr()?);
            } else {
                limit = Some(first);
                if self.eat_kw("OFFSET") {
                    offset = Some(self.parse_expr()?);
                }
            }
        }
        let compound = if self.eat_kw("UNION") || self.eat_kw("INTERSECT") || self.eat_kw("EXCEPT")
        {
            let _ = self.eat_kw("ALL");
            Some(Box::new(self.parse_select_stmt()?))
        } else {
            None
        };

        let end_sp = self.prev_span();
        Ok(SelectStmt {
            items,
            from,
            where_expr,
            group_by,
            having,
            order_by,
            limit,
            offset,
            compound,
            span: start_sp.merge(end_sp),
        })
    }

    fn parse_select_items(&mut self) -> R<Vec<SelectItem>> {
        let mut items = Vec::new();
        loop {
            if let Some(sp) = self.eat_punct_span("*") {
                items.push(SelectItem::Wildcard(sp));
            } else if self.is_qualified_wildcard() {
                let (tname, tsp) = self.expect_any_ident()?;
                self.expect_punct(".")?;
                let star_sp = self.expect_punct("*")?;
                items.push(SelectItem::QualifiedWildcard(tname, tsp.merge(star_sp)));
            } else {
                let expr_start = self.cur().byte_start;
                let start_idx = self.pos;
                let expr = self.parse_expr()?;
                let expr_end = self.prev_byte_end(start_idx);
                let raw_label = self.src[expr_start..expr_end].trim().to_string();
                let alias = if self.eat_kw("AS") || self.can_start_bare_alias() {
                    Some(self.expect_any_ident()?)
                } else {
                    None
                };
                let item_sp = match &alias {
                    Some((_, asp)) => expr.span.merge(*asp),
                    None => expr.span,
                };
                items.push(SelectItem::Expr {
                    expr,
                    alias,
                    raw_label,
                    span: item_sp,
                });
            }
            if !self.eat_punct(",") {
                break;
            }
        }
        Ok(items)
    }

    fn is_qualified_wildcard(&self) -> bool {
        matches!(
            self.tokens.get(self.pos).map(|t| &t.tok),
            Some(SqlTok::Ident(_) | SqlTok::QuotedIdent(_))
        ) && matches!(
            self.tokens.get(self.pos + 1).map(|t| &t.tok),
            Some(SqlTok::Punct("."))
        ) && matches!(
            self.tokens.get(self.pos + 2).map(|t| &t.tok),
            Some(SqlTok::Punct("*"))
        )
    }

    fn can_start_bare_alias(&self) -> bool {
        match &self.cur().tok {
            SqlTok::QuotedIdent(_) => true,
            SqlTok::Ident(w) => {
                let up = w.to_ascii_uppercase();
                !CLAUSE_STOP_KWS.contains(&up.as_str())
            }
            _ => false,
        }
    }

    fn parse_from_clause(&mut self) -> R<FromClause> {
        let head = self.parse_table_factor()?;
        let mut joins = Vec::new();
        loop {
            if let Some(comma_sp) = self.eat_punct_span(",") {
                let factor = self.parse_table_factor()?;
                let sp = comma_sp.merge(self.prev_span());
                joins.push(JoinClause {
                    kind: JoinKind::Cross,
                    factor,
                    cond: JoinCond::None,
                    span: sp,
                });
                continue;
            }
            let _ = self.eat_kw("NATURAL");
            let j_start = self.cur_span();
            let kind = if self.eat_kw("INNER") {
                self.expect_kw("JOIN")?;
                Some(JoinKind::Inner)
            } else if self.eat_kw("LEFT") {
                let _ = self.eat_kw("OUTER");
                self.expect_kw("JOIN")?;
                Some(JoinKind::Left)
            } else if self.eat_kw("RIGHT") {
                let _ = self.eat_kw("OUTER");
                self.expect_kw("JOIN")?;
                Some(JoinKind::Right)
            } else if self.eat_kw("FULL") {
                let _ = self.eat_kw("OUTER");
                self.expect_kw("JOIN")?;
                Some(JoinKind::Full)
            } else if self.eat_kw("CROSS") {
                self.expect_kw("JOIN")?;
                Some(JoinKind::Cross)
            } else if self.eat_kw("JOIN") {
                Some(JoinKind::Inner)
            } else {
                None
            };
            let Some(kind) = kind else {
                break;
            };
            let factor = self.parse_table_factor()?;
            let cond = if self.eat_kw("ON") {
                JoinCond::On(self.parse_expr()?)
            } else if self.eat_kw("USING") {
                self.expect_punct("(")?;
                let mut cols = Vec::new();
                loop {
                    cols.push(self.expect_any_ident()?);
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                self.expect_punct(")")?;
                JoinCond::Using(cols)
            } else {
                JoinCond::None
            };
            let sp = j_start.merge(self.prev_span());
            joins.push(JoinClause {
                kind,
                factor,
                cond,
                span: sp,
            });
        }
        Ok(FromClause { head, joins })
    }

    fn parse_table_factor(&mut self) -> R<TableFactor> {
        if self.eat_punct("(") {
            let query = self.parse_select_or_with_subquery()?;
            self.expect_punct(")")?;
            let _ = self.eat_kw("AS");
            let (alias, _) = self.expect_any_ident()?;
            return Ok(TableFactor::Subquery {
                query: Box::new(query),
                alias,
            });
        }
        let (name, span) = self.parse_maybe_qualified_name()?;
        let alias = if self.eat_kw("AS") || self.can_start_bare_alias() {
            Some(self.expect_any_ident()?.0)
        } else {
            None
        };
        Ok(TableFactor::Table { name, alias, span })
    }

    pub(crate) fn parse_insert_stmt(&mut self) -> R<InsertStmt> {
        let start_sp = if let Some(sp) = self.eat_kw_span("INSERT") {
            if self.eat_kw("OR") {
                let _ = self.eat_kw("REPLACE")
                    || self.eat_kw("IGNORE")
                    || self.eat_kw("ABORT")
                    || self.eat_kw("ROLLBACK")
                    || self.eat_kw("FAIL");
            }
            sp
        } else {
            self.expect_kw("REPLACE")?
        };
        self.expect_kw("INTO")?;
        let (table, table_span) = self.parse_maybe_qualified_name()?;
        let alias = if self.eat_kw("AS") {
            Some(self.expect_any_ident()?.0)
        } else {
            None
        };

        let columns = if self.eat_punct("(") {
            let mut cols = Vec::new();
            loop {
                cols.push(self.expect_any_ident()?);
                if !self.eat_punct(",") {
                    break;
                }
            }
            self.expect_punct(")")?;
            Some(cols)
        } else {
            None
        };

        let source = if self.eat_kw("VALUES") {
            let mut rows = Vec::new();
            loop {
                let row_start = self.expect_punct("(")?;
                let mut vals = Vec::new();
                loop {
                    vals.push(self.parse_expr()?);
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                let row_end = self.expect_punct(")")?;
                rows.push((vals, row_start.merge(row_end)));
                if !self.eat_punct(",") {
                    break;
                }
            }
            InsertSource::Values(rows)
        } else if self.peek_kw("SELECT") || self.peek_kw("WITH") {
            InsertSource::Select(Box::new(self.parse_select_or_with_subquery()?))
        } else if self.eat_kw("DEFAULT") {
            self.expect_kw("VALUES")?;
            InsertSource::Values(Vec::new())
        } else {
            return Err(
                Error::new("INSERT 文には VALUES または SELECT が必要です").at(self.cur_span())
            );
        };

        let mut on_conflict = None;
        if self.eat_kw("ON") {
            self.expect_kw("CONFLICT")?;
            if self.peek_punct("(") {
                self.skip_paren_group()?;
                if self.eat_kw("WHERE") {
                    let _ = self.parse_expr()?;
                }
            }
            self.expect_kw("DO")?;
            if self.eat_kw("NOTHING") {
                on_conflict = None;
            } else {
                self.expect_kw("UPDATE")?;
                self.expect_kw("SET")?;
                let assignments = self.parse_set_assignments()?;
                let where_expr = if self.eat_kw("WHERE") {
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                on_conflict = Some(OnConflictUpdate {
                    assignments,
                    where_expr,
                });
            }
        }

        let returning = if self.eat_kw("RETURNING") {
            self.parse_select_items()?
        } else {
            Vec::new()
        };

        Ok(InsertStmt {
            table,
            table_span,
            alias,
            columns,
            source,
            on_conflict,
            returning,
            span: start_sp.merge(self.prev_span()),
        })
    }

    pub(crate) fn parse_update_stmt(&mut self) -> R<UpdateStmt> {
        self.expect_kw("UPDATE")?;
        if self.eat_kw("OR") {
            let _ = self.eat_kw("REPLACE")
                || self.eat_kw("IGNORE")
                || self.eat_kw("ABORT")
                || self.eat_kw("ROLLBACK")
                || self.eat_kw("FAIL");
        }
        let (table, table_span) = self.parse_maybe_qualified_name()?;
        let alias = if self.eat_kw("AS") || self.can_start_bare_alias() {
            Some(self.expect_any_ident()?.0)
        } else {
            None
        };
        self.expect_kw("SET")?;
        let assignments = self.parse_set_assignments()?;
        let where_expr = if self.eat_kw("WHERE") {
            Some(self.parse_expr()?)
        } else {
            None
        };
        let returning = if self.eat_kw("RETURNING") {
            self.parse_select_items()?
        } else {
            Vec::new()
        };
        Ok(UpdateStmt {
            table,
            table_span,
            alias,
            assignments,
            where_expr,
            returning,
        })
    }

    fn parse_set_assignments(&mut self) -> R<Vec<(String, Span, SqlExpr)>> {
        let mut out = Vec::new();
        loop {
            let (col, csp) = self.expect_any_ident()?;
            self.expect_punct("=")?;
            let val = self.parse_expr()?;
            out.push((col, csp, val));
            if !self.eat_punct(",") {
                break;
            }
        }
        Ok(out)
    }

    pub(crate) fn parse_delete_stmt(&mut self) -> R<DeleteStmt> {
        self.expect_kw("DELETE")?;
        self.expect_kw("FROM")?;
        let (table, table_span) = self.parse_maybe_qualified_name()?;
        let alias = if self.eat_kw("AS") || self.can_start_bare_alias() {
            Some(self.expect_any_ident()?.0)
        } else {
            None
        };
        let where_expr = if self.eat_kw("WHERE") {
            Some(self.parse_expr()?)
        } else {
            None
        };
        let returning = if self.eat_kw("RETURNING") {
            self.parse_select_items()?
        } else {
            Vec::new()
        };
        Ok(DeleteStmt {
            table,
            table_span,
            alias,
            where_expr,
            returning,
        })
    }
}
