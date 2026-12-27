//! 解析済み SQL クエリ群から型付き Hibana クエリ関数 AST (`Program`) を直接構築する。

use super::analyze::{AnalyzedColumn, AnalyzedParam, AnalyzedQuery};
use super::ast::{QueryMode, SqlBaseType};
use super::check_refine::{
    base_type_expr, column_non_null_type_expr, named_type, wrap_option_type,
};
use super::lower_struct::{
    build_schema_sql_fn, build_schema_stmts_fn, emit_row_struct_and_impls,
    resolve_or_emit_query_row_struct,
};
use super::schema::SchemaCatalog;
use super::table_check_refine::table_multi_col_refined_type_expr;
use hibana_span::{Error, R, Span};
use hibana_syntax::lexer::SyntaxContext;
use hibana_syntax::{
    BinaryOp, Block, Expr, ExprKind, FnDecl, ForIter, Item, MatchArm, Pat, PatKind, Program, Stmt,
    TypeAliasDecl, TypeExpr, TypeExprKind, UseDecl, UseSelection, WithReq,
};
use std::collections::HashMap;

pub(crate) fn build_sql_module_program(
    catalog: &SchemaCatalog,
    queries: &[AnalyzedQuery],
    has_own_ddl: bool,
    ctx: SyntaxContext,
    module_span: Span,
) -> R<Program> {
    let uses = build_sql_module_uses(module_span);
    let mut items: Vec<Item> = Vec::new();
    let mut defined_structs: HashMap<String, Vec<(String, SqlBaseType, bool)>> = HashMap::new();

    let mut refined_table_row_types: HashMap<String, TypeExpr> = HashMap::new();

    for tbl in &catalog.tables {
        if defined_structs.contains_key(&tbl.struct_name) {
            return Err(Error::new(format!(
                "SQL テーブル構造体名 '{}' が重複しています（'-- struct: <別名>' で区別してください）",
                tbl.struct_name
            ))
            .at(tbl.span));
        }
        let mut fields = Vec::with_capacity(tbl.columns.len());
        let mut sig = Vec::with_capacity(tbl.columns.len());
        for col in &tbl.columns {
            let non_null = column_non_null_type_expr(col, ctx);
            let fty = if col.not_null {
                non_null
            } else {
                wrap_option_type(non_null, ctx, col.span)
            };
            fields.push((col.name.clone(), fty));
            sig.push((col.name.clone(), col.base_ty, !col.not_null));
        }
        defined_structs.insert(tbl.struct_name.clone(), sig);
        emit_row_struct_and_impls(&mut items, &tbl.struct_name, fields, ctx, tbl.span);
        let base_struct_ty = named_type(&tbl.struct_name, Vec::new(), ctx, tbl.span);
        if let Some(refined_ty) = table_multi_col_refined_type_expr(tbl, base_struct_ty, ctx) {
            items.push(Item::TypeAlias(TypeAliasDecl {
                is_pub: true,
                name: format!("{}Checked", tbl.struct_name),
                generics: Vec::new(),
                ty: refined_ty.clone(),
                span: tbl.span,
            }));
            refined_table_row_types.insert(tbl.struct_name.clone(), refined_ty);
        }
    }

    if has_own_ddl && !catalog.ddl_stmts.is_empty() {
        items.push(Item::Fn(build_schema_stmts_fn(
            &catalog.ddl_stmts,
            ctx,
            module_span,
        )));
        items.push(Item::Fn(build_schema_sql_fn(
            &catalog.ddl_stmts,
            ctx,
            module_span,
        )));
    }

    let mut seen_fns = HashMap::new();
    for q in queries {
        if seen_fns.insert(q.fn_name.clone(), q.fn_span).is_some() {
            return Err(
                Error::new(format!("SQL クエリ関数 '{}' が重複しています", q.fn_name))
                    .at(q.fn_span),
            );
        }
        let row_struct_name = match q.mode {
            QueryMode::Exec | QueryMode::Scalar => None,
            QueryMode::One | QueryMode::Many => Some(resolve_or_emit_query_row_struct(
                catalog,
                q,
                &mut items,
                &mut defined_structs,
                ctx,
            )?),
        };
        let row_refined_ty = row_struct_name
            .as_deref()
            .and_then(|rn| refined_table_row_types.get(rn));
        items.push(Item::Fn(build_query_fn(
            q,
            row_struct_name.as_deref(),
            row_refined_ty,
            ctx,
        )));
    }

    Ok(Program { uses, items })
}

