//! SQL 式・射影列・二項演算・`CASE` 式の静的型検査。

use super::analyze::{AnalyzedColumn, ExprTy, QueryAnalyzer, RelationCol, RelationScope};
use super::ast::{SelectItem, SqlBaseType, SqlBinOp, SqlExpr, SqlExprKind, SqlUnaryOp};
use super::check_refine::{base_type_expr, column_non_null_type_expr};
use super::lexer::is_valid_hibana_ident;
use super::schema::{ColumnSchema, types_comparable_in_sql};
use hibana_span::{Error, R, Span};
use hibana_syntax::TypeExprKind;
use std::collections::HashSet;

impl<'a> QueryAnalyzer<'a> {
    pub(crate) fn resolve_select_items(
        &mut self,
        items: &[SelectItem],
        rels: &[RelationScope],
        require_field_names: bool,
    ) -> R<Vec<AnalyzedColumn>> {
        let mut out = Vec::new();
        let mut seen_names = HashSet::new();

        for item in items {
            match item {
                SelectItem::Wildcard(sp) => {
                    if rels.is_empty() {
                        return Err(
                            Error::new("FROM 句のない SELECT で '*' は使用できません").at(*sp)
                        );
                    }
                    for r in rels {
                        for c in &r.cols {
                            let nullable = c.nullable || r.force_nullable;
                            self.push_projected_col(
                                &mut out,
                                &mut seen_names,
                                require_field_names,
                                AnalyzedColumn {
                                    name: c.name.clone(),
                                    raw_key: c.name.clone(),
                                    base_ty: c.base_ty,
                                    nullable,
                                    non_null_ty: c.non_null_ty.clone(),
                                    origin_table_col: c.origin_table_col.clone(),
                                    span: *sp,
                                },
                            )?;
                        }
                    }
                }
                SelectItem::QualifiedWildcard(tname, sp) => {
                    let Some(r) = rels.iter().find(|r| r.alias.eq_ignore_ascii_case(tname)) else {
                        return Err(
                            Error::new(format!("未定義のテーブルまたは別名: '{tname}'")).at(*sp)
                        );
                    };
                    for c in &r.cols {
                        let nullable = c.nullable || r.force_nullable;
                        self.push_projected_col(
                            &mut out,
                            &mut seen_names,
                            require_field_names,
                            AnalyzedColumn {
                                name: c.name.clone(),
                                raw_key: c.name.clone(),
                                base_ty: c.base_ty,
                                nullable,
                                non_null_ty: c.non_null_ty.clone(),
                                origin_table_col: c.origin_table_col.clone(),
                                span: *sp,
                            },
                        )?;
                    }
                }
                SelectItem::Expr {
                    expr,
                    alias,
                    raw_label,
                    span,
                } => {
                    if let SqlExprKind::Col { table, name } = &expr.kind {
                        let resolved =
                            self.lookup_column(table.as_deref(), name, rels, &[], expr.span)?;
                        let field_name = alias
                            .as_ref()
                            .map(|(a, _)| a.clone())
                            .unwrap_or_else(|| resolved.name.clone());
                        let origin = if alias.is_none() || field_name == resolved.name {
                            resolved.origin_table_col.clone()
                        } else {
                            None
                        };
                        self.push_projected_col(
                            &mut out,
                            &mut seen_names,
                            require_field_names,
                            AnalyzedColumn {
                                name: field_name.clone(),
                                raw_key: field_name,
                                base_ty: resolved.base_ty,
                                nullable: resolved.nullable,
                                non_null_ty: resolved.non_null_ty,
                                origin_table_col: origin,
                                span: *span,
                            },
                        )?;
                        continue;
                    }

                    let ety = self.infer_expr(expr, rels, &[], true, None)?;
                    let Some(base_ty) = ety.base else {
                        return Err(Error::new(
                            "射影式の型を確定できません（CAST(... AS <型>) で型を明示してください）",
                        )
                        .at(expr.span));
                    };
                    let (field_name, raw_key) = match alias {
                        Some((a, asp)) => {
                            if require_field_names && !is_valid_hibana_ident(a) {
                                return Err(Error::new(format!(
                                    "射影列の別名 '{a}' は有効な識別子ではありません"
                                ))
                                .at(*asp));
                            }
                            (a.clone(), a.clone())
                        }
                        None => {
                            if require_field_names {
                                return Err(Error::new(format!(
                                    "式射影 '{raw_label}' には 'AS <別名>' を指定してください"
                                ))
                                .at(*span));
                            }
                            (String::new(), raw_label.clone())
                        }
                    };
                    let non_null_ty = base_type_expr(base_ty, self.ctx, *span);
                    self.push_projected_col(
                        &mut out,
                        &mut seen_names,
                        require_field_names,
                        AnalyzedColumn {
                            name: field_name,
                            raw_key,
                            base_ty,
                            nullable: ety.nullable,
                            non_null_ty,
                            origin_table_col: None,
                            span: *span,
                        },
                    )?;
                }
            }
        }
        Ok(out)
    }

