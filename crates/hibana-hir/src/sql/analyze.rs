//! SQL クエリの静的型検査・スコープ解決・`LEFT JOIN` NULL 昇格・バインド引数型推論。

use super::ast::{
    BindKind, CteDef, DeleteStmt, FromClause, InsertSource, InsertStmt, JoinCond, JoinKind,
    QueryMode, SelectStmt, SqlBaseType, SqlExpr, SqlQueryBody, SqlQueryStmt, TableFactor,
    UpdateStmt,
};
use super::check_refine::{
    base_type_expr, column_non_null_type_expr, non_negative_int_type, wrap_option_type,
};
use super::schema::{ColumnSchema, SchemaCatalog};
use super::table_check_refine::{append_param_refinement, extract_insert_multi_col_param_preds};
use hibana_span::{Error, R, Span};
use hibana_syntax::lexer::{SyntaxContext, lex_with_origin};
use hibana_syntax::parser::parse_tokens;
use hibana_syntax::{Expr, ExprKind, Item, TypeExpr, TypeExprKind};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub(crate) struct AnalyzedColumn {
    pub name: String,
    pub raw_key: String,
    pub base_ty: SqlBaseType,
    pub nullable: bool,
    pub non_null_ty: TypeExpr,
    /// 元テーブルとカラム名 `(table_lower, col_lower)`（`CHECK` 細分化を引き継いだ直接射影列のみ保持）。
    pub origin_table_col: Option<(String, String)>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub(crate) struct AnalyzedParam {
    pub name: String,
    pub base_ty: SqlBaseType,
    pub nullable: bool,
    pub hibana_ty: TypeExpr,
}

#[derive(Debug, Clone)]
pub(crate) struct AnalyzedQuery {
    pub fn_name: String,
    pub fn_span: Span,
    pub mode: QueryMode,
    pub explicit_row_name: Option<(String, Span)>,
    pub primary_table: Option<String>,
    pub rewritten_sql: String,
    pub params: Vec<AnalyzedParam>,
    pub bind_param_indices: Vec<usize>,
    pub projections: Vec<AnalyzedColumn>,
}

#[derive(Debug, Clone)]
pub(crate) struct RelationCol {
    pub name: String,
    pub base_ty: SqlBaseType,
    pub nullable: bool,
    pub non_null_ty: TypeExpr,
    pub origin_table_col: Option<(String, String)>,
}

#[derive(Debug, Clone)]
pub(crate) struct RelationScope {
    pub alias: String,
    pub force_nullable: bool,
    pub cols: Vec<RelationCol>,
}

#[derive(Debug, Clone)]
pub(crate) struct ParamSlot {
    pub name: String,
    pub first_span: Span,
    pub inferred_base: Option<(SqlBaseType, Span)>,
    pub refined_ty: Option<TypeExpr>,
    pub requires_nullable: bool,
    pub explicit: Option<(TypeExpr, SqlBaseType, bool, Span)>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ExprTy {
    pub base: Option<SqlBaseType>,
    pub nullable: bool,
}

pub(crate) struct QueryAnalyzer<'a> {
    pub(crate) catalog: &'a SchemaCatalog,
    pub(crate) ctx: SyntaxContext,
    pub(crate) ctes: HashMap<String, Vec<RelationCol>>,
    pub(crate) outer_scopes: Vec<Vec<RelationScope>>,
    pub(crate) param_slots: Vec<ParamSlot>,
    pub(crate) bind_to_param: Vec<usize>,
}

pub(crate) fn analyze_query_stmt(
    catalog: &SchemaCatalog,
    q: &SqlQueryStmt,
    ctx: SyntaxContext,
) -> R<AnalyzedQuery> {
    let Some((fn_name, mode, fn_span)) = q.annotations.query_name.clone() else {
        return Err(Error::new(
            "クエリ文には直前に '-- name: <関数名> :<one|many|exec|scalar>' アノテーションが必要です",
        )
        .at(q.span));
    };

    // バインドプレースホルダを出現順で論理引数へ束ねる
    let mut param_slots: Vec<ParamSlot> = Vec::new();
    let mut named_idx: HashMap<String, usize> = HashMap::new();
    let mut bind_to_param = Vec::with_capacity(q.binds.len());
    let used_names: HashSet<String> = q
        .binds
        .iter()
        .filter_map(|b| match &b.kind {
            BindKind::Named(n) => Some(n.clone()),
            BindKind::Positional => None,
        })
        .collect();
    let mut pos_seq = 1usize;

    for b in &q.binds {
        match &b.kind {
            BindKind::Named(name) => {
                if let Some(&idx) = named_idx.get(name) {
                    bind_to_param.push(idx);
                } else {
                    let idx = param_slots.len();
                    named_idx.insert(name.clone(), idx);
                    param_slots.push(ParamSlot {
                        name: name.clone(),
                        first_span: b.span,
                        inferred_base: None,
                        refined_ty: None,
                        requires_nullable: false,
                        explicit: None,
                    });
                    bind_to_param.push(idx);
                }
            }
            BindKind::Positional => {
                let pname = loop {
                    let cand = format!("p{pos_seq}");
                    pos_seq += 1;
                    if !used_names.contains(&cand) {
                        break cand;
                    }
                };
                let idx = param_slots.len();
                param_slots.push(ParamSlot {
                    name: pname,
                    first_span: b.span,
                    inferred_base: None,
                    refined_ty: None,
                    requires_nullable: false,
                    explicit: None,
                });
                bind_to_param.push(idx);
            }
        }
    }

    // `-- param: <name> <Type>` 明示型注釈の解析
    for (pname, pty_src, psp) in &q.annotations.param_types {
        let Some(slot) = param_slots.iter_mut().find(|s| s.name == *pname) else {
            return Err(Error::new(format!(
                "'-- param: {pname}' に対応するバインド引数がクエリ内に存在しません"
            ))
            .at(*psp));
        };
        let (parsed_ty, base, is_opt) = parse_param_hibana_type(pty_src, ctx, *psp)?;
        slot.explicit = Some((parsed_ty, base, is_opt, *psp));
    }

    let mut analyzer = QueryAnalyzer {
        catalog,
        ctx,
        ctes: HashMap::new(),
        outer_scopes: Vec::new(),
        param_slots,
        bind_to_param,
    };

    for cte in &q.ctes {
        analyzer.register_cte(cte)?;
    }

    let (projections, primary_table, has_projection) = match &q.body {
        SqlQueryBody::Select(sel) => {
            let primary = extract_primary_table_from_select(sel);
            let cols = analyzer.analyze_select(sel, mode != QueryMode::Scalar)?;
            (cols, primary, true)
        }
        SqlQueryBody::Insert(ins) => {
            let has_ret = !ins.returning.is_empty();
            let cols = analyzer.analyze_insert(ins, mode != QueryMode::Scalar)?;
            (cols, Some(ins.table.clone()), has_ret)
        }
        SqlQueryBody::Update(upd) => {
            let has_ret = !upd.returning.is_empty();
            let cols = analyzer.analyze_update(upd, mode != QueryMode::Scalar)?;
            (cols, Some(upd.table.clone()), has_ret)
        }
        SqlQueryBody::Delete(del) => {
            let has_ret = !del.returning.is_empty();
            let cols = analyzer.analyze_delete(del, mode != QueryMode::Scalar)?;
            (cols, Some(del.table.clone()), has_ret)
        }
    };

    match (mode, has_projection) {
        (QueryMode::Exec, true) if matches!(q.body, SqlQueryBody::Select(_)) => {
            return Err(Error::new(
                "SELECT クエリには :one, :many, :scalar のいずれかを指定してください",
            )
            .at(fn_span));
        }
        (QueryMode::One | QueryMode::Many | QueryMode::Scalar, false) => {
            return Err(
                Error::new("RETURNING 句のない更新文には :exec を指定してください").at(fn_span),
            );
        }
        (QueryMode::Scalar, true) if projections.len() != 1 => {
            return Err(Error::new(format!(
                ":scalar クエリの射影カラムは 1 列である必要があります（実際: {} 列）",
                projections.len()
            ))
            .at(fn_span));
        }
        _ => {}
    }

    let mut params = Vec::with_capacity(analyzer.param_slots.len());
    for slot in analyzer.param_slots {
        if let Some((exp_ty, exp_base, exp_opt, exp_sp)) = slot.explicit {
            if let Some((inf_base, _)) = slot.inferred_base
                && inf_base != exp_base
                && !(inf_base.is_numeric() && exp_base.is_numeric())
            {
                return Err(Error::new(format!(
                    "'-- param: {}' の型 ({}) がクエリ内の使用箇所 ({}) と一致しません",
                    slot.name,
                    exp_base.hibana_type_name(),
                    inf_base.hibana_type_name()
                ))
                .at(exp_sp));
            }
            params.push(AnalyzedParam {
                name: slot.name,
                base_ty: exp_base,
                nullable: exp_opt,
                hibana_ty: exp_ty,
            });
            continue;
        }

        let Some((base_ty, _)) = slot.inferred_base else {
            return Err(Error::new(format!(
                "バインド引数 '{}' の型を推論できません（'-- param: {} <型>' で明示してください）",
                slot.name, slot.name
            ))
            .at(slot.first_span));
        };
        let non_null_ty = slot
            .refined_ty
            .unwrap_or_else(|| base_type_expr(base_ty, ctx, slot.first_span));
        let hibana_ty = if slot.requires_nullable {
            wrap_option_type(non_null_ty, ctx, slot.first_span)
        } else {
            non_null_ty
        };
        params.push(AnalyzedParam {
            name: slot.name,
            base_ty,
            nullable: slot.requires_nullable,
            hibana_ty,
        });
    }

    Ok(AnalyzedQuery {
        fn_name,
        fn_span,
        mode,
        explicit_row_name: q.annotations.row_name.clone(),
        primary_table,
        rewritten_sql: q.rewritten_sql.clone(),
        params,
        bind_param_indices: analyzer.bind_to_param,
        projections,
    })
}

impl<'a> QueryAnalyzer<'a> {
    fn register_cte(&mut self, cte: &CteDef) -> R<()> {
        let key = cte.name.to_ascii_lowercase();
        if self.ctes.contains_key(&key) {
            return Err(Error::new(format!("CTE 名 '{}' が重複しています", cte.name)).at(cte.span));
        }
        let cols = self.analyze_select(&cte.query, false)?;
        if !cte.col_aliases.is_empty() && cte.col_aliases.len() != cols.len() {
            return Err(Error::new(format!(
                "CTE '{}' の列エイリアス数 ({}) と射影列数 ({}) が一致しません",
                cte.name,
                cte.col_aliases.len(),
                cols.len()
            ))
            .at(cte.span));
        }
        let mut rel_cols = Vec::with_capacity(cols.len());
        for (i, c) in cols.into_iter().enumerate() {
            let cname = cte
                .col_aliases
                .get(i)
                .map(|(a, _)| a.clone())
                .unwrap_or(c.name);
            rel_cols.push(RelationCol {
                name: cname,
                base_ty: c.base_ty,
                nullable: c.nullable,
                non_null_ty: c.non_null_ty,
                origin_table_col: None,
            });
        }
        self.ctes.insert(key, rel_cols);
        Ok(())
    }

    pub(crate) fn analyze_select(
        &mut self,
        sel: &SelectStmt,
        require_field_names: bool,
    ) -> R<Vec<AnalyzedColumn>> {
        let rels = match &sel.from {
            Some(from) => self.build_from_scopes(from)?,
            None => Vec::new(),
        };

        if let Some(w) = &sel.where_expr {
            self.check_bool_clause(w, &rels, &[], false, "WHERE")?;
        }

        let projections = self.resolve_select_items(&sel.items, &rels, require_field_names)?;
        let alias_cols: Vec<RelationCol> = projections
            .iter()
            .filter(|p| !p.name.is_empty())
            .map(|p| RelationCol {
                name: p.name.clone(),
                base_ty: p.base_ty,
                nullable: p.nullable,
                non_null_ty: p.non_null_ty.clone(),
                origin_table_col: p.origin_table_col.clone(),
            })
            .collect();

        for g in &sel.group_by {
            let _ = self.infer_expr(g, &rels, &alias_cols, false, None)?;
        }
        if let Some(h) = &sel.having {
            self.check_bool_clause(h, &rels, &alias_cols, true, "HAVING")?;
        }
        for o in &sel.order_by {
            let _ = self.infer_expr(o, &rels, &alias_cols, true, None)?;
        }
        if let Some(lim) = &sel.limit {
            self.check_limit_offset_expr(lim, &rels, "LIMIT")?;
        }
        if let Some(off) = &sel.offset {
            self.check_limit_offset_expr(off, &rels, "OFFSET")?;
        }
        if let Some(comp) = &sel.compound {
            let rhs_cols = self.analyze_select(comp, require_field_names)?;
            if rhs_cols.len() != projections.len() {
                return Err(Error::new(format!(
                    "UNION / 複合 SELECT の列数が一致しません（左: {}, 右: {}）",
                    projections.len(),
                    rhs_cols.len()
                ))
                .at(comp.span));
            }
            for (l, r) in projections.iter().zip(&rhs_cols) {
                if l.base_ty != r.base_ty && !(l.base_ty.is_numeric() && r.base_ty.is_numeric()) {
                    return Err(Error::new(format!(
                        "UNION / 複合 SELECT の列 '{}' の型が一致しません（{} と {}）",
                        l.name,
                        l.base_ty.hibana_type_name(),
                        r.base_ty.hibana_type_name()
                    ))
                    .at(r.span));
                }
            }
        }
        Ok(projections)
    }

    fn build_from_scopes(&mut self, from: &FromClause) -> R<Vec<RelationScope>> {
        let mut rels = vec![self.build_table_factor(&from.head, false)?];
        for join in &from.joins {
            let rhs_nullable = matches!(join.kind, JoinKind::Left | JoinKind::Full);
            if matches!(join.kind, JoinKind::Right | JoinKind::Full) {
                for r in &mut rels {
                    r.force_nullable = true;
                }
            }
            let rhs = self.build_table_factor(&join.factor, rhs_nullable)?;
            if rels
                .iter()
                .any(|r| r.alias.eq_ignore_ascii_case(&rhs.alias))
            {
                return Err(Error::new(format!(
                    "FROM / JOIN 内でテーブル名または別名 '{}' が重複しています",
                    rhs.alias
                ))
                .at(join.span));
            }
            match &join.cond {
                JoinCond::None => {
                    rels.push(rhs);
                }
                JoinCond::On(cond) => {
                    rels.push(rhs);
                    self.check_bool_clause(cond, &rels, &[], false, "JOIN ON")?;
                }
                JoinCond::Using(ucols) => {
                    for (uc, usp) in ucols {
                        let left_hit = rels
                            .iter()
                            .find_map(|r| r.cols.iter().find(|c| c.name.eq_ignore_ascii_case(uc)));
                        let right_hit = rhs.cols.iter().find(|c| c.name.eq_ignore_ascii_case(uc));
                        match (left_hit, right_hit) {
                            (Some(lc), Some(rc)) => {
                                if lc.base_ty != rc.base_ty
                                    && !(lc.base_ty.is_numeric() && rc.base_ty.is_numeric())
                                {
                                    return Err(Error::new(format!(
                                        "JOIN USING カラム '{uc}' の型が一致しません"
                                    ))
                                    .at(*usp));
                                }
                            }
                            _ => {
                                return Err(Error::new(format!(
                                    "JOIN USING で指定されたカラム '{uc}' が両側のテーブルに存在しません"
                                ))
                                .at(*usp));
                            }
                        }
                    }
                    rels.push(rhs);
                }
            }
        }
        Ok(rels)
    }

    fn build_table_factor(
        &mut self,
        factor: &TableFactor,
        force_nullable: bool,
    ) -> R<RelationScope> {
        match factor {
            TableFactor::Table { name, alias, span } => {
                let exposed = alias.clone().unwrap_or_else(|| name.clone());
                if let Some(cte_cols) = self.ctes.get(&name.to_ascii_lowercase()) {
                    return Ok(RelationScope {
                        alias: exposed,
                        force_nullable,
                        cols: cte_cols.clone(),
                    });
                }
                let Some(tbl) = self.catalog.find_table(name) else {
                    return Err(Error::new(format!("未定義のテーブル: '{name}'")).at(*span));
                };
                let cols = self.relation_cols_for_table(&tbl.name, &tbl.columns);
                Ok(RelationScope {
                    alias: exposed,
                    force_nullable,
                    cols,
                })
            }
            TableFactor::Subquery { query, alias, .. } => {
                let sub_cols = self.analyze_select(query, true)?;
                let cols = sub_cols
                    .into_iter()
                    .map(|c| RelationCol {
                        name: c.name,
                        base_ty: c.base_ty,
                        nullable: c.nullable,
                        non_null_ty: c.non_null_ty,
                        origin_table_col: None,
                    })
                    .collect();
                Ok(RelationScope {
                    alias: alias.clone(),
                    force_nullable,
                    cols,
                })
            }
        }
    }

    fn relation_cols_for_table(
        &self,
        table_name: &str,
        columns: &[ColumnSchema],
    ) -> Vec<RelationCol> {
        let t_low = table_name.to_ascii_lowercase();
        columns
            .iter()
            .map(|c| RelationCol {
                name: c.name.clone(),
                base_ty: c.base_ty,
                nullable: !c.not_null,
                non_null_ty: column_non_null_type_expr(c, self.ctx),
                origin_table_col: Some((t_low.clone(), c.name.to_ascii_lowercase())),
            })
            .collect()
    }

    fn analyze_insert(&mut self, ins: &InsertStmt, require_names: bool) -> R<Vec<AnalyzedColumn>> {
        let Some(tbl) = self.catalog.find_table(&ins.table) else {
            return Err(Error::new(format!("未定義のテーブル: '{}'", ins.table)).at(ins.table_span));
        };

        let target_cols: Vec<&ColumnSchema> = if let Some(explicit_cols) = &ins.columns {
            let mut seen = HashSet::new();
            let mut resolved = Vec::with_capacity(explicit_cols.len());
            for (cname, csp) in explicit_cols {
                let Some(col) = tbl.find_col(cname) else {
                    return Err(Error::new(format!(
                        "テーブル '{}' にカラム '{cname}' は存在しません",
                        ins.table
                    ))
                    .at(*csp));
                };
                if !seen.insert(col.name.to_ascii_lowercase()) {
                    return Err(Error::new(format!(
                        "INSERT 対象カラム '{cname}' が重複しています"
                    ))
                    .at(*csp));
                }
                resolved.push(col);
            }
            resolved
        } else {
            tbl.columns.iter().collect()
        };

        // DEFAULT も PRIMARY KEY もない NOT NULL カラムの挿入漏れ検査
        for c in &tbl.columns {
            if c.not_null
                && !c.has_default
                && !c.is_primary_key
                && !target_cols
                    .iter()
                    .any(|tc| tc.name.eq_ignore_ascii_case(&c.name))
            {
                return Err(Error::new(format!(
                    "テーブル '{}' の NOT NULL カラム '{}'（DEFAULT なし）が INSERT 対象列に含まれていません",
                    ins.table, c.name
                ))
                .at(ins.span));
            }
        }

        match &ins.source {
            InsertSource::Values(rows) => {
                for (vals, row_sp) in rows {
                    if vals.len() != target_cols.len() {
                        return Err(Error::new(format!(
                            "INSERT の対象カラム数 ({}) と VALUES の要素数 ({}) が一致しません",
                            target_cols.len(),
                            vals.len()
                        ))
                        .at(*row_sp));
                    }
                    for (val_expr, col) in vals.iter().zip(&target_cols) {
                        self.check_column_write_value(&ins.table, col, val_expr, &[])?;
                    }
                }
                if rows.len() == 1 && !tbl.table_checks.is_empty() {
                    let names_nulls: Vec<(String, bool)> = self
                        .param_slots
                        .iter()
                        .map(|s| {
                            let is_null = s.explicit.as_ref().is_some_and(|(_, _, opt, _)| *opt)
                                || s.requires_nullable;
                            (s.name.clone(), is_null)
                        })
                        .collect();
                    for (pidx, pred) in extract_insert_multi_col_param_preds(
                        tbl,
                        &target_cols,
                        &rows[0].0,
                        &self.bind_to_param,
                        &names_nulls,
                        self.ctx,
                    ) {
                        let slot = &mut self.param_slots[pidx];
                        if slot.explicit.is_none()
                            && let Some((bt, _)) = slot.inferred_base
                        {
                            let base_t = slot
                                .refined_ty
                                .take()
                                .unwrap_or_else(|| base_type_expr(bt, self.ctx, slot.first_span));
                            slot.refined_ty =
                                Some(append_param_refinement(base_t, &slot.name, pred, self.ctx));
                        }
                    }
                }
            }
            InsertSource::Select(sel) => {
                let sel_cols = self.analyze_select(sel, false)?;
                if sel_cols.len() != target_cols.len() {
                    return Err(Error::new(format!(
                        "INSERT の対象カラム数 ({}) と SELECT の射影列数 ({}) が一致しません",
                        target_cols.len(),
                        sel_cols.len()
                    ))
                    .at(sel.span));
                }
                for (sc, tc) in sel_cols.iter().zip(&target_cols) {
                    if sc.base_ty != tc.base_ty
                        && !(sc.base_ty.is_numeric() && tc.base_ty.is_numeric())
                    {
                        return Err(Error::new(format!(
                            "INSERT カラム '{}' ({}) と SELECT 射影列 ({}) の型が一致しません",
                            tc.name,
                            tc.base_ty.hibana_type_name(),
                            sc.base_ty.hibana_type_name()
                        ))
                        .at(sc.span));
                    }
                }
            }
        }

        let base_rel = RelationScope {
            alias: ins.alias.clone().unwrap_or_else(|| tbl.name.clone()),
            force_nullable: false,
            cols: self.relation_cols_for_table(&tbl.name, &tbl.columns),
        };

        if let Some(oc) = &ins.on_conflict {
            let excl_rel = RelationScope {
                alias: "excluded".into(),
                force_nullable: false,
                cols: base_rel.cols.clone(),
            };
            let oc_rels = vec![base_rel.clone(), excl_rel];
            for (cname, csp, val_expr) in &oc.assignments {
                let Some(col) = tbl.find_col(cname) else {
                    return Err(Error::new(format!(
                        "テーブル '{}' にカラム '{cname}' は存在しません",
                        ins.table
                    ))
                    .at(*csp));
                };
                self.check_column_write_value(&ins.table, col, val_expr, &oc_rels)?;
            }
            if let Some(w) = &oc.where_expr {
                self.check_bool_clause(w, &oc_rels, &[], false, "ON CONFLICT WHERE")?;
            }
        }

        if ins.returning.is_empty() {
            Ok(Vec::new())
        } else {
            self.resolve_select_items(&ins.returning, &[base_rel], require_names)
        }
    }

    fn analyze_update(&mut self, upd: &UpdateStmt, require_names: bool) -> R<Vec<AnalyzedColumn>> {
        let Some(tbl) = self.catalog.find_table(&upd.table) else {
            return Err(Error::new(format!("未定義のテーブル: '{}'", upd.table)).at(upd.table_span));
        };
        let mut rels = vec![RelationScope {
            alias: upd.alias.clone().unwrap_or_else(|| tbl.name.clone()),
            force_nullable: false,
            cols: self.relation_cols_for_table(&tbl.name, &tbl.columns),
        }];
        if upd.alias.is_some() {
            rels.push(RelationScope {
                alias: tbl.name.clone(),
                force_nullable: false,
                cols: self.relation_cols_for_table(&tbl.name, &tbl.columns),
            });
        }
        let scope_for_lookup = &rels[..1];

        for (cname, csp, val_expr) in &upd.assignments {
            let Some(col) = tbl.find_col(cname) else {
                return Err(Error::new(format!(
                    "テーブル '{}' にカラム '{cname}' は存在しません",
                    upd.table
                ))
                .at(*csp));
            };
            self.check_column_write_value(&upd.table, col, val_expr, scope_for_lookup)?;
        }
        if let Some(w) = &upd.where_expr {
            self.check_bool_clause(w, scope_for_lookup, &[], false, "WHERE")?;
        }
        if upd.returning.is_empty() {
            Ok(Vec::new())
        } else {
            self.resolve_select_items(&upd.returning, scope_for_lookup, require_names)
        }
    }

    fn analyze_delete(&mut self, del: &DeleteStmt, require_names: bool) -> R<Vec<AnalyzedColumn>> {
        let Some(tbl) = self.catalog.find_table(&del.table) else {
            return Err(Error::new(format!("未定義のテーブル: '{}'", del.table)).at(del.table_span));
        };
        let rels = vec![RelationScope {
            alias: del.alias.clone().unwrap_or_else(|| tbl.name.clone()),
            force_nullable: false,
            cols: self.relation_cols_for_table(&tbl.name, &tbl.columns),
        }];
        if let Some(w) = &del.where_expr {
            self.check_bool_clause(w, &rels, &[], false, "WHERE")?;
        }
        if del.returning.is_empty() {
            Ok(Vec::new())
        } else {
            self.resolve_select_items(&del.returning, &rels, require_names)
        }
    }

    fn check_limit_offset_expr(
        &mut self,
        expr: &SqlExpr,
        rels: &[RelationScope],
        clause: &str,
    ) -> R<()> {
        if let super::ast::SqlExprKind::Bind(bidx) = expr.kind {
            let pidx = self.bind_to_param[bidx];
            let pname = self.param_slots[pidx].name.clone();
            let ref_ty = non_negative_int_type(&pname, self.ctx, expr.span);
            self.constrain_bind(bidx, SqlBaseType::Int, Some(ref_ty), false, expr.span)?;
            return Ok(());
        }
        let ety = self.infer_expr(expr, rels, &[], false, Some(SqlBaseType::Int))?;
        if let Some(bt) = ety.base
            && bt != SqlBaseType::Int
        {
            return Err(Error::new(format!(
                "{clause} 句には整数型が必要です（実際: {}）",
                bt.hibana_type_name()
            ))
            .at(expr.span));
        }
        Ok(())
    }
}

fn extract_primary_table_from_select(sel: &SelectStmt) -> Option<String> {
    let from = sel.from.as_ref()?;
    if !from.joins.is_empty() {
        return None;
    }
    match &from.head {
        TableFactor::Table { name, .. } => Some(name.clone()),
        TableFactor::Subquery { .. } => None,
    }
}

fn parse_param_hibana_type(
    ty_src: &str,
    ctx: SyntaxContext,
    span: Span,
) -> R<(TypeExpr, SqlBaseType, bool)> {
    let wrapper = format!("fn __sql_param(x: {ty_src}) {{}}");
    let tokens = lex_with_origin(&wrapper, span.source, ctx.origin_mod)
        .map_err(|e| Error::new(format!("'-- param:' の型構文エラー: {}", e.msg)).at(span))?;
    let prog = parse_tokens(&tokens)
        .map_err(|e| Error::new(format!("'-- param:' の型構文エラー: {}", e.msg)).at(span))?;
    let Some(Item::Fn(fdecl)) = prog.items.into_iter().next() else {
        return Err(Error::new("'-- param:' の型解析に失敗しました").at(span));
    };
    let Some((_, _, mut parsed_ty)) = fdecl.params.into_iter().next() else {
        return Err(Error::new("'-- param:' の型解析に失敗しました").at(span));
    };
    retag_type_span(&mut parsed_ty, span);
    let (base, is_opt) = classify_hibana_sql_type(&parsed_ty, span)?;
    Ok((parsed_ty, base, is_opt))
}

fn classify_hibana_sql_type(ty: &TypeExpr, span: Span) -> R<(SqlBaseType, bool)> {
    match &ty.kind {
        TypeExprKind::Named { name, args, .. } if name == "Option" && args.len() == 1 => {
            let (inner_base, inner_opt) = classify_hibana_sql_type(&args[0], span)?;
            if inner_opt {
                return Err(Error::new(
                    "'-- param:' に二重の Option<Option<...>> は指定できません",
                )
                .at(span));
            }
            Ok((inner_base, true))
        }
        TypeExprKind::Refine { base, .. } => classify_hibana_sql_type(base, span),
        TypeExprKind::Named { name, args, .. } => match name.as_str() {
            "int" if args.is_empty() => Ok((SqlBaseType::Int, false)),
            "bool" if args.is_empty() => Ok((SqlBaseType::Bool, false)),
            "float" if args.is_empty() => Ok((SqlBaseType::Float, false)),
            "String" if args.is_empty() => Ok((SqlBaseType::Text, false)),
            "Vec" if args.len() == 1 => match &args[0].kind {
                TypeExprKind::Named { name: el, .. } if el == "Byte" => {
                    Ok((SqlBaseType::Blob, false))
                }
                _ => Err(
                    Error::new("'-- param:' の Vec 型は Vec<Byte>（BLOB）のみ対応しています")
                        .at(span),
                ),
            },
            _ => Err(Error::new(format!(
                "'-- param:' で未対応の SQL パラメータ型 '{name}' です"
            ))
            .at(span)),
        },
        TypeExprKind::Fn { .. } => Err(Error::new("'-- param:' に関数型は指定できません").at(span)),
    }
}

fn retag_type_span(ty: &mut TypeExpr, span: Span) {
    ty.span = span;
    match &mut ty.kind {
        TypeExprKind::Named { args, .. } => {
            for a in args {
                retag_type_span(a, span);
            }
        }
        TypeExprKind::Fn { params, ret, .. } => {
            for p in params {
                retag_type_span(p, span);
            }
            retag_type_span(ret, span);
        }
        TypeExprKind::Refine { base, pred, .. } => {
            retag_type_span(base, span);
            retag_expr_span(pred, span);
        }
    }
}

fn retag_expr_span(expr: &mut Expr, span: Span) {
    expr.span = span;
    match &mut expr.kind {
        ExprKind::Unary { expr: x, .. } => retag_expr_span(x, span),
        ExprKind::Binary { lhs, rhs, .. } => {
            retag_expr_span(lhs, span);
            retag_expr_span(rhs, span);
        }
        ExprKind::PathCall {
            type_args, args, ..
        } => {
            for t in type_args {
                retag_type_span(t, span);
            }
            for a in args {
                retag_expr_span(a, span);
            }
        }
        ExprKind::MethodCall {
            receiver,
            type_args,
            args,
            ..
        } => {
            retag_expr_span(receiver, span);
            for t in type_args {
                retag_type_span(t, span);
            }
            for a in args {
                retag_expr_span(a, span);
            }
        }
        _ => {}
    }
}