fn build_sql_module_uses(span: Span) -> Vec<UseDecl> {
    let std_names = ["Option", "Result", "Pair", "Eq", "Display"]
        .into_iter()
        .map(|s| (s.to_string(), span))
        .collect();
    let sql_names = [
        "Byte",
        "SqlValue",
        "SqlRow",
        "SqlExecMeta",
        "SqlStmt",
        "SqlDb",
        "sql_null",
        "sql_int",
        "sql_float",
        "sql_bool",
        "sql_text",
        "sql_blob",
    ]
    .into_iter()
    .map(|s| (s.to_string(), span))
    .collect();
    vec![
        UseDecl {
            path: vec!["std".into()],
            selection: Some(UseSelection::Names(std_names)),
            span,
        },
        UseDecl {
            path: vec!["std".into(), "sql".into()],
            selection: Some(UseSelection::Names(sql_names)),
            span,
        },
    ]
}

fn build_query_fn(
    q: &AnalyzedQuery,
    row_struct_name: Option<&str>,
    row_refined_ty: Option<&TypeExpr>,
    ctx: SyntaxContext,
) -> FnDecl {
    let span = q.fn_span;
    let fn_params: Vec<(String, SyntaxContext, TypeExpr)> = q
        .params
        .iter()
        .map(|p| (p.name.clone(), ctx, p.hibana_ty.clone()))
        .collect();

    let encoded_args: Vec<Expr> = q
        .bind_param_indices
        .iter()
        .map(|&pidx| encode_param_to_sql_value(&q.params[pidx], ctx, span))
        .collect();
    let params_array = Expr {
        kind: ExprKind::Array(encoded_args),
        span,
    };
    let sql_lit = str_expr(&q.rewritten_sql, span);

    let sqldb_req = WithReq {
        module: None,
        trait_name: "SqlDb".into(),
        type_args: Vec::new(),
        ctx,
        span,
    };

    let (ret_inner, body) = match q.mode {
        QueryMode::Exec => {
            let ret_inner = named_type("SqlExecMeta", Vec::new(), ctx, span);
            let body = if q.projections.is_empty() {
                let exec_call = Expr {
                    kind: ExprKind::PathCall {
                        path: vec!["SqlDb".into(), "execute".into()],
                        ctx,
                        type_args: Vec::new(),
                        args: vec![sql_lit, params_array],
                    },
                    span,
                };
                Block {
                    stmts: Vec::new(),
                    tail: Some(Box::new(exec_call)),
                    span,
                }
            } else {
                let rows_let = build_query_rows_let(sql_lit, params_array, ctx, span);
                let meta_expr = ok_expr(
                    Expr {
                        kind: ExprKind::StructLit {
                            path: vec!["SqlExecMeta".into()],
                            ctx,
                            fields: vec![
                                (
                                    "changes".into(),
                                    call_single(
                                        vec!["len".into()],
                                        path_expr("__sql_rows", ctx, span),
                                        ctx,
                                        span,
                                    ),
                                ),
                                (
                                    "last_row_id".into(),
                                    Expr {
                                        kind: ExprKind::Int(0),
                                        span,
                                    },
                                ),
                            ],
                        },
                        span,
                    },
                    ctx,
                    span,
                );
                Block {
                    stmts: vec![rows_let],
                    tail: Some(Box::new(meta_expr)),
                    span,
                }
            };
            (ret_inner, body)
        }
        QueryMode::Scalar => {
            let col = &q.projections[0];
            let ret_inner = if col.nullable {
                wrap_option_type(col.non_null_ty.clone(), ctx, span)
            } else {
                col.non_null_ty.clone()
            };
            let rows_let = build_query_rows_let(sql_lit, params_array, ctx, span);
            let row0_let = build_first_row_let(ctx, span);
            let decoded = decode_column_expr(col, "__sql_row", true, ctx, span);
            let if_expr = Expr {
                kind: ExprKind::If {
                    cond: Box::new(len_gt_zero("__sql_rows", ctx, span)),
                    then_branch: Block {
                        stmts: vec![row0_let],
                        tail: Some(Box::new(ok_expr(decoded, ctx, span))),
                        span,
                    },
                    else_branch: Some(Box::new(err_expr(
                        str_expr("SQL スカラークエリが 0 行を返しました", span),
                        ctx,
                        span,
                    ))),
                },
                span,
            };
            (
                ret_inner,
                Block {
                    stmts: vec![rows_let],
                    tail: Some(Box::new(if_expr)),
                    span,
                },
            )
        }
        QueryMode::One => {
            let rname = row_struct_name.expect("row struct for :one");
            let row_ty = row_refined_ty
                .cloned()
                .unwrap_or_else(|| named_type(rname, Vec::new(), ctx, span));
            let ret_inner = wrap_option_type(row_ty.clone(), ctx, span);
            let rows_let = build_query_rows_let(sql_lit, params_array, ctx, span);
            let row0_let = build_first_row_let(ctx, span);
            let raw_struct = build_row_struct_lit(rname, &q.projections, "__sql_row", ctx, span);
            let built_struct = if row_refined_ty.is_some() {
                propagate_expr(
                    Expr {
                        kind: ExprKind::PathCall {
                            path: vec!["refine".into()],
                            ctx,
                            type_args: vec![row_ty],
                            args: vec![raw_struct],
                        },
                        span,
                    },
                    span,
                )
            } else {
                raw_struct
            };
            let some_row = call_single(vec!["Some".into()], built_struct, ctx, span);
            let none_row = path_expr("None", ctx, span);
            let if_expr = Expr {
                kind: ExprKind::If {
                    cond: Box::new(len_gt_zero("__sql_rows", ctx, span)),
                    then_branch: Block {
                        stmts: vec![row0_let],
                        tail: Some(Box::new(ok_expr(some_row, ctx, span))),
                        span,
                    },
                    else_branch: Some(Box::new(ok_expr(none_row, ctx, span))),
                },
                span,
            };
            (
                ret_inner,
                Block {
                    stmts: vec![rows_let],
                    tail: Some(Box::new(if_expr)),
                    span,
                },
            )
        }
        QueryMode::Many => {
            let rname = row_struct_name.expect("row struct for :many");
            let row_ty = row_refined_ty
                .cloned()
                .unwrap_or_else(|| named_type(rname, Vec::new(), ctx, span));
            let vec_row_ty = named_type("Vec", vec![row_ty.clone()], ctx, span);
            let rows_let = build_query_rows_let(sql_lit, params_array, ctx, span);
            let out_let = Stmt::Let {
                name: "__sql_out".into(),
                ctx,
                mutable: true,
                ty: Some(vec_row_ty.clone()),
                init: Expr {
                    kind: ExprKind::Array(Vec::new()),
                    span,
                },
                span,
            };
            let raw_struct = build_row_struct_lit(rname, &q.projections, "__sql_row", ctx, span);
            let built_struct = if row_refined_ty.is_some() {
                propagate_expr(
                    Expr {
                        kind: ExprKind::PathCall {
                            path: vec!["refine".into()],
                            ctx,
                            type_args: vec![row_ty],
                            args: vec![raw_struct],
                        },
                        span,
                    },
                    span,
                )
            } else {
                raw_struct
            };
            let push_assign = Stmt::Assign {
                name: "__sql_out".into(),
                ctx,
                value: Expr {
                    kind: ExprKind::PathCall {
                        path: vec!["push".into()],
                        ctx,
                        type_args: Vec::new(),
                        args: vec![path_expr("__sql_out", ctx, span), built_struct],
                    },
                    span,
                },
                span,
            };
            let for_loop = Stmt::For {
                var: "__sql_row".into(),
                ctx,
                iter: ForIter::Collection(Box::new(path_expr("__sql_rows", ctx, span))),
                body: Block {
                    stmts: vec![push_assign],
                    tail: None,
                    span,
                },
                span,
            };
            (
                vec_row_ty,
                Block {
                    stmts: vec![rows_let, out_let, for_loop],
                    tail: Some(Box::new(ok_expr(
                        path_expr("__sql_out", ctx, span),
                        ctx,
                        span,
                    ))),
                    span,
                },
            )
        }
    };

    let ret_ty = named_type(
        "Result",
        vec![ret_inner, named_type("String", Vec::new(), ctx, span)],
        ctx,
        span,
    );
    FnDecl {
        is_pub: true,
        owner_type: None,
        name: q.fn_name.clone(),
        generics: Vec::new(),
        params: fn_params,
        ret: Some(ret_ty),
        effects: Some(vec![sqldb_req]),
        body,
        span,
    }
}

