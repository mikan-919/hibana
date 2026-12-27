//! SQL テーブル・カスタム射影の行構造体（`pub struct` + `Eq` + `Display`）および `schema_sql` / `schema_stmts` 生成。

use super::analyze::{AnalyzedColumn, AnalyzedQuery};
use super::ast::SqlBaseType;
use super::check_refine::{column_non_null_type_expr, named_type, wrap_option_type};
use super::lower_ast::{concat_str_expr, path_expr, str_expr};
use super::schema::{SchemaCatalog, TableSchema, to_pascal_case};
use hibana_span::{Error, R, Span};
use hibana_syntax::lexer::SyntaxContext;
use hibana_syntax::{
    BinaryOp, Block, Expr, ExprKind, FnDecl, ImplDecl, ImplMethodDecl, Item, StructDecl, TypeExpr,
    TypeExprKind,
};
use std::collections::HashMap;

pub(crate) fn resolve_or_emit_query_row_struct(
    catalog: &SchemaCatalog,
    q: &AnalyzedQuery,
    items: &mut Vec<Item>,
    defined_structs: &mut HashMap<String, Vec<(String, SqlBaseType, bool)>>,
    ctx: SyntaxContext,
) -> R<String> {
    if let Some((custom_name, custom_sp)) = &q.explicit_row_name {
        let proj_sig: Vec<(String, SqlBaseType, bool)> = q
            .projections
            .iter()
            .map(|p| (p.name.clone(), p.base_ty, p.nullable))
            .collect();
        if let Some(existing_sig) = defined_structs.get(custom_name) {
            if *existing_sig != proj_sig {
                return Err(Error::new(format!(
                    "'-- row: {custom_name}' のフィールド構成が既存の構造体定義と一致しません"
                ))
                .at(*custom_sp));
            }
            return Ok(custom_name.clone());
        }
        let fields = build_projection_fields(&q.projections, ctx);
        defined_structs.insert(custom_name.clone(), proj_sig);
        emit_row_struct_and_impls(items, custom_name, fields, ctx, *custom_sp);
        return Ok(custom_name.clone());
    }

    if let Some(pt_name) = &q.primary_table
        && let Some(tbl) = catalog.find_table(pt_name)
        && projections_match_table(&q.projections, tbl, ctx)
    {
        return Ok(tbl.struct_name.clone());
    }
    for tbl in &catalog.tables {
        if projections_match_table(&q.projections, tbl, ctx) {
            return Ok(tbl.struct_name.clone());
        }
    }

    let auto_name = format!("{}Row", to_pascal_case(&q.fn_name));
    if defined_structs.contains_key(&auto_name) {
        return Err(Error::new(format!(
            "自動生成される行構造体 '{auto_name}' が既存の型名と衝突しています（'-- row: <別名>' を指定してください）"
        ))
        .at(q.fn_span));
    }
    let proj_sig = q
        .projections
        .iter()
        .map(|p| (p.name.clone(), p.base_ty, p.nullable))
        .collect();
    let fields = build_projection_fields(&q.projections, ctx);
    defined_structs.insert(auto_name.clone(), proj_sig);
    emit_row_struct_and_impls(items, &auto_name, fields, ctx, q.fn_span);
    Ok(auto_name)
}

fn projections_match_table(
    projs: &[AnalyzedColumn],
    tbl: &TableSchema,
    ctx: SyntaxContext,
) -> bool {
    if projs.len() != tbl.columns.len() {
        return false;
    }
    let t_low = tbl.name.to_ascii_lowercase();
    for (p, c) in projs.iter().zip(&tbl.columns) {
        if p.name != c.name || p.base_ty != c.base_ty || p.nullable != !c.not_null {
            return false;
        }
        let tbl_non_null = column_non_null_type_expr(c, ctx);
        let tbl_is_refined = matches!(tbl_non_null.kind, TypeExprKind::Refine { .. });
        let proj_is_refined = matches!(p.non_null_ty.kind, TypeExprKind::Refine { .. });
        if tbl_is_refined != proj_is_refined {
            return false;
        }
        if tbl_is_refined
            && p.origin_table_col.as_ref() != Some(&(t_low.clone(), c.name.to_ascii_lowercase()))
        {
            return false;
        }
    }
    true
}

fn build_projection_fields(
    projs: &[AnalyzedColumn],
    ctx: SyntaxContext,
) -> Vec<(String, TypeExpr)> {
    projs
        .iter()
        .map(|p| {
            let ty = if p.nullable {
                wrap_option_type(p.non_null_ty.clone(), ctx, p.span)
            } else {
                p.non_null_ty.clone()
            };
            (p.name.clone(), ty)
        })
        .collect()
}

