//! 純 Rust SQL 文パーサ（トップレベルディスパッチ・DDL 解析・トークン走査ヘルパ）。

use super::ast::{
    AlterAction, AlterTableStmt, BindToken, CreateTableStmt, SqlBaseType, SqlColumnDef, SqlExpr,
    SqlQueryBody, SqlQueryStmt, SqlStmt, StmtAnnotations,
};
use super::lexer::{DocDirective, LexedSql, SqlTok, SqlToken};
use hibana_span::{Error, R, Span};

pub(crate) struct SqlParser<'a> {
    pub(crate) src: &'a str,
    pub(crate) tokens: &'a [SqlToken],
    pub(crate) comment_ranges: &'a [(usize, usize, bool)],
    pub(crate) pos: usize,
    pub(crate) active_binds: Vec<BindToken>,
    pub(crate) active_bind_ranges: Vec<(usize, usize)>,
}

pub(crate) fn parse_sql_document(src: &str, lexed: &LexedSql) -> R<Vec<SqlStmt>> {
    let mut p = SqlParser {
        src,
        tokens: &lexed.tokens,
        comment_ranges: &lexed.comment_ranges,
        pos: 0,
        active_binds: Vec::new(),
        active_bind_ranges: Vec::new(),
    };
    p.parse_all()
}

impl<'a> SqlParser<'a> {
    fn parse_all(&mut self) -> R<Vec<SqlStmt>> {
        let mut stmts = Vec::new();
        loop {
            while self.eat_punct(";") {}
            let anns = self.collect_annotations()?;
            while self.eat_punct(";") {}
            if matches!(self.cur().tok, SqlTok::Eof) {
                if let Some((qname, _, sp)) = anns.query_name {
                    return Err(Error::new(format!(
                        "'-- name: {qname}' の後に対応する SQL クエリ文がありません"
                    ))
                    .at(sp));
                }
                break;
            }
            let stmt = self.parse_one_stmt(anns)?;
            let _ = self.eat_punct(";");
            stmts.push(stmt);
        }
        Ok(stmts)
    }

    fn collect_annotations(&mut self) -> R<StmtAnnotations> {
        let mut anns = StmtAnnotations::default();
        while let SqlTok::Doc(dir) = &self.cur().tok {
            let sp = self.cur().span;
            let dir_cloned = dir.clone();
            self.pos += 1;
            match dir_cloned {
                DocDirective::Schema(_) => {}
                DocDirective::Struct(s) => anns.struct_name = Some((s, sp)),
                DocDirective::Name(n, m) => {
                    if anns.query_name.is_some() {
                        return Err(Error::new(
                            "1 つのクエリに複数の '-- name:' が指定されています",
                        )
                        .at(sp));
                    }
                    anns.query_name = Some((n, m, sp));
                }
                DocDirective::Row(r) => anns.row_name = Some((r, sp)),
                DocDirective::Param(pn, pt) => anns.param_types.push((pn, pt, sp)),
            }
        }
        Ok(anns)
    }

    fn parse_one_stmt(&mut self, anns: StmtAnnotations) -> R<SqlStmt> {
        self.active_binds.clear();
        self.active_bind_ranges.clear();
        let start_tok_idx = self.pos;
        let start_byte = self.cur().byte_start;
        let start_span = self.cur().span;

        if self.peek_kw("CREATE") {
            return self.parse_create_ddl(anns, start_byte);
        }
        if self.peek_kw("ALTER") {
            return self.parse_alter_table(start_byte);
        }
        if self.peek_kw("DROP") {
            return self.parse_drop_ddl(start_byte);
        }
        if self.peek_kw("PRAGMA") {
            self.eat_kw("PRAGMA");
            while !self.peek_punct(";") && !matches!(self.cur().tok, SqlTok::Eof) {
                self.pos += 1;
            }
            let end_byte = self.prev_byte_end(start_tok_idx);
            return Ok(SqlStmt::Pragma {
                raw_sql: self.clean_sql_slice(start_byte, end_byte, &[]),
            });
        }

        let ctes = if self.eat_kw("WITH") {
            let _ = self.eat_kw("RECURSIVE");
            self.parse_cte_list()?
        } else {
            Vec::new()
        };

        let body = if self.peek_kw("SELECT") {
            SqlQueryBody::Select(Box::new(self.parse_select_stmt()?))
        } else if self.peek_kw("INSERT") || self.peek_kw("REPLACE") {
            SqlQueryBody::Insert(Box::new(self.parse_insert_stmt()?))
        } else if self.peek_kw("UPDATE") {
            SqlQueryBody::Update(Box::new(self.parse_update_stmt()?))
        } else if self.peek_kw("DELETE") {
            SqlQueryBody::Delete(Box::new(self.parse_delete_stmt()?))
        } else {
            return Err(Error::new("未対応または構文エラーの SQL 文です").at(self.cur().span));
        };

        let end_byte = self.prev_byte_end(start_tok_idx);
        let end_span = self.prev_span();
        let rewritten_sql =
            self.clean_sql_slice(start_byte, end_byte, &self.active_bind_ranges.clone());
        Ok(SqlStmt::Query(SqlQueryStmt {
            annotations: anns,
            ctes,
            body,
            rewritten_sql,
            binds: std::mem::take(&mut self.active_binds),
            span: start_span.merge(end_span),
        }))
    }