    fn push_projected_col(
        &self,
        out: &mut Vec<AnalyzedColumn>,
        seen_names: &mut HashSet<String>,
        require_field_names: bool,
        col: AnalyzedColumn,
    ) -> R<()> {
        if require_field_names {
            if !is_valid_hibana_ident(&col.name) {
                return Err(Error::new(format!(
                    "射影カラム名 '{}' は Hibana 構造体フィールド名として使用できません（'AS <別名>' を指定してください）",
                    col.name
                ))
                .at(col.span));
            }
            if !seen_names.insert(col.name.clone()) {
                return Err(Error::new(format!(
                    "射影カラム名 '{}' が重複しています（'AS <別名>' で区別してください）",
                    col.name
                ))
                .at(col.span));
            }
        }
        out.push(col);
        Ok(())
    }

    pub(crate) fn check_column_write_value(
        &mut self,
        table_name: &str,
        col: &ColumnSchema,
        val_expr: &SqlExpr,
        rels: &[RelationScope],
    ) -> R<()> {
        if matches!(val_expr.kind, SqlExprKind::Null) {
            if col.not_null
                && !(col.is_primary_key && col.base_ty == SqlBaseType::Int && rels.is_empty())
            {
                return Err(Error::new(format!(
                    "テーブル '{table_name}' の NOT NULL カラム '{}' に NULL は指定できません",
                    col.name
                ))
                .at(val_expr.span));
            }
            return Ok(());
        }

        let col_refined_ty = column_non_null_type_expr(col, self.ctx);
        if let SqlExprKind::Bind(bidx) = val_expr.kind {
            let ref_opt = matches!(col_refined_ty.kind, TypeExprKind::Refine { .. })
                .then_some(col_refined_ty);
            self.constrain_bind(bidx, col.base_ty, ref_opt, !col.not_null, val_expr.span)?;
            return Ok(());
        }

        let ety = self.infer_expr(val_expr, rels, &[], false, Some(col.base_ty))?;
        if let Some(bt) = ety.base
            && !assignable_in_sql(col.base_ty, bt, val_expr)
        {
            return Err(Error::new(format!(
                "カラム '{}' ({}) に互換性のない型 ({}) は代入できません",
                col.name,
                col.base_ty.hibana_type_name(),
                bt.hibana_type_name()
            ))
            .at(val_expr.span));
        }
        Ok(())
    }

    pub(crate) fn check_bool_clause(
        &mut self,
        expr: &SqlExpr,
        rels: &[RelationScope],
        aliases: &[RelationCol],
        allow_agg: bool,
        clause_name: &str,
    ) -> R<()> {
        let ety = self.infer_expr(expr, rels, aliases, allow_agg, Some(SqlBaseType::Bool))?;
        if let Some(bt) = ety.base
            && matches!(bt, SqlBaseType::Text | SqlBaseType::Blob)
        {
            return Err(Error::new(format!(
                "{clause_name} 句の条件式に {} 型は使用できません",
                bt.hibana_type_name()
            ))
            .at(expr.span));
        }
        Ok(())
    }