pub(crate) fn emit_row_struct_and_impls(
    items: &mut Vec<Item>,
    name: &str,
    fields: Vec<(String, TypeExpr)>,
    ctx: SyntaxContext,
    span: Span,
) {
    let field_names: Vec<String> = fields.iter().map(|(f, _)| f.clone()).collect();
    items.push(Item::Struct(StructDecl {
        is_pub: true,
        name: name.to_string(),
        generics: Vec::new(),
        is_tuple: false,
        fields,
        span,
    }));

    let target_ty = named_type(name, Vec::new(), ctx, span);

    let mut eq_acc: Option<Expr> = None;
    for fname in &field_names {
        let lhs_f = Expr {
            kind: ExprKind::Field {
                base: Box::new(path_expr("self", ctx, span)),
                field: fname.clone(),
            },
            span,
        };
        let rhs_f = Expr {
            kind: ExprKind::Field {
                base: Box::new(path_expr("other", ctx, span)),
                field: fname.clone(),
            },
            span,
        };
        let cmp = Expr {
            kind: ExprKind::MethodCall {
                receiver: Box::new(lhs_f),
                method: "eq".into(),
                type_args: Vec::new(),
                args: vec![rhs_f],
            },
            span,
        };
        eq_acc = Some(match eq_acc {
            None => cmp,
            Some(prev) => Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::And,
                    lhs: Box::new(prev),
                    rhs: Box::new(cmp),
                },
                span,
            },
        });
    }
    let eq_expr = eq_acc.unwrap_or(Expr {
        kind: ExprKind::Bool(true),
        span,
    });
    items.push(Item::Impl(ImplDecl {
        generics: Vec::new(),
        trait_module: None,
        trait_name: "Eq".into(),
        trait_args: Vec::new(),
        trait_ctx: ctx,
        target_ty: target_ty.clone(),
        methods: vec![ImplMethodDecl {
            name: "eq".into(),
            self_param: "self".into(),
            self_ctx: ctx,
            params: vec![("other".into(), ctx, target_ty.clone())],
            ret: Some(named_type("bool", Vec::new(), ctx, span)),
            effects: None,
            body: Block {
                stmts: Vec::new(),
                tail: Some(Box::new(eq_expr)),
                span,
            },
            span,
        }],
        span,
    }));

    let mut disp = str_expr(&format!("{name} {{ "), span);
    for (idx, fname) in field_names.iter().enumerate() {
        let prefix = if idx == 0 {
            format!("{fname}: ")
        } else {
            format!(", {fname}: ")
        };
        disp = concat_str_expr(disp, str_expr(&prefix, span), span);
        let f_str = Expr {
            kind: ExprKind::MethodCall {
                receiver: Box::new(Expr {
                    kind: ExprKind::Field {
                        base: Box::new(path_expr("self", ctx, span)),
                        field: fname.clone(),
                    },
                    span,
                }),
                method: "to_string".into(),
                type_args: Vec::new(),
                args: Vec::new(),
            },
            span,
        };
        disp = concat_str_expr(disp, f_str, span);
    }
    disp = concat_str_expr(disp, str_expr(" }", span), span);
    items.push(Item::Impl(ImplDecl {
        generics: Vec::new(),
        trait_module: None,
        trait_name: "Display".into(),
        trait_args: Vec::new(),
        trait_ctx: ctx,
        target_ty,
        methods: vec![ImplMethodDecl {
            name: "to_string".into(),
            self_param: "self".into(),
            self_ctx: ctx,
            params: Vec::new(),
            ret: Some(named_type("String", Vec::new(), ctx, span)),
            effects: None,
            body: Block {
                stmts: Vec::new(),
                tail: Some(Box::new(disp)),
                span,
            },
            span,
        }],
        span,
    }));
}

pub(crate) fn build_schema_stmts_fn(
    ddl_stmts: &[String],
    ctx: SyntaxContext,
    span: Span,
) -> FnDecl {
    let elems = ddl_stmts.iter().map(|s| str_expr(s, span)).collect();
    FnDecl {
        is_pub: true,
        owner_type: None,
        name: "schema_stmts".into(),
        generics: Vec::new(),
        params: Vec::new(),
        ret: Some(named_type(
            "Vec",
            vec![named_type("String", Vec::new(), ctx, span)],
            ctx,
            span,
        )),
        effects: Some(Vec::new()),
        body: Block {
            stmts: Vec::new(),
            tail: Some(Box::new(Expr {
                kind: ExprKind::Array(elems),
                span,
            })),
            span,
        },
        span,
    }
}

pub(crate) fn build_schema_sql_fn(ddl_stmts: &[String], ctx: SyntaxContext, span: Span) -> FnDecl {
    let mut full = ddl_stmts.join(";\n");
    if !full.is_empty() {
        full.push(';');
    }
    FnDecl {
        is_pub: true,
        owner_type: None,
        name: "schema_sql".into(),
        generics: Vec::new(),
        params: Vec::new(),
        ret: Some(named_type("String", Vec::new(), ctx, span)),
        effects: Some(Vec::new()),
        body: Block {
            stmts: Vec::new(),
            tail: Some(Box::new(str_expr(&full, span))),
            span,
        },
        span,
    }
}