fn encode_param_to_sql_value(p: &AnalyzedParam, ctx: SyntaxContext, span: Span) -> Expr {
    let var = path_expr(&p.name, ctx, span);
    let ctor_fn = match p.base_ty {
        SqlBaseType::Int => "sql_int",
        SqlBaseType::Float => "sql_float",
        SqlBaseType::Bool => "sql_bool",
        SqlBaseType::Text => "sql_text",
        SqlBaseType::Blob => "sql_blob",
    };
    if !p.nullable {
        return call_single(vec![ctor_fn.into()], var, ctx, span);
    }
    let inner_var = "__sql_pv";
    Expr {
        kind: ExprKind::Match {
            scrutinee: Box::new(var),
            arms: vec![
                MatchArm {
                    pat: Pat {
                        kind: PatKind::TupleCtor {
                            path: vec!["Some".into()],
                            ctx,
                            args: vec![Pat {
                                kind: PatKind::Ident(inner_var.into(), ctx),
                                span,
                            }],
                        },
                        span,
                    },
                    body: call_single(
                        vec![ctor_fn.into()],
                        path_expr(inner_var, ctx, span),
                        ctx,
                        span,
                    ),
                    span,
                },
                MatchArm {
                    pat: Pat {
                        kind: PatKind::Ident("None".into(), ctx),
                        span,
                    },
                    body: Expr {
                        kind: ExprKind::PathCall {
                            path: vec!["sql_null".into()],
                            ctx,
                            type_args: Vec::new(),
                            args: Vec::new(),
                        },
                        span,
                    },
                    span,
                },
            ],
        },
        span,
    }
}