    pub(crate) fn infer_expr(
        &mut self,
        expr: &SqlExpr,
        rels: &[RelationScope],
        aliases: &[RelationCol],
        allow_agg: bool,
        expected_base: Option<SqlBaseType>,
    ) -> R<ExprTy> {
        match &expr.kind {
            SqlExprKind::Null => Ok(ExprTy {
                base: expected_base,
                nullable: true,
            }),
            SqlExprKind::Int(_) => Ok(ExprTy {
                base: Some(SqlBaseType::Int),
                nullable: false,
            }),
            SqlExprKind::Float(_) => Ok(ExprTy {
                base: Some(SqlBaseType::Float),
                nullable: false,
            }),
            SqlExprKind::Bool(_) => Ok(ExprTy {
                base: Some(SqlBaseType::Bool),
                nullable: false,
            }),
            SqlExprKind::Str(_) => Ok(ExprTy {
                base: Some(SqlBaseType::Text),
                nullable: false,
            }),
            SqlExprKind::Blob => Ok(ExprTy {
                base: Some(SqlBaseType::Blob),
                nullable: false,
            }),
            SqlExprKind::Bind(bidx) => {
                if let Some(eb) = expected_base {
                    self.constrain_bind(*bidx, eb, None, false, expr.span)?;
                }
                let pidx = self.bind_to_param[*bidx];
                let slot = &self.param_slots[pidx];
                let base = slot
                    .explicit
                    .as_ref()
                    .map(|(_, b, _, _)| *b)
                    .or_else(|| slot.inferred_base.map(|(b, _)| b));
                let nullable = slot.explicit.as_ref().is_some_and(|(_, _, opt, _)| *opt)
                    || slot.requires_nullable;
                Ok(ExprTy { base, nullable })
            }
            SqlExprKind::Col { table, name } => {
                let col = self.lookup_column(table.as_deref(), name, rels, aliases, expr.span)?;
                Ok(ExprTy {
                    base: Some(col.base_ty),
                    nullable: col.nullable,
                })
            }
            SqlExprKind::Unary { op, expr: inner } => match op {
                SqlUnaryOp::Neg | SqlUnaryOp::Pos => {
                    let t = self.infer_expr(inner, rels, aliases, allow_agg, expected_base)?;
                    if let Some(bt) = t.base
                        && !bt.is_numeric()
                    {
                        return Err(Error::new("単項 +/- は数値型にのみ使用できます").at(expr.span));
                    }
                    Ok(t)
                }
                SqlUnaryOp::Not => {
                    let t =
                        self.infer_expr(inner, rels, aliases, allow_agg, Some(SqlBaseType::Bool))?;
                    Ok(ExprTy {
                        base: Some(SqlBaseType::Bool),
                        nullable: t.nullable,
                    })
                }
            },
            SqlExprKind::Binary { op, lhs, rhs } => {
                self.infer_binary_expr(*op, lhs, rhs, expr.span, rels, aliases, allow_agg)
            }
            SqlExprKind::IsNull { expr: inner, .. } => {
                if let SqlExprKind::Bind(bidx) = inner.kind {
                    let pidx = self.bind_to_param[bidx];
                    self.param_slots[pidx].requires_nullable = true;
                } else {
                    let _ = self.infer_expr(inner, rels, aliases, allow_agg, None)?;
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Bool),
                    nullable: false,
                })
            }
            SqlExprKind::Between {
                expr: target,
                low,
                high,
                ..
            } => {
                let tt = self.infer_expr(target, rels, aliases, allow_agg, None)?;
                let lt = self.infer_expr(low, rels, aliases, allow_agg, tt.base)?;
                let ht = self.infer_expr(high, rels, aliases, allow_agg, tt.base.or(lt.base))?;
                let hint = tt.base.or(lt.base).or(ht.base);
                if tt.base.is_none()
                    && let Some(h) = hint
                {
                    let _ = self.infer_expr(target, rels, aliases, allow_agg, Some(h))?;
                }
                if let (Some(a), Some(b)) = (hint, lt.base)
                    && !types_comparable_in_sql(a, b, target, low)
                {
                    return Err(Error::new(format!(
                        "BETWEEN 下限の型が一致しません: {} と {}",
                        a.hibana_type_name(),
                        b.hibana_type_name()
                    ))
                    .at(low.span));
                }
                if let (Some(a), Some(c)) = (hint, ht.base)
                    && !types_comparable_in_sql(a, c, target, high)
                {
                    return Err(Error::new(format!(
                        "BETWEEN 上限の型が一致しません: {} と {}",
                        a.hibana_type_name(),
                        c.hibana_type_name()
                    ))
                    .at(high.span));
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Bool),
                    nullable: tt.nullable || lt.nullable || ht.nullable,
                })
            }
            SqlExprKind::InList {
                expr: target, list, ..
            } => {
                let tt = self.infer_expr(target, rels, aliases, allow_agg, None)?;
                let mut elem_base = tt.base;
                for item in list {
                    let it = self.infer_expr(item, rels, aliases, allow_agg, elem_base)?;
                    if let (Some(a), Some(b)) = (elem_base, it.base)
                        && !types_comparable_in_sql(a, b, target, item)
                    {
                        return Err(Error::new(format!(
                            "IN (...) の型が一致しません: {} と {} は比較できません",
                            a.hibana_type_name(),
                            b.hibana_type_name()
                        ))
                        .at(item.span));
                    }
                    elem_base = elem_base.or(it.base);
                }
                if tt.base.is_none()
                    && let Some(eb) = elem_base
                {
                    let _ = self.infer_expr(target, rels, aliases, allow_agg, Some(eb))?;
                    for item in list {
                        let _ = self.infer_expr(item, rels, aliases, allow_agg, Some(eb))?;
                    }
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Bool),
                    nullable: tt.nullable,
                })
            }
            SqlExprKind::InSubquery {
                expr: target,
                subquery,
                ..
            } => {
                let tt = self.infer_expr(target, rels, aliases, allow_agg, None)?;
                self.outer_scopes.push(rels.to_vec());
                let sub_cols = self.analyze_select(subquery, false);
                self.outer_scopes.pop();
                let sub_cols = sub_cols?;
                if sub_cols.len() != 1 {
                    return Err(Error::new(
                        "IN (SELECT ...) の副問合せは 1 列である必要があります",
                    )
                    .at(subquery.span));
                }
                let sb = sub_cols[0].base_ty;
                if let Some(tb) = tt.base {
                    if tb != sb && !(tb.is_numeric() && sb.is_numeric()) {
                        return Err(Error::new(format!(
                            "IN 副問合せの型が一致しません: {} と {}",
                            tb.hibana_type_name(),
                            sb.hibana_type_name()
                        ))
                        .at(expr.span));
                    }
                } else {
                    let _ = self.infer_expr(target, rels, aliases, allow_agg, Some(sb))?;
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Bool),
                    nullable: tt.nullable,
                })
            }
            SqlExprKind::Exists { subquery, .. } => {
                self.outer_scopes.push(rels.to_vec());
                let res = self.analyze_select(subquery, false);
                self.outer_scopes.pop();
                let _ = res?;
                Ok(ExprTy {
                    base: Some(SqlBaseType::Bool),
                    nullable: false,
                })
            }
            SqlExprKind::ScalarSubquery(subquery) => {
                self.outer_scopes.push(rels.to_vec());
                let res = self.analyze_select(subquery, false);
                self.outer_scopes.pop();
                let cols = res?;
                if cols.len() != 1 {
                    return Err(
                        Error::new("スカラー副問合せの射影列は 1 列である必要があります")
                            .at(subquery.span),
                    );
                }
                Ok(ExprTy {
                    base: Some(cols[0].base_ty),
                    nullable: true,
                })
            }
            SqlExprKind::Cast {
                expr: inner,
                target_ty,
            } => {
                let it = self.infer_expr(inner, rels, aliases, allow_agg, None)?;
                Ok(ExprTy {
                    base: Some(*target_ty),
                    nullable: it.nullable,
                })
            }
            SqlExprKind::Case {
                operand,
                branches,
                else_expr,
            } => self.infer_case_expr(
                operand.as_deref(),
                branches,
                else_expr.as_deref(),
                rels,
                aliases,
                allow_agg,
                expected_base,
            ),
            SqlExprKind::Call {
                name, star, args, ..
            } => self.infer_call_expr(
                name,
                *star,
                args,
                expr.span,
                rels,
                aliases,
                allow_agg,
                expected_base,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn infer_binary_expr(
        &mut self,
        op: SqlBinOp,
        lhs: &SqlExpr,
        rhs: &SqlExpr,
        span: Span,
        rels: &[RelationScope],
        aliases: &[RelationCol],
        allow_agg: bool,
    ) -> R<ExprTy> {
        match op {
            SqlBinOp::And | SqlBinOp::Or => {
                let lt = self.infer_expr(lhs, rels, aliases, allow_agg, Some(SqlBaseType::Bool))?;
                let rt = self.infer_expr(rhs, rels, aliases, allow_agg, Some(SqlBaseType::Bool))?;
                Ok(ExprTy {
                    base: Some(SqlBaseType::Bool),
                    nullable: lt.nullable || rt.nullable,
                })
            }
            SqlBinOp::Concat => {
                let lt = self.infer_expr(lhs, rels, aliases, allow_agg, Some(SqlBaseType::Text))?;
                let rt = self.infer_expr(rhs, rels, aliases, allow_agg, Some(SqlBaseType::Text))?;
                for (t, sp) in [(lt.base, lhs.span), (rt.base, rhs.span)] {
                    if let Some(bt) = t
                        && bt != SqlBaseType::Text
                    {
                        return Err(Error::new(format!(
                            "文字列連結演算子 '||' に {} 型は使用できません",
                            bt.hibana_type_name()
                        ))
                        .at(sp));
                    }
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Text),
                    nullable: lt.nullable || rt.nullable,
                })
            }
            SqlBinOp::Like | SqlBinOp::Glob => {
                let lt = self.infer_expr(lhs, rels, aliases, allow_agg, Some(SqlBaseType::Text))?;
                let rt = self.infer_expr(rhs, rels, aliases, allow_agg, Some(SqlBaseType::Text))?;
                for (t, sp) in [(lt.base, lhs.span), (rt.base, rhs.span)] {
                    if let Some(bt) = t
                        && bt != SqlBaseType::Text
                    {
                        return Err(Error::new(format!(
                            "LIKE / GLOB 演算子は文字列型にのみ使用できます（実際: {}）",
                            bt.hibana_type_name()
                        ))
                        .at(sp));
                    }
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Bool),
                    nullable: lt.nullable || rt.nullable,
                })
            }
            SqlBinOp::Add | SqlBinOp::Sub | SqlBinOp::Mul | SqlBinOp::Div | SqlBinOp::Rem => {
                let lt = self.infer_expr(lhs, rels, aliases, allow_agg, None)?;
                let rt = self.infer_expr(rhs, rels, aliases, allow_agg, lt.base)?;
                if lt.base.is_none()
                    && let Some(rb) = rt.base
                {
                    let _ = self.infer_expr(lhs, rels, aliases, allow_agg, Some(rb))?;
                }
                for (t, sp) in [(lt.base, lhs.span), (rt.base, rhs.span)] {
                    if let Some(bt) = t
                        && !bt.is_numeric()
                    {
                        return Err(Error::new(format!(
                            "算術演算子は数値型にのみ使用できます（実際: {}）",
                            bt.hibana_type_name()
                        ))
                        .at(sp));
                    }
                }
                let res_base =
                    if lt.base == Some(SqlBaseType::Float) || rt.base == Some(SqlBaseType::Float) {
                        Some(SqlBaseType::Float)
                    } else {
                        lt.base.or(rt.base).or(Some(SqlBaseType::Int))
                    };
                Ok(ExprTy {
                    base: res_base,
                    nullable: lt.nullable || rt.nullable,
                })
            }
            SqlBinOp::Eq
            | SqlBinOp::Ne
            | SqlBinOp::Lt
            | SqlBinOp::Le
            | SqlBinOp::Gt
            | SqlBinOp::Ge => {
                let lt = self.infer_expr(lhs, rels, aliases, allow_agg, None)?;
                let rt = self.infer_expr(rhs, rels, aliases, allow_agg, lt.base)?;
                if lt.base.is_none()
                    && let Some(rb) = rt.base
                {
                    let _ = self.infer_expr(lhs, rels, aliases, allow_agg, Some(rb))?;
                }
                if let (Some(a), Some(b)) = (lt.base, rt.base)
                    && !types_comparable_in_sql(a, b, lhs, rhs)
                {
                    return Err(Error::new(format!(
                        "型が一致しません: {} と {} は比較できません",
                        a.hibana_type_name(),
                        b.hibana_type_name()
                    ))
                    .at(span));
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Bool),
                    nullable: lt.nullable || rt.nullable,
                })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn infer_case_expr(
        &mut self,
        operand: Option<&SqlExpr>,
        branches: &[(SqlExpr, SqlExpr)],
        else_expr: Option<&SqlExpr>,
        rels: &[RelationScope],
        aliases: &[RelationCol],
        allow_agg: bool,
        expected_base: Option<SqlBaseType>,
    ) -> R<ExprTy> {
        let op_base = if let Some(op) = operand {
            self.infer_expr(op, rels, aliases, allow_agg, None)?.base
        } else {
            Some(SqlBaseType::Bool)
        };

        let mut res_base = expected_base;
        let mut any_branch_nullable = else_expr.is_none();
        for (w, t) in branches {
            let wt = self.infer_expr(w, rels, aliases, allow_agg, op_base)?;
            if let (Some(ob), Some(wb)) = (op_base, wt.base)
                && let Some(op_e) = operand
                && !types_comparable_in_sql(ob, wb, op_e, w)
            {
                return Err(Error::new("CASE WHEN の条件型が一致しません").at(w.span));
            }
            let tt = self.infer_expr(t, rels, aliases, allow_agg, res_base)?;
            res_base = unify_branch_types(res_base, tt.base, t.span)?;
            if tt.nullable {
                any_branch_nullable = true;
            }
        }
        if let Some(el) = else_expr {
            let et = self.infer_expr(el, rels, aliases, allow_agg, res_base)?;
            res_base = unify_branch_types(res_base, et.base, el.span)?;
            if et.nullable {
                any_branch_nullable = true;
            }
        }
        if let Some(rb) = res_base {
            for (_, t) in branches {
                let _ = self.infer_expr(t, rels, aliases, allow_agg, Some(rb))?;
            }
            if let Some(el) = else_expr {
                let _ = self.infer_expr(el, rels, aliases, allow_agg, Some(rb))?;
            }
        }
        Ok(ExprTy {
            base: res_base,
            nullable: any_branch_nullable,
        })
    }
}

fn assignable_in_sql(target: SqlBaseType, actual: SqlBaseType, expr: &SqlExpr) -> bool {
    if target == actual {
        return true;
    }
    if target == SqlBaseType::Float && actual == SqlBaseType::Int {
        return true;
    }
    if target == SqlBaseType::Bool && matches!(expr.kind, SqlExprKind::Int(0 | 1)) {
        return true;
    }
    false
}

pub(crate) fn unify_branch_types(
    a: Option<SqlBaseType>,
    b: Option<SqlBaseType>,
    span: Span,
) -> R<Option<SqlBaseType>> {
    match (a, b) {
        (None, x) | (x, None) => Ok(x),
        (Some(x), Some(y)) if x == y => Ok(Some(x)),
        (Some(x), Some(y)) if x.is_numeric() && y.is_numeric() => Ok(Some(SqlBaseType::Float)),
        (Some(x), Some(y)) => Err(Error::new(format!(
            "式の型が一致しません: {} と {}",
            x.hibana_type_name(),
            y.hibana_type_name()
        ))
        .at(span)),
    }
}
