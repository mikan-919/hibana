//! SQL DDL スキーマカタログ再生（`CREATE/ALTER/DROP TABLE`, `CREATE INDEX`）。

use super::ast::{
    AlterAction, CreateTableStmt, SqlBaseType, SqlBinOp, SqlColumnDef, SqlExpr, SqlExprKind,
    SqlStmt, SqlUnaryOp,
};
use hibana_span::{Error, R, Span};

#[derive(Debug, Clone)]
pub(crate) struct ColumnSchema {
    pub name: String,
    pub base_ty: SqlBaseType,
    pub not_null: bool,
    pub is_primary_key: bool,
    pub has_default: bool,
    pub checks: Vec<(SqlExpr, Span)>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub(crate) struct TableSchema {
    pub name: String,
    pub struct_name: String,
    pub explicit_struct_name: bool,
    pub columns: Vec<ColumnSchema>,
    pub table_checks: Vec<(SqlExpr, Span)>,
    pub span: Span,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SchemaCatalog {
    pub tables: Vec<TableSchema>,
    pub ddl_stmts: Vec<String>,
}

impl TableSchema {
    pub(crate) fn find_col(&self, name: &str) -> Option<&ColumnSchema> {
        self.columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
    }

    pub(crate) fn find_col_mut(&mut self, name: &str) -> Option<&mut ColumnSchema> {
        self.columns
            .iter_mut()
            .find(|c| c.name.eq_ignore_ascii_case(name))
    }
}

impl SchemaCatalog {
    pub(crate) fn find_table(&self, name: &str) -> Option<&TableSchema> {
        self.tables
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(name))
    }

    /// DDL 文を 1 件適用してスキーマカタログを更新する。クエリ文は無視する。
    pub(crate) fn replay_ddl(&mut self, stmt: &SqlStmt) -> R<()> {
        match stmt {
            SqlStmt::CreateTable(ct) => self.apply_create_table(ct),
            SqlStmt::AlterTable(at) => {
                let Some(tbl_idx) = self
                    .tables
                    .iter()
                    .position(|t| t.name.eq_ignore_ascii_case(&at.table))
                else {
                    return Err(
                        Error::new(format!("未定義のテーブル: '{}'", at.table)).at(at.table_span)
                    );
                };
                match &at.action {
                    AlterAction::AddColumn(col_def) => {
                        if self.tables[tbl_idx].find_col(&col_def.name).is_some() {
                            return Err(Error::new(format!(
                                "テーブル '{}' にカラム '{}' は既に存在します",
                                at.table, col_def.name
                            ))
                            .at(col_def.span));
                        }
                        let mut new_col = column_from_def(col_def);
                        let mut all_cols = self.tables[tbl_idx].columns.clone();
                        all_cols.push(new_col.clone());
                        for (chk, _) in &new_col.checks {
                            validate_check_expr(&at.table, &all_cols, chk)?;
                        }
                        new_col
                            .checks
                            .retain(|(chk, _)| check_mentions_only_col(chk, &new_col.name));
                        self.tables[tbl_idx].columns.push(new_col);
                    }
                    AlterAction::RenameColumn {
                        old_name,
                        old_span,
                        new_name,
                        new_span,
                    } => {
                        if self.tables[tbl_idx].find_col(old_name).is_none() {
                            return Err(Error::new(format!(
                                "テーブル '{}' にカラム '{}' は存在しません",
                                at.table, old_name
                            ))
                            .at(*old_span));
                        }
                        if !old_name.eq_ignore_ascii_case(new_name)
                            && self.tables[tbl_idx].find_col(new_name).is_some()
                        {
                            return Err(Error::new(format!(
                                "テーブル '{}' にカラム '{}' は既に存在します",
                                at.table, new_name
                            ))
                            .at(*new_span));
                        }
                        if let Some(c) = self.tables[tbl_idx].find_col_mut(old_name) {
                            for (chk, _) in &mut c.checks {
                                rename_col_in_expr(chk, old_name, new_name);
                            }
                            c.name = new_name.clone();
                        }
                        for (tchk, _) in &mut self.tables[tbl_idx].table_checks {
                            rename_col_in_expr(tchk, old_name, new_name);
                        }
                    }
                    AlterAction::DropColumn { name, span } => {
                        let before = self.tables[tbl_idx].columns.len();
                        self.tables[tbl_idx]
                            .columns
                            .retain(|c| !c.name.eq_ignore_ascii_case(name));
                        if self.tables[tbl_idx].columns.len() == before {
                            return Err(Error::new(format!(
                                "テーブル '{}' にカラム '{}' は存在しません",
                                at.table, name
                            ))
                            .at(*span));
                        }
                        self.tables[tbl_idx].table_checks.retain(|(tchk, _)| {
                            let mut mentioned = Vec::new();
                            collect_mentioned_cols(tchk, &mut mentioned);
                            !mentioned.iter().any(|m| m.eq_ignore_ascii_case(name))
                        });
                    }
                    AlterAction::RenameTable { new_name, new_span } => {
                        if !at.table.eq_ignore_ascii_case(new_name)
                            && self.find_table(new_name).is_some()
                        {
                            return Err(Error::new(format!(
                                "テーブル '{new_name}' は既に定義されています"
                            ))
                            .at(*new_span));
                        }
                        let tbl = &mut self.tables[tbl_idx];
                        tbl.name = new_name.clone();
                        if !tbl.explicit_struct_name {
                            tbl.struct_name = to_pascal_case(new_name);
                        }
                    }
                }
                self.ddl_stmts.push(at.raw_sql.clone());
                Ok(())
            }
            SqlStmt::DropTable {
                if_exists,
                table,
                span,
                raw_sql,
            } => {
                let before = self.tables.len();
                self.tables.retain(|t| !t.name.eq_ignore_ascii_case(table));
                if !if_exists && self.tables.len() == before {
                    return Err(Error::new(format!("未定義のテーブル: '{table}'")).at(*span));
                }
                self.ddl_stmts.push(raw_sql.clone());
                Ok(())
            }
            SqlStmt::CreateIndex {
                table,
                table_span,
                columns,
                raw_sql,
            } => {
                let Some(tbl) = self.find_table(table) else {
                    return Err(Error::new(format!("未定義のテーブル: '{table}'")).at(*table_span));
                };
                for (cname, csp) in columns {
                    if tbl.find_col(cname).is_none() {
                        return Err(Error::new(format!(
                            "テーブル '{table}' にカラム '{cname}' は存在しません"
                        ))
                        .at(*csp));
                    }
                }
                self.ddl_stmts.push(raw_sql.clone());
                Ok(())
            }
            SqlStmt::DropIndex { raw_sql } | SqlStmt::Pragma { raw_sql } => {
                self.ddl_stmts.push(raw_sql.clone());
                Ok(())
            }
            SqlStmt::Query(_) => Ok(()),
        }
    }

    fn apply_create_table(&mut self, ct: &CreateTableStmt) -> R<()> {
        if self.find_table(&ct.name).is_some() {
            if ct.if_not_exists {
                self.ddl_stmts.push(ct.raw_sql.clone());
                return Ok(());
            }
            return Err(
                Error::new(format!("テーブル '{}' は既に定義されています", ct.name))
                    .at(ct.name_span),
            );
        }
        if ct.columns.is_empty() {
            return Err(
                Error::new(format!("テーブル '{}' にカラム定義がありません", ct.name))
                    .at(ct.name_span),
            );
        }

        let mut cols: Vec<ColumnSchema> = Vec::with_capacity(ct.columns.len());
        for cdef in &ct.columns {
            if cols.iter().any(|c| c.name.eq_ignore_ascii_case(&cdef.name)) {
                return Err(Error::new(format!(
                    "テーブル '{}' にカラム '{}' が重複しています",
                    ct.name, cdef.name
                ))
                .at(cdef.span));
            }
            cols.push(column_from_def(cdef));
        }

        for (pk_col, pk_sp) in &ct.pk_columns {
            let Some(col) = cols
                .iter_mut()
                .find(|c| c.name.eq_ignore_ascii_case(pk_col))
            else {
                return Err(Error::new(format!(
                    "PRIMARY KEY で指定されたカラム '{pk_col}' がテーブル '{}' に存在しません",
                    ct.name
                ))
                .at(*pk_sp));
            };
            col.is_primary_key = true;
            col.not_null = true;
        }

        for c in &cols {
            for (chk, _) in &c.checks {
                validate_check_expr(&ct.name, &cols, chk)?;
            }
        }
        for c in &mut cols {
            let cname = c.name.clone();
            c.checks
                .retain(|(chk, _)| check_mentions_only_col(chk, &cname));
        }

        let mut multi_col_checks = Vec::new();
        for (tchk, tsp) in &ct.table_checks {
            validate_check_expr(&ct.name, &cols, tchk)?;
            let mut mentioned = Vec::new();
            collect_mentioned_cols(tchk, &mut mentioned);
            if mentioned.len() == 1
                && let Some(target_col) = cols
                    .iter_mut()
                    .find(|c| c.name.eq_ignore_ascii_case(&mentioned[0]))
            {
                target_col.checks.push((tchk.clone(), *tsp));
            } else if mentioned.len() >= 2 {
                multi_col_checks.push((tchk.clone(), *tsp));
            }
        }

        let (struct_name, explicit_struct_name) = match &ct.annotations.struct_name {
            Some((s, _)) => (s.clone(), true),
            None => (to_pascal_case(&ct.name), false),
        };

        self.tables.push(TableSchema {
            name: ct.name.clone(),
            struct_name,
            explicit_struct_name,
            columns: cols,
            table_checks: multi_col_checks,
            span: ct.name_span,
        });
        self.ddl_stmts.push(ct.raw_sql.clone());
        Ok(())
    }
}

fn column_from_def(d: &SqlColumnDef) -> ColumnSchema {
    ColumnSchema {
        name: d.name.clone(),
        base_ty: d.base_ty,
        not_null: d.not_null || d.is_primary_key,
        is_primary_key: d.is_primary_key,
        has_default: d.has_default,
        checks: d.checks.clone(),
        span: d.span,
    }
}

fn validate_check_expr(
    table_name: &str,
    cols: &[ColumnSchema],
    expr: &SqlExpr,
) -> R<Option<SqlBaseType>> {
    match &expr.kind {
        SqlExprKind::Null => Ok(None),
        SqlExprKind::Int(_) => Ok(Some(SqlBaseType::Int)),
        SqlExprKind::Float(_) => Ok(Some(SqlBaseType::Float)),
        SqlExprKind::Bool(_) => Ok(Some(SqlBaseType::Bool)),
        SqlExprKind::Str(_) => Ok(Some(SqlBaseType::Text)),
        SqlExprKind::Blob => Ok(Some(SqlBaseType::Blob)),
        SqlExprKind::Bind(_) => {
            Err(Error::new("CHECK 制約内にバインド引数は使用できません").at(expr.span))
        }
        SqlExprKind::Col { table, name } => {
            if let Some(t) = table
                && !t.eq_ignore_ascii_case(table_name)
            {
                return Err(
                    Error::new(format!("CHECK 制約内で別テーブル '{t}' は参照できません"))
                        .at(expr.span),
                );
            }
            let Some(c) = cols.iter().find(|c| c.name.eq_ignore_ascii_case(name)) else {
                return Err(Error::new(format!(
                    "テーブル '{table_name}' にカラム '{name}' は存在しません"
                ))
                .at(expr.span));
            };
            Ok(Some(c.base_ty))
        }
        SqlExprKind::Unary { op, expr: inner } => {
            let t = validate_check_expr(table_name, cols, inner)?;
            match op {
                SqlUnaryOp::Neg | SqlUnaryOp::Pos => {
                    if let Some(bt) = t
                        && !bt.is_numeric()
                    {
                        return Err(Error::new("単項 +/- は数値型にのみ使用できます").at(expr.span));
                    }
                    Ok(t)
                }
                SqlUnaryOp::Not => Ok(Some(SqlBaseType::Bool)),
            }
        }
        SqlExprKind::Binary { op, lhs, rhs } => {
            let lt = validate_check_expr(table_name, cols, lhs)?;
            let rt = validate_check_expr(table_name, cols, rhs)?;
            match op {
                SqlBinOp::And | SqlBinOp::Or => Ok(Some(SqlBaseType::Bool)),
                SqlBinOp::Add | SqlBinOp::Sub | SqlBinOp::Mul | SqlBinOp::Div | SqlBinOp::Rem => {
                    if let Some(a) = lt
                        && !a.is_numeric()
                    {
                        return Err(Error::new("算術演算子は数値型にのみ使用できます").at(lhs.span));
                    }
                    if let Some(b) = rt
                        && !b.is_numeric()
                    {
                        return Err(Error::new("算術演算子は数値型にのみ使用できます").at(rhs.span));
                    }
                    if lt == Some(SqlBaseType::Float) || rt == Some(SqlBaseType::Float) {
                        Ok(Some(SqlBaseType::Float))
                    } else {
                        Ok(Some(SqlBaseType::Int))
                    }
                }
                SqlBinOp::Concat => Ok(Some(SqlBaseType::Text)),
                SqlBinOp::Like | SqlBinOp::Glob => Ok(Some(SqlBaseType::Bool)),
                SqlBinOp::Eq
                | SqlBinOp::Ne
                | SqlBinOp::Lt
                | SqlBinOp::Le
                | SqlBinOp::Gt
                | SqlBinOp::Ge => {
                    if let (Some(a), Some(b)) = (lt, rt)
                        && !types_comparable_in_sql(a, b, lhs, rhs)
                    {
                        return Err(Error::new(format!(
                            "CHECK 制約内の型が一致しません: {} と {} は比較できません",
                            a.hibana_type_name(),
                            b.hibana_type_name()
                        ))
                        .at(expr.span));
                    }
                    Ok(Some(SqlBaseType::Bool))
                }
            }
        }
        SqlExprKind::IsNull { expr: inner, .. } => {
            let _ = validate_check_expr(table_name, cols, inner)?;
            Ok(Some(SqlBaseType::Bool))
        }
        SqlExprKind::Between {
            expr: target,
            low,
            high,
            ..
        } => {
            let tt = validate_check_expr(table_name, cols, target)?;
            let lt = validate_check_expr(table_name, cols, low)?;
            let ht = validate_check_expr(table_name, cols, high)?;
            if let (Some(a), Some(b)) = (tt, lt)
                && !types_comparable_in_sql(a, b, target, low)
            {
                return Err(Error::new("BETWEEN 下限の型が一致しません").at(low.span));
            }
            if let (Some(a), Some(c)) = (tt, ht)
                && !types_comparable_in_sql(a, c, target, high)
            {
                return Err(Error::new("BETWEEN 上限の型が一致しません").at(high.span));
            }
            Ok(Some(SqlBaseType::Bool))
        }
        SqlExprKind::InList {
            expr: target, list, ..
        } => {
            let tt = validate_check_expr(table_name, cols, target)?;
            for item in list {
                let it = validate_check_expr(table_name, cols, item)?;
                if let (Some(a), Some(b)) = (tt, it)
                    && !types_comparable_in_sql(a, b, target, item)
                {
                    return Err(Error::new("IN (...) 要素の型が一致しません").at(item.span));
                }
            }
            Ok(Some(SqlBaseType::Bool))
        }
        SqlExprKind::Call { name, args, .. } => {
            for a in args {
                let _ = validate_check_expr(table_name, cols, a)?;
            }
            let up = name.to_ascii_uppercase();
            if matches!(
                up.as_str(),
                "LENGTH" | "CHAR_LENGTH" | "CHARACTER_LENGTH" | "OCTET_LENGTH"
            ) {
                Ok(Some(SqlBaseType::Int))
            } else {
                Ok(None)
            }
        }
        SqlExprKind::Cast {
            expr: inner,
            target_ty,
        } => {
            let _ = validate_check_expr(table_name, cols, inner)?;
            Ok(Some(*target_ty))
        }
        SqlExprKind::Case {
            operand,
            branches,
            else_expr,
        } => {
            if let Some(op) = operand {
                let _ = validate_check_expr(table_name, cols, op)?;
            }
            for (w, t) in branches {
                let _ = validate_check_expr(table_name, cols, w)?;
                let _ = validate_check_expr(table_name, cols, t)?;
            }
            if let Some(el) = else_expr {
                let _ = validate_check_expr(table_name, cols, el)?;
            }
            Ok(None)
        }
        SqlExprKind::InSubquery { .. }
        | SqlExprKind::Exists { .. }
        | SqlExprKind::ScalarSubquery(_) => {
            Err(Error::new("CHECK 制約内に副問合せは使用できません").at(expr.span))
        }
    }
}

pub(crate) fn types_comparable_in_sql(
    a: SqlBaseType,
    b: SqlBaseType,
    lhs: &SqlExpr,
    rhs: &SqlExpr,
) -> bool {
    if a == b || (a.is_numeric() && b.is_numeric()) {
        return true;
    }
    if a == SqlBaseType::Bool && matches!(rhs.kind, SqlExprKind::Int(0 | 1)) {
        return true;
    }
    if b == SqlBaseType::Bool && matches!(lhs.kind, SqlExprKind::Int(0 | 1)) {
        return true;
    }
    false
}

fn check_mentions_only_col(expr: &SqlExpr, col_name: &str) -> bool {
    let mut mentioned = Vec::new();
    collect_mentioned_cols(expr, &mut mentioned);
    mentioned.len() == 1 && mentioned[0].eq_ignore_ascii_case(col_name)
}

pub(crate) fn collect_mentioned_cols(expr: &SqlExpr, out: &mut Vec<String>) {
    match &expr.kind {
        SqlExprKind::Col { name, .. } => {
            if !out.iter().any(|c| c.eq_ignore_ascii_case(name)) {
                out.push(name.clone());
            }
        }
        SqlExprKind::Unary { expr: inner, .. }
        | SqlExprKind::IsNull { expr: inner, .. }
        | SqlExprKind::Cast { expr: inner, .. } => collect_mentioned_cols(inner, out),
        SqlExprKind::Binary { lhs, rhs, .. } => {
            collect_mentioned_cols(lhs, out);
            collect_mentioned_cols(rhs, out);
        }
        SqlExprKind::Between {
            expr: e, low, high, ..
        } => {
            collect_mentioned_cols(e, out);
            collect_mentioned_cols(low, out);
            collect_mentioned_cols(high, out);
        }
        SqlExprKind::InList { expr: e, list, .. } => {
            collect_mentioned_cols(e, out);
            for x in list {
                collect_mentioned_cols(x, out);
            }
        }
        SqlExprKind::Call { args, .. } => {
            for a in args {
                collect_mentioned_cols(a, out);
            }
        }
        SqlExprKind::Case {
            operand,
            branches,
            else_expr,
        } => {
            if let Some(op) = operand {
                collect_mentioned_cols(op, out);
            }
            for (w, t) in branches {
                collect_mentioned_cols(w, out);
                collect_mentioned_cols(t, out);
            }
            if let Some(el) = else_expr {
                collect_mentioned_cols(el, out);
            }
        }
        _ => {}
    }
}

fn rename_col_in_expr(expr: &mut SqlExpr, old_name: &str, new_name: &str) {
    match &mut expr.kind {
        SqlExprKind::Col { name, .. } if name.eq_ignore_ascii_case(old_name) => {
            *name = new_name.to_string();
        }
        SqlExprKind::Unary { expr: inner, .. }
        | SqlExprKind::IsNull { expr: inner, .. }
        | SqlExprKind::Cast { expr: inner, .. } => rename_col_in_expr(inner, old_name, new_name),
        SqlExprKind::Binary { lhs, rhs, .. } => {
            rename_col_in_expr(lhs, old_name, new_name);
            rename_col_in_expr(rhs, old_name, new_name);
        }
        SqlExprKind::Between {
            expr: e, low, high, ..
        } => {
            rename_col_in_expr(e, old_name, new_name);
            rename_col_in_expr(low, old_name, new_name);
            rename_col_in_expr(high, old_name, new_name);
        }
        SqlExprKind::InList { expr: e, list, .. } => {
            rename_col_in_expr(e, old_name, new_name);
            for x in list {
                rename_col_in_expr(x, old_name, new_name);
            }
        }
        SqlExprKind::Call { args, .. } => {
            for a in args {
                rename_col_in_expr(a, old_name, new_name);
            }
        }
        _ => {}
    }
}

/// `snake_case` を `PascalCase` へ変換する（例: `order_items` -> `OrderItems`）。
pub(crate) fn to_pascal_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for part in s.split('_').filter(|p| !p.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() { "Row".into() } else { out }
}