    fn parse_create_ddl(&mut self, anns: StmtAnnotations, start_byte: usize) -> R<SqlStmt> {
        let start_idx = self.pos;
        self.expect_kw("CREATE")?;
        let _ = self.eat_kw("TEMP") || self.eat_kw("TEMPORARY");
        let is_unique_idx = self.eat_kw("UNIQUE");
        if is_unique_idx || self.peek_kw("INDEX") {
            self.expect_kw("INDEX")?;
            if self.eat_kw("IF") {
                self.expect_kw("NOT")?;
                self.expect_kw("EXISTS")?;
            }
            let _idx_name = self.parse_maybe_qualified_name()?;
            self.expect_kw("ON")?;
            let (table, table_span) = self.parse_maybe_qualified_name()?;
            self.expect_punct("(")?;
            let mut columns = Vec::new();
            loop {
                let (cname, csp) = self.expect_any_ident()?;
                let _ = self.eat_kw("COLLATE") && self.expect_any_ident().is_ok();
                let _ = self.eat_kw("ASC") || self.eat_kw("DESC");
                columns.push((cname, csp));
                if !self.eat_punct(",") {
                    break;
                }
            }
            self.expect_punct(")")?;
            if self.eat_kw("WHERE") {
                let _ = self.parse_expr()?;
            }
            let end_byte = self.prev_byte_end(start_idx);
            return Ok(SqlStmt::CreateIndex {
                table,
                table_span,
                columns,
                raw_sql: self.clean_sql_slice(start_byte, end_byte, &[]),
            });
        }

        self.expect_kw("TABLE")?;
        let if_not_exists = if self.eat_kw("IF") {
            self.expect_kw("NOT")?;
            self.expect_kw("EXISTS")?;
            true
        } else {
            false
        };
        let (name, name_span) = self.parse_maybe_qualified_name()?;
        self.expect_punct("(")?;

        let mut columns = Vec::new();
        let mut pk_columns = Vec::new();
        let mut table_checks = Vec::new();

        while !self.peek_punct(")") {
            if self.is_table_constraint_head() {
                self.parse_table_constraint(&mut pk_columns, &mut table_checks)?;
            } else {
                columns.push(self.parse_column_def()?);
            }
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_punct(")")?;
        while self.eat_kw("WITHOUT") || self.eat_kw("STRICT") || self.eat_punct(",") {
            let _ = self.eat_kw("ROWID");
        }
        let end_byte = self.prev_byte_end(start_idx);
        Ok(SqlStmt::CreateTable(CreateTableStmt {
            if_not_exists,
            name,
            name_span,
            columns,
            pk_columns,
            table_checks,
            annotations: anns,
            raw_sql: self.clean_sql_slice(start_byte, end_byte, &[]),
        }))
    }

    fn is_table_constraint_head(&self) -> bool {
        self.peek_kw("CONSTRAINT")
            || self.peek_kw("PRIMARY")
            || self.peek_kw("UNIQUE")
            || self.peek_kw("CHECK")
            || self.peek_kw("FOREIGN")
    }

    fn parse_table_constraint(
        &mut self,
        pk_columns: &mut Vec<(String, Span)>,
        table_checks: &mut Vec<(SqlExpr, Span)>,
    ) -> R<()> {
        if self.eat_kw("CONSTRAINT") {
            let _ = self.expect_any_ident()?;
        }
        if self.eat_kw("PRIMARY") {
            self.expect_kw("KEY")?;
            self.expect_punct("(")?;
            loop {
                let (c, sp) = self.expect_any_ident()?;
                let _ = self.eat_kw("ASC") || self.eat_kw("DESC");
                pk_columns.push((c, sp));
                if !self.eat_punct(",") {
                    break;
                }
            }
            self.expect_punct(")")?;
            return Ok(());
        }
        if self.eat_kw("UNIQUE") {
            self.skip_paren_group()?;
            return Ok(());
        }
        if let Some(chk_sp) = self.eat_kw_span("CHECK") {
            self.expect_punct("(")?;
            let e = self.parse_expr()?;
            let end_sp = self.expect_punct(")")?;
            table_checks.push((e, chk_sp.merge(end_sp)));
            return Ok(());
        }
        if self.eat_kw("FOREIGN") {
            self.expect_kw("KEY")?;
            self.skip_paren_group()?;
            self.skip_references_clause()?;
            return Ok(());
        }
        Err(Error::new("不正なテーブル制約です").at(self.cur_span()))
    }

    pub(crate) fn parse_column_def(&mut self) -> R<SqlColumnDef> {
        let (name, span) = self.expect_any_ident()?;
        let (type_words, ty_span) = self.parse_sql_type_words()?;
        let base_ty = SqlBaseType::from_sql_words(&type_words, ty_span)?;

        let mut not_null = false;
        let mut is_primary_key = false;
        let mut has_default = false;
        let mut checks = Vec::new();

        loop {
            if self.eat_kw("CONSTRAINT") {
                let _ = self.expect_any_ident()?;
                continue;
            }
            if self.eat_kw("PRIMARY") {
                self.expect_kw("KEY")?;
                let _ = self.eat_kw("ASC") || self.eat_kw("DESC");
                let _ = self.eat_kw("AUTOINCREMENT");
                is_primary_key = true;
                not_null = true;
                continue;
            }
            if self.eat_kw("NOT") {
                self.expect_kw("NULL")?;
                not_null = true;
                continue;
            }
            if self.eat_kw("NULL") {
                if !is_primary_key {
                    not_null = false;
                }
                continue;
            }
            if self.eat_kw("UNIQUE") {
                continue;
            }
            if self.eat_kw("DEFAULT") {
                has_default = true;
                if self.peek_punct("(") {
                    self.skip_paren_group()?;
                } else {
                    let _ = self.parse_unary()?;
                }
                continue;
            }
            if let Some(chk_sp) = self.eat_kw_span("CHECK") {
                self.expect_punct("(")?;
                let expr = self.parse_expr()?;
                let end_sp = self.expect_punct(")")?;
                checks.push((expr, chk_sp.merge(end_sp)));
                continue;
            }
            if self.peek_kw("REFERENCES") {
                self.skip_references_clause()?;
                continue;
            }
            if self.eat_kw("COLLATE") {
                let _ = self.expect_any_ident()?;
                continue;
            }
            if self.eat_kw("GENERATED") {
                let _ = self.eat_kw("ALWAYS");
                self.expect_kw("AS")?;
                self.skip_paren_group()?;
                let _ = self.eat_kw("STORED") || self.eat_kw("VIRTUAL");
                has_default = true;
                continue;
            }
            break;
        }

        Ok(SqlColumnDef {
            name,
            span,
            base_ty,
            not_null,
            is_primary_key,
            has_default,
            checks,
        })
    }

    pub(crate) fn parse_sql_type_words(&mut self) -> R<(Vec<String>, Span)> {
        let start_sp = self.cur_span();
        let mut words = Vec::new();
        while let SqlTok::Ident(w) = &self.cur().tok {
            let up = w.to_ascii_uppercase();
            if matches!(
                up.as_str(),
                "PRIMARY"
                    | "NOT"
                    | "NULL"
                    | "UNIQUE"
                    | "DEFAULT"
                    | "CHECK"
                    | "REFERENCES"
                    | "CONSTRAINT"
                    | "COLLATE"
                    | "GENERATED"
            ) {
                break;
            }
            words.push(w.clone());
            self.pos += 1;
        }
        if self.peek_punct("(") {
            self.skip_paren_group()?;
        }
        let end_sp = if words.is_empty() {
            start_sp
        } else {
            self.prev_span()
        };
        Ok((words, start_sp.merge(end_sp)))
    }

    fn skip_references_clause(&mut self) -> R<()> {
        self.expect_kw("REFERENCES")?;
        let _ = self.parse_maybe_qualified_name()?;
        if self.peek_punct("(") {
            self.skip_paren_group()?;
        }
        loop {
            if self.eat_kw("ON") {
                let _ = self.eat_kw("DELETE") || self.eat_kw("UPDATE");
                if self.eat_kw("SET") {
                    let _ = self.eat_kw("NULL") || self.eat_kw("DEFAULT");
                } else if self.eat_kw("NO") {
                    self.expect_kw("ACTION")?;
                } else {
                    let _ = self.eat_kw("CASCADE") || self.eat_kw("RESTRICT");
                }
            } else if self.eat_kw("MATCH") {
                let _ = self.expect_any_ident()?;
            } else if self.eat_kw("NOT") || self.eat_kw("DEFERRABLE") || self.eat_kw("INITIALLY") {
                let _ = self.eat_kw("DEFERRABLE")
                    || self.eat_kw("DEFERRED")
                    || self.eat_kw("IMMEDIATE");
            } else {
                break;
            }
        }
        Ok(())
    }

    fn parse_alter_table(&mut self, start_byte: usize) -> R<SqlStmt> {
        let start_idx = self.pos;
        self.expect_kw("ALTER")?;
        self.expect_kw("TABLE")?;
        let (table, table_span) = self.parse_maybe_qualified_name()?;
        let action = if self.eat_kw("ADD") {
            let _ = self.eat_kw("COLUMN");
            AlterAction::AddColumn(Box::new(self.parse_column_def()?))
        } else if self.eat_kw("DROP") {
            let _ = self.eat_kw("COLUMN");
            let (name, span) = self.expect_any_ident()?;
            AlterAction::DropColumn { name, span }
        } else if self.eat_kw("RENAME") {
            if self.eat_kw("TO") {
                let (new_name, new_span) = self.expect_any_ident()?;
                AlterAction::RenameTable { new_name, new_span }
            } else {
                let _ = self.eat_kw("COLUMN");
                let (old_name, old_span) = self.expect_any_ident()?;
                self.expect_kw("TO")?;
                let (new_name, new_span) = self.expect_any_ident()?;
                AlterAction::RenameColumn {
                    old_name,
                    old_span,
                    new_name,
                    new_span,
                }
            }
        } else {
            return Err(Error::new(
                "ALTER TABLE では ADD COLUMN, RENAME COLUMN ... TO ..., DROP COLUMN, RENAME TO に対応しています",
            )
            .at(self.cur_span()));
        };
        let end_byte = self.prev_byte_end(start_idx);
        Ok(SqlStmt::AlterTable(AlterTableStmt {
            table,
            table_span,
            action,
            raw_sql: self.clean_sql_slice(start_byte, end_byte, &[]),
        }))
    }

    fn parse_drop_ddl(&mut self, start_byte: usize) -> R<SqlStmt> {
        let start_idx = self.pos;
        let sp = self.expect_kw("DROP")?;
        if self.eat_kw("INDEX") {
            if self.eat_kw("IF") {
                self.expect_kw("EXISTS")?;
            }
            let _ = self.parse_maybe_qualified_name()?;
            let end_byte = self.prev_byte_end(start_idx);
            return Ok(SqlStmt::DropIndex {
                raw_sql: self.clean_sql_slice(start_byte, end_byte, &[]),
            });
        }
        self.expect_kw("TABLE")?;
        let if_exists = if self.eat_kw("IF") {
            self.expect_kw("EXISTS")?;
            true
        } else {
            false
        };
        let (table, tbl_sp) = self.parse_maybe_qualified_name()?;
        let end_byte = self.prev_byte_end(start_idx);
        Ok(SqlStmt::DropTable {
            if_exists,
            table,
            span: sp.merge(tbl_sp),
            raw_sql: self.clean_sql_slice(start_byte, end_byte, &[]),
        })
    }

    pub(crate) fn parse_maybe_qualified_name(&mut self) -> R<(String, Span)> {
        let (first, sp1) = self.expect_any_ident()?;
        if self.eat_punct(".") {
            let (second, sp2) = self.expect_any_ident()?;
            return Ok((second, sp1.merge(sp2)));
        }
        Ok((first, sp1))
    }

    pub(crate) fn skip_paren_group(&mut self) -> R<()> {
        self.expect_punct("(")?;
        let mut depth = 1usize;
        while depth > 0 {
            if matches!(self.cur().tok, SqlTok::Eof) {
                return Err(Error::new("閉じ括弧 ')' が不足しています").at(self.cur_span()));
            }
            if self.eat_punct("(") {
                depth += 1;
            } else if self.eat_punct(")") {
                depth -= 1;
            } else {
                self.pos += 1;
            }
        }
        Ok(())
    }

    /// コメント範囲の除去とバインドトークン `?` 置換を行った実行用 SQL 文字列を生成する。
    pub(crate) fn clean_sql_slice(
        &self,
        start_byte: usize,
        end_byte: usize,
        bind_ranges: &[(usize, usize)],
    ) -> String {
        if end_byte <= start_byte {
            return String::new();
        }
        #[derive(Clone, Copy)]
        enum Patch {
            Comment(usize, usize, bool),
            Bind(usize, usize),
        }
        let mut patches = Vec::new();
        for &(cs, ce, is_line) in self.comment_ranges {
            if ce > start_byte && cs < end_byte {
                patches.push(Patch::Comment(
                    cs.max(start_byte),
                    ce.min(end_byte),
                    is_line,
                ));
            }
        }
        for &(bs, be) in bind_ranges {
            if bs >= start_byte && be <= end_byte {
                patches.push(Patch::Bind(bs, be));
            }
        }
        patches.sort_by_key(|p| match *p {
            Patch::Comment(s, _, _) | Patch::Bind(s, _) => s,
        });

        let mut out = String::with_capacity(end_byte - start_byte);
        let mut cursor = start_byte;
        for p in patches {
            match p {
                Patch::Comment(s, e, is_line) => {
                    if s > cursor {
                        out.push_str(&self.src[cursor..s]);
                    }
                    out.push(if is_line { '\n' } else { ' ' });
                    cursor = e;
                }
                Patch::Bind(s, e) => {
                    if s > cursor {
                        out.push_str(&self.src[cursor..s]);
                    }
                    out.push('?');
                    cursor = e;
                }
            }
        }
        if cursor < end_byte {
            out.push_str(&self.src[cursor..end_byte]);
        }
        out.trim().to_string()
    }

    pub(crate) fn cur(&self) -> &SqlToken {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    pub(crate) fn cur_span(&self) -> Span {
        self.cur().span
    }

    pub(crate) fn prev_span(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1)].span
    }

