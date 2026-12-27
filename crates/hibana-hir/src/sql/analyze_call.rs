//! SQL 組み込み関数（`COUNT`, `SUM`, `AVG`, `MIN`, `MAX`, `COALESCE`, `IFNULL` 等）・カラム名前解決・バインド制約統合。

use super::analyze::{ExprTy, QueryAnalyzer, RelationCol, RelationScope};
use super::analyze_expr::unify_branch_types;
use super::ast::{SqlBaseType, SqlExpr, SqlExprKind};
use hibana_span::{Error, R, Span};
use hibana_syntax::TypeExpr;

impl<'a> QueryAnalyzer<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn infer_call_expr(
        &mut self,
        name: &str,
        star: bool,
        args: &[SqlExpr],
        span: Span,
        rels: &[RelationScope],
        aliases: &[RelationCol],
        allow_agg: bool,
        expected_base: Option<SqlBaseType>,
    ) -> R<ExprTy> {
        let up = name.to_ascii_uppercase();
        let is_agg = matches!(
            up.as_str(),
            "COUNT" | "SUM" | "TOTAL" | "AVG" | "MIN" | "MAX" | "GROUP_CONCAT"
        );
        if is_agg && !allow_agg {
            return Err(Error::new(format!("この句内で集計関数 '{up}' は使用できません")).at(span));
        }

        match up.as_str() {
            "COUNT" => {
                if !star {
                    for a in args {
                        let _ = self.infer_expr(a, rels, aliases, allow_agg, None)?;
                    }
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Int),
                    nullable: false,
                })
            }
            "SUM" => {
                if args.is_empty() {
                    return Err(Error::new("SUM には引数が必要です").at(span));
                }
                let at = self.infer_expr(&args[0], rels, aliases, allow_agg, None)?;
                if let Some(bt) = at.base
                    && !bt.is_numeric()
                {
                    return Err(
                        Error::new("SUM の引数は数値型である必要があります").at(args[0].span)
                    );
                }
                for f in args.iter().skip(1) {
                    let _ =
                        self.infer_expr(f, rels, aliases, allow_agg, Some(SqlBaseType::Bool))?;
                }
                Ok(ExprTy {
                    base: Some(at.base.unwrap_or(SqlBaseType::Int)),
                    nullable: true,
                })
            }
            "TOTAL" => {
                if args.is_empty() {
                    return Err(Error::new("TOTAL には引数が必要です").at(span));
                }
                let at = self.infer_expr(&args[0], rels, aliases, allow_agg, None)?;
                if let Some(bt) = at.base
                    && !bt.is_numeric()
                {
                    return Err(
                        Error::new("TOTAL の引数は数値型である必要があります").at(args[0].span)
                    );
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Float),
                    nullable: false,
                })
            }
            "AVG" => {
                if args.is_empty() {
                    return Err(Error::new("AVG には引数が必要です").at(span));
                }
                let at = self.infer_expr(&args[0], rels, aliases, allow_agg, None)?;
                if let Some(bt) = at.base
                    && !bt.is_numeric()
                {
                    return Err(
                        Error::new("AVG の引数は数値型である必要があります").at(args[0].span)
                    );
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Float),
                    nullable: true,
                })
            }
            "MIN" | "MAX" => {
                if args.is_empty() {
                    return Err(Error::new(format!("{up} には引数が必要です")).at(span));
                }
                let at = self.infer_expr(&args[0], rels, aliases, allow_agg, expected_base)?;
                Ok(ExprTy {
                    base: at.base,
                    nullable: true,
                })
            }
            "GROUP_CONCAT" => {
                for a in args {
                    let _ = self.infer_expr(a, rels, aliases, allow_agg, None)?;
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Text),
                    nullable: true,
                })
            }
            "COALESCE" | "IFNULL" => {
                if args.len() < 2 {
                    return Err(
                        Error::new(format!("{up} には少なくとも 2 つの引数が必要です")).at(span),
                    );
                }
                for a in &args[..args.len() - 1] {
                    if let SqlExprKind::Bind(bidx) = a.kind {
                        let pidx = self.bind_to_param[bidx];
                        self.param_slots[pidx].requires_nullable = true;
                    }
                }
                let mut unified = expected_base;
                let mut has_non_null = false;
                for a in args {
                    let at = self.infer_expr(a, rels, aliases, allow_agg, unified)?;
                    unified = unify_branch_types(unified, at.base, a.span)?;
                    if !at.nullable {
                        has_non_null = true;
                    }
                }
                if let Some(ub) = unified {
                    for a in args {
                        let _ = self.infer_expr(a, rels, aliases, allow_agg, Some(ub))?;
                    }
                }
                Ok(ExprTy {
                    base: unified,
                    nullable: !has_non_null,
                })
            }
            "NULLIF" => {
                if args.len() != 2 {
                    return Err(Error::new("NULLIF の引数は 2 個です").at(span));
                }
                let t0 = self.infer_expr(&args[0], rels, aliases, allow_agg, expected_base)?;
                let t1 = self.infer_expr(&args[1], rels, aliases, allow_agg, t0.base)?;
                let ub = unify_branch_types(t0.base, t1.base, span)?;
                Ok(ExprTy {
                    base: ub,
                    nullable: true,
                })
            }
            "IIF" => {
                if args.len() != 3 {
                    return Err(Error::new("IIF の引数は 3 個です").at(span));
                }
                self.check_bool_clause(&args[0], rels, aliases, allow_agg, "IIF")?;
                let t1 = self.infer_expr(&args[1], rels, aliases, allow_agg, expected_base)?;
                let t2 = self.infer_expr(&args[2], rels, aliases, allow_agg, t1.base)?;
                let ub = unify_branch_types(t1.base, t2.base, span)?;
                if let Some(u) = ub {
                    let _ = self.infer_expr(&args[1], rels, aliases, allow_agg, Some(u))?;
                    let _ = self.infer_expr(&args[2], rels, aliases, allow_agg, Some(u))?;
                }
                Ok(ExprTy {
                    base: ub,
                    nullable: t1.nullable || t2.nullable,
                })
            }
            "LENGTH" | "CHAR_LENGTH" | "CHARACTER_LENGTH" | "OCTET_LENGTH" | "INSTR"
            | "UNIXEPOCH" => {
                let mut nullable = false;
                for a in args {
                    let at = self.infer_expr(a, rels, aliases, allow_agg, None)?;
                    nullable |= at.nullable;
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Int),
                    nullable,
                })
            }
            "ABS" => {
                if args.len() != 1 {
                    return Err(Error::new("ABS の引数は 1 個です").at(span));
                }
                let at = self.infer_expr(&args[0], rels, aliases, allow_agg, expected_base)?;
                if let Some(bt) = at.base
                    && !bt.is_numeric()
                {
                    return Err(
                        Error::new("ABS の引数は数値型である必要があります").at(args[0].span)
                    );
                }
                Ok(at)
            }
            "ROUND" => {
                let mut nullable = false;
                for a in args {
                    let at = self.infer_expr(a, rels, aliases, allow_agg, None)?;
                    nullable |= at.nullable;
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Float),
                    nullable,
                })
            }
            "LOWER" | "UPPER" | "TRIM" | "LTRIM" | "RTRIM" | "SUBSTR" | "SUBSTRING" | "REPLACE"
            | "HEX" | "QUOTE" | "PRINTF" | "FORMAT" | "DATETIME" | "DATE" | "TIME" | "STRFTIME" => {
                let mut nullable = false;
                for a in args {
                    let at = self.infer_expr(a, rels, aliases, allow_agg, None)?;
                    nullable |= at.nullable;
                }
                Ok(ExprTy {
                    base: Some(SqlBaseType::Text),
                    nullable,
                })
            }
            _ => {
                for a in args {
                    let _ = self.infer_expr(a, rels, aliases, allow_agg, None)?;
                }
                Ok(ExprTy {
                    base: expected_base,
                    nullable: true,
                })
            }
        }
    }

    pub(crate) fn lookup_column(
        &self,
        table: Option<&str>,
        col_name: &str,
        rels: &[RelationScope],
        aliases: &[RelationCol],
        span: Span,
    ) -> R<RelationCol> {
        if let Some(tname) = table {
            if let Some(r) = rels.iter().find(|r| r.alias.eq_ignore_ascii_case(tname)) {
                let Some(c) = r
                    .cols
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(col_name))
                else {
                    return Err(Error::new(format!(
                        "テーブル '{tname}' にカラム '{col_name}' は存在しません"
                    ))
                    .at(span));
                };
                let mut out = c.clone();
                out.nullable |= r.force_nullable;
                return Ok(out);
            }
            for outer in self.outer_scopes.iter().rev() {
                if let Some(r) = outer.iter().find(|r| r.alias.eq_ignore_ascii_case(tname)) {
                    let Some(c) = r
                        .cols
                        .iter()
                        .find(|c| c.name.eq_ignore_ascii_case(col_name))
                    else {
                        return Err(Error::new(format!(
                            "テーブル '{tname}' にカラム '{col_name}' は存在しません"
                        ))
                        .at(span));
                    };
                    let mut out = c.clone();
                    out.nullable |= r.force_nullable;
                    return Ok(out);
                }
            }
            return Err(Error::new(format!("未定義のテーブルまたは別名: '{tname}'")).at(span));
        }

        let mut hits: Vec<RelationCol> = Vec::new();
        for r in rels {
            if let Some(c) = r
                .cols
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(col_name))
            {
                let mut hit = c.clone();
                hit.nullable |= r.force_nullable;
                hits.push(hit);
            }
        }
        if hits.len() > 1 {
            return Err(Error::new(format!(
                "カラム '{col_name}' が複数のテーブルに存在し曖昧です（テーブル名または別名で修飾してください）"
            ))
            .at(span));
        }
        if let Some(found) = hits.pop() {
            return Ok(found);
        }
        if let Some(al) = aliases
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(col_name))
        {
            return Ok(al.clone());
        }
        for outer in self.outer_scopes.iter().rev() {
            let mut outer_hits = Vec::new();
            for r in outer {
                if let Some(c) = r
                    .cols
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(col_name))
                {
                    let mut hit = c.clone();
                    hit.nullable |= r.force_nullable;
                    outer_hits.push(hit);
                }
            }
            if outer_hits.len() > 1 {
                return Err(Error::new(format!(
                    "カラム '{col_name}' が複数のテーブルに存在し曖昧です"
                ))
                .at(span));
            }
            if let Some(found) = outer_hits.pop() {
                return Ok(found);
            }
        }
        Err(Error::new(format!("未定義のカラム: '{col_name}'")).at(span))
    }

    pub(crate) fn constrain_bind(
        &mut self,
        bind_idx: usize,
        base: SqlBaseType,
        refined_ty: Option<TypeExpr>,
        requires_nullable: bool,
        span: Span,
    ) -> R<()> {
        let pidx = self.bind_to_param[bind_idx];
        let slot = &mut self.param_slots[pidx];
        if let Some((prev_base, _)) = slot.inferred_base {
            if prev_base != base && !(prev_base.is_numeric() && base.is_numeric()) {
                return Err(Error::new(format!(
                    "バインド引数 '{}' の型が複数の箇所で矛盾しています（{} と {}）",
                    slot.name,
                    prev_base.hibana_type_name(),
                    base.hibana_type_name()
                ))
                .at(span));
            }
            if prev_base == SqlBaseType::Int && base == SqlBaseType::Float {
                slot.inferred_base = Some((SqlBaseType::Float, span));
            }
        } else {
            slot.inferred_base = Some((base, span));
        }
        if let Some(rt) = refined_ty
            && slot.refined_ty.is_none()
        {
            slot.refined_ty = Some(rt);
        }
        if requires_nullable {
            slot.requires_nullable = true;
        }
        Ok(())
    }
}