fn build_row_struct_lit(
    struct_name: &str,
    projs: &[AnalyzedColumn],
    row_var: &str,
    ctx: SyntaxContext,
    span: Span,
) -> Expr {
    let fields = projs
        .iter()
        .map(|col| {
            (
                col.name.clone(),
                decode_column_expr(col, row_var, false, ctx, span),
            )
        })
        .collect();
    Expr {
        kind: ExprKind::StructLit {
            path: vec![struct_name.to_string()],
            ctx,
            fields,
        },
        span,
    }
}

fn decode_column_expr(
    col: &AnalyzedColumn,
    row_var: &str,
    is_scalar: bool,
    ctx: SyntaxContext,
    span: Span,
) -> Expr {
    let suffix = match col.base_ty {
        SqlBaseType::Int => "int",
        SqlBaseType::Float => "float",
        SqlBaseType::Bool => "bool",
        SqlBaseType::Text => "str",
        SqlBaseType::Blob => "blob",
    };
    let method = match (is_scalar, col.nullable) {
        (false, false) => format!("require_{suffix}"),
        (false, true) => format!("optional_{suffix}"),
        (true, false) => format!("scalar_require_{suffix}"),
        (true, true) => format!("scalar_optional_{suffix}"),
    };
    let raw_decoded = propagate_expr(
        Expr {
            kind: ExprKind::PathCall {
                path: vec!["SqlRow".into(), method],
                ctx,
                type_args: Vec::new(),
                args: vec![path_expr(row_var, ctx, span), str_expr(&col.raw_key, span)],
            },
            span,
        },
        span,
    );

    let is_refined = matches!(col.non_null_ty.kind, TypeExprKind::Refine { .. });
    if !is_refined {
        let _ = base_type_expr(col.base_ty, ctx, span);
        return raw_decoded;
    }

    if !col.nullable {
        return propagate_expr(
            Expr {
                kind: ExprKind::PathCall {
                    path: vec!["refine".into()],
                    ctx,
                    type_args: vec![col.non_null_ty.clone()],
                    args: vec![raw_decoded],
                },
                span,
            },
            span,
        );
    }

    let inner_var = "__sql_rv";
    let refined_some = call_single(
        vec!["Some".into()],
        propagate_expr(
            Expr {
                kind: ExprKind::PathCall {
                    path: vec!["refine".into()],
                    ctx,
                    type_args: vec![col.non_null_ty.clone()],
                    args: vec![path_expr(inner_var, ctx, span)],
                },
                span,
            },
            span,
        ),
        ctx,
        span,
    );
    Expr {
        kind: ExprKind::Match {
            scrutinee: Box::new(raw_decoded),
            arms: vec![
                MatchArm {
                    pat: Pat {
                        kind: PatKind::TupleCtor {
                            path: vec!["Some".into()],
                            ctx,
                            args: vec![Pat {
                                kind: PatKind::Ident(inner_var.into(), ctx),
                                span,
                            }],
                        },
                        span,
                    },
                    body: refined_some,
                    span,
                },
                MatchArm {
                    pat: Pat {
                        kind: PatKind::Ident("None".into(), ctx),
                        span,
                    },
                    body: path_expr("None", ctx, span),
                    span,
                },
            ],
        },
        span,
    }
}