    pub(crate) fn prev_byte_end(&self, min_idx: usize) -> usize {
        if self.pos > min_idx {
            self.tokens[self.pos - 1].byte_end
        } else {
            self.tokens[min_idx].byte_start
        }
    }

    pub(crate) fn prev_is_kw(&self, kw: &str) -> bool {
        if self.pos == 0 {
            return false;
        }
        matches!(&self.tokens[self.pos - 1].tok, SqlTok::Ident(s) if s.eq_ignore_ascii_case(kw))
    }

    pub(crate) fn peek_kw(&self, kw: &str) -> bool {
        matches!(&self.cur().tok, SqlTok::Ident(s) if s.eq_ignore_ascii_case(kw))
    }

    pub(crate) fn eat_kw(&mut self, kw: &str) -> bool {
        if self.peek_kw(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    pub(crate) fn eat_kw_span(&mut self, kw: &str) -> Option<Span> {
        if self.peek_kw(kw) {
            let sp = self.cur().span;
            self.pos += 1;
            Some(sp)
        } else {
            None
        }
    }

    pub(crate) fn expect_kw(&mut self, kw: &str) -> R<Span> {
        if let Some(sp) = self.eat_kw_span(kw) {
            Ok(sp)
        } else {
            Err(Error::new(format!("SQL キーワード '{kw}' が必要です")).at(self.cur_span()))
        }
    }

    pub(crate) fn peek_punct(&self, p: &str) -> bool {
        matches!(&self.cur().tok, SqlTok::Punct(s) if *s == p)
    }

    pub(crate) fn eat_punct(&mut self, p: &str) -> bool {
        if self.peek_punct(p) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    pub(crate) fn eat_punct_span(&mut self, p: &str) -> Option<Span> {
        if self.peek_punct(p) {
            let sp = self.cur().span;
            self.pos += 1;
            Some(sp)
        } else {
            None
        }
    }

    pub(crate) fn expect_punct(&mut self, p: &str) -> R<Span> {
        if let Some(sp) = self.eat_punct_span(p) {
            Ok(sp)
        } else {
            Err(Error::new(format!("SQL 記号 '{p}' が必要です")).at(self.cur_span()))
        }
    }

    pub(crate) fn expect_any_ident(&mut self) -> R<(String, Span)> {
        let cur = self.cur().clone();
        match cur.tok {
            SqlTok::Ident(s) | SqlTok::QuotedIdent(s) => {
                self.pos += 1;
                Ok((s, cur.span))
            }
            _ => Err(Error::new("SQL 識別子が必要です").at(cur.span)),
        }
    }
}