fn build_query_rows_let(sql_lit: Expr, params_array: Expr, ctx: SyntaxContext, span: Span) -> Stmt {
    Stmt::Let {
        name: "__sql_rows".into(),
        ctx,
        mutable: false,
        ty: None,
        init: propagate_expr(
            Expr {
                kind: ExprKind::PathCall {
                    path: vec!["SqlDb".into(), "query".into()],
                    ctx,
                    type_args: Vec::new(),
                    args: vec![sql_lit, params_array],
                },
                span,
            },
            span,
        ),
        span,
    }
}

fn build_first_row_let(ctx: SyntaxContext, span: Span) -> Stmt {
    Stmt::Let {
        name: "__sql_row".into(),
        ctx,
        mutable: false,
        ty: None,
        init: Expr {
            kind: ExprKind::Index {
                base: Box::new(path_expr("__sql_rows", ctx, span)),
                index: Box::new(Expr {
                    kind: ExprKind::Int(0),
                    span,
                }),
            },
            span,
        },
        span,
    }
}

fn len_gt_zero(var_name: &str, ctx: SyntaxContext, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Gt,
            lhs: Box::new(call_single(
                vec!["len".into()],
                path_expr(var_name, ctx, span),
                ctx,
                span,
            )),
            rhs: Box::new(Expr {
                kind: ExprKind::Int(0),
                span,
            }),
        },
        span,
    }
}

fn propagate_expr(inner: Expr, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Propagate {
            expr: Box::new(inner),
            err_map: None,
        },
        span,
    }
}

fn ok_expr(val: Expr, ctx: SyntaxContext, span: Span) -> Expr {
    call_single(vec!["Ok".into()], val, ctx, span)
}

fn err_expr(val: Expr, ctx: SyntaxContext, span: Span) -> Expr {
    call_single(vec!["Err".into()], val, ctx, span)
}

fn call_single(path: Vec<String>, arg: Expr, ctx: SyntaxContext, span: Span) -> Expr {
    Expr {
        kind: ExprKind::PathCall {
            path,
            ctx,
            type_args: Vec::new(),
            args: vec![arg],
        },
        span,
    }
}

pub(crate) fn path_expr(name: &str, ctx: SyntaxContext, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Path(vec![name.to_string()], ctx),
        span,
    }
}

pub(crate) fn str_expr(s: &str, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Str(s.to_string()),
        span,
    }
}

pub(crate) fn concat_str_expr(lhs: Expr, rhs: Expr, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Add,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
        span,
    }
}
