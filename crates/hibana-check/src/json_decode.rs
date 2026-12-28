//! `std::json` デコーダ合成（`__json_from_value<T>(jv) -> Result<T, String>`）：
//! プリミティブ・`Option`・`Vec`・`Set` の復元と、細分化型述語の実行時検証＋物理表現アンボクシングを生成する。

use crate::decl::GlobalCtx;
use crate::json_ir::{
    JsonCoreMeta, codec_decode_key, i64_rep, ir_add1, ir_assign, ir_bool, ir_cats, ir_err, ir_int,
    ir_let, ir_local, ir_lt, ir_ok, ir_str, ir_to_str, ir_vec_get, ir_vec_len, ir_vec_push,
};
use crate::refine::{cast_expr_rep, expr_to_block};
use crate::smt::{SymTerm, SymVar};
use crate::ty::Ty;
use hibana_core::{
    Block, EnumId, Expr, ExprKind, FnId, Function, Lit, LocalId, Param, PhysicalRep, Stmt, TagArm,
};
use hibana_span::{R, Span};
use std::collections::HashMap;

pub(crate) fn has_outer_local_refinement(mut ty: &Ty) -> bool {
    fn term_has_free_var(term: &SymTerm, bound: SymVar) -> bool {
        match term {
            SymTerm::Var(v) | SymTerm::FloatVar(v) => *v != bound,
            SymTerm::Int(_)
            | SymTerm::FloatBits(_)
            | SymTerm::Bool(_)
            | SymTerm::Str(_)
            | SymTerm::Opaque(_) => false,
            SymTerm::Neg(x)
            | SymTerm::Not(x)
            | SymTerm::Len(x)
            | SymTerm::VariantTag(x)
            | SymTerm::Field(x, _) => term_has_free_var(x, bound),
            SymTerm::Add(a, b)
            | SymTerm::Sub(a, b)
            | SymTerm::Mul(a, b)
            | SymTerm::And(a, b)
            | SymTerm::Or(a, b)
            | SymTerm::Cmp(_, a, b) => term_has_free_var(a, bound) || term_has_free_var(b, bound),
            SymTerm::App(_, args) => args.iter().any(|a| term_has_free_var(a, bound)),
        }
    }
    while let Ty::Refine { base, binder, pred } = ty {
        if term_has_free_var(pred, *binder) {
            return true;
        }
        ty = base;
    }
    false
}

/// `Result<U, String>` 式を評価し、`Err(e)` なら現在の関数の `Result<T, String>` として早期 `return Err(e)`、
/// `Ok(u)` なら `u`（表現 `u_rep`）を取り出して返す Core IR ブロック式を構築する。
pub(crate) fn ir_try_result(
    g: &mut GlobalCtx<'_>,
    sub_res_expr: Expr,
    sub_res_enum: EnumId,
    u_rep: &PhysicalRep,
    outer_res_enum: EnumId,
    outer_res_rep: &PhysicalRep,
    span: Span,
) -> Expr {
    let ok_b = g.fresh_core_local();
    let err_b = g.fresh_core_local();
    let ret_err = Stmt::Return {
        value: Some(ir_err(
            outer_res_enum,
            outer_res_rep,
            ir_local(err_b, PhysicalRep::Str, span),
            span,
        )),
        span,
    };
    Expr::new(
        ExprKind::SwitchTag {
            scrutinee: Box::new(sub_res_expr),
            enum_id: sub_res_enum,
            arms: vec![
                TagArm {
                    variant_index: 0,
                    bindings: vec![(Some(ok_b), u_rep.clone())],
                    body: expr_to_block(ir_local(ok_b, u_rep.clone(), span), u_rep.clone()),
                },
                TagArm {
                    variant_index: 1,
                    bindings: vec![(Some(err_b), PhysicalRep::Str)],
                    body: Block {
                        stmts: vec![ret_err],
                        tail: None,
                        rep: PhysicalRep::Never,
                    },
                },
            ],
            default: None,
        },
        u_rep.clone(),
        span,
    )
}

pub(crate) fn ir_guard_err(
    cond: Expr,
    res_enum: EnumId,
    res_rep: &PhysicalRep,
    msg: Expr,
    span: Span,
) -> Stmt {
    Stmt::Expr(Expr::new(
        ExprKind::If {
            cond: Box::new(cond),
            then_branch: Block {
                stmts: vec![Stmt::Return {
                    value: Some(ir_err(res_enum, res_rep, msg, span)),
                    span,
                }],
                tail: None,
                rep: PhysicalRep::Unit,
            },
            else_branch: None,
        },
        PhysicalRep::Unit,
        span,
    ))
}

impl<'a> GlobalCtx<'a> {
    /// `(jv: JsonValue, path: String) -> Result<ty, String>` デコーダ関数を単相化生成・キャッシュする。
    pub(crate) fn ensure_json_decoder_fn(
        &mut self,
        ty: &Ty,
        span: Span,
    ) -> R<(FnId, EnumId, PhysicalRep, PhysicalRep)> {
        let target_rep = self.physical_rep_of_ty(ty, &[])?;
        let mono_res = self.ensure_mono_enum(self.hir.result_enum, &[ty.clone(), Ty::Str])?;
        let res_enum = mono_res.core_id;
        let res_rep = PhysicalRep::Enum(res_enum);

        let cache_key = codec_decode_key(ty, &target_rep, 0);
        if let Some(&fid) = self.json_decoders.get(&cache_key) {
            return Ok((fid, res_enum, res_rep, target_rep));
        }

        let meta = self.json_core_meta(span)?;
        let fn_id = self.fresh_fn_id();
        self.json_decoders.insert(cache_key, fn_id);

        let jv_param = self.fresh_core_local();
        let path_param = self.fresh_core_local();
        let body = self.build_json_decode_body(
            ty,
            &target_rep,
            res_enum,
            &res_rep,
            jv_param,
            path_param,
            &meta,
            span,
        )?;
        self.core_functions.push(Function {
            id: fn_id,
            name: format!("__json_dec_{}", fn_id.0),
            params: vec![
                Param {
                    id: jv_param,
                    name: "jv".into(),
                    rep: meta.jv_rep,
                },
                Param {
                    id: path_param,
                    name: "path".into(),
                    rep: PhysicalRep::Str,
                },
            ],
            ret: res_rep.clone(),
            takes_ctx: false,
            body,
            span,
        });
        Ok((fn_id, res_enum, res_rep, target_rep))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_json_decode_body(
        &mut self,
        ty: &Ty,
        target_rep: &PhysicalRep,
        res_enum: EnumId,
        res_rep: &PhysicalRep,
        jv_param: LocalId,
        path_param: LocalId,
        meta: &JsonCoreMeta,
        span: Span,
    ) -> R<Block> {
        if matches!(ty, Ty::Refine { .. }) {
            let base_ty = ty.unrefine().clone();
            let (base_fn, base_res_enum, base_res_rep, base_rep) =
                self.ensure_json_decoder_fn(&base_ty, span)?;
            let call_base = Expr::new(
                ExprKind::CallDirect {
                    callee: base_fn,
                    args: vec![
                        ir_local(jv_param, meta.jv_rep.clone(), span),
                        ir_local(path_param, PhysicalRep::Str, span),
                    ],
                },
                base_res_rep,
                span,
            );
            let raw_val = ir_try_result(
                self,
                call_base,
                base_res_enum,
                &base_rep,
                res_enum,
                res_rep,
                span,
            );
            let val_id = self.fresh_core_local();
            let empty_map = HashMap::new();
            let cond = self.build_refinement_chain_cond(ty, val_id, &base_rep, &empty_map, span)?;
            let casted =
                self.coerce_expr_rep(ir_local(val_id, base_rep.clone(), span), target_rep, span);
            let ok_branch = expr_to_block(ir_ok(res_enum, res_rep, casted, span), res_rep.clone());
            let err_msg = self.build_refine_violation_msg(
                ir_local(path_param, PhysicalRep::Str, span),
                val_id,
                &base_ty,
                &base_rep,
                span,
            );
            let err_branch =
                expr_to_block(ir_err(res_enum, res_rep, err_msg, span), res_rep.clone());
            let check_if = Expr::new(
                ExprKind::If {
                    cond: Box::new(cond),
                    then_branch: ok_branch,
                    else_branch: Some(err_branch),
                },
                res_rep.clone(),
                span,
            );
            return Ok(Block {
                stmts: vec![ir_let(val_id, "$jd_raw", false, base_rep, raw_val, span)],
                tail: Some(Box::new(check_if)),
                rep: res_rep.clone(),
            });
        }

        let jv_expr = ir_local(jv_param, meta.jv_rep.clone(), span);
        let path_expr = ir_local(path_param, PhysicalRep::Str, span);
        let type_err = |expected_desc: &str| {
            let msg = ir_cats(
                vec![
                    path_expr.clone(),
                    ir_str(format!(": {expected_desc} が必要です"), span),
                ],
                span,
            );
            expr_to_block(ir_err(res_enum, res_rep, msg, span), res_rep.clone())
        };

        let out_expr = match ty {
            Ty::Unit => Expr::new(
                ExprKind::SwitchTag {
                    scrutinee: Box::new(jv_expr),
                    enum_id: meta.jv_core_id,
                    arms: vec![TagArm {
                        variant_index: 0,
                        bindings: Vec::new(),
                        body: expr_to_block(
                            ir_ok(
                                res_enum,
                                res_rep,
                                Expr::new(ExprKind::Lit(Lit::Unit), PhysicalRep::Unit, span),
                                span,
                            ),
                            res_rep.clone(),
                        ),
                    }],
                    default: Some(type_err("JSON の null")),
                },
                res_rep.clone(),
                span,
            ),
            Ty::Bool => {
                let b_id = self.fresh_core_local();
                Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(jv_expr),
                        enum_id: meta.jv_core_id,
                        arms: vec![TagArm {
                            variant_index: 1,
                            bindings: vec![(Some(b_id), PhysicalRep::Bool)],
                            body: expr_to_block(
                                ir_ok(
                                    res_enum,
                                    res_rep,
                                    ir_local(b_id, PhysicalRep::Bool, span),
                                    span,
                                ),
                                res_rep.clone(),
                            ),
                        }],
                        default: Some(type_err("JSON の真偽値 (bool)")),
                    },
                    res_rep.clone(),
                    span,
                )
            }
            Ty::Int => {
                let n_id = self.fresh_core_local();
                let casted = cast_expr_rep(ir_local(n_id, i64_rep(), span), target_rep, span);
                Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(jv_expr),
                        enum_id: meta.jv_core_id,
                        arms: vec![TagArm {
                            variant_index: 2,
                            bindings: vec![(Some(n_id), i64_rep())],
                            body: expr_to_block(
                                ir_ok(res_enum, res_rep, casted, span),
                                res_rep.clone(),
                            ),
                        }],
                        default: Some(type_err("JSON の整数 (int)")),
                    },
                    res_rep.clone(),
                    span,
                )
            }
            Ty::Float => {
                let n_id = self.fresh_core_local();
                let f_id = self.fresh_core_local();
                let n_as_f = Expr::new(
                    ExprKind::IntToFloat(Box::new(ir_local(n_id, i64_rep(), span))),
                    PhysicalRep::Float64,
                    span,
                );
                Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(jv_expr),
                        enum_id: meta.jv_core_id,
                        arms: vec![
                            TagArm {
                                variant_index: 2,
                                bindings: vec![(Some(n_id), i64_rep())],
                                body: expr_to_block(
                                    ir_ok(res_enum, res_rep, n_as_f, span),
                                    res_rep.clone(),
                                ),
                            },
                            TagArm {
                                variant_index: 3,
                                bindings: vec![(Some(f_id), PhysicalRep::Float64)],
                                body: expr_to_block(
                                    ir_ok(
                                        res_enum,
                                        res_rep,
                                        ir_local(f_id, PhysicalRep::Float64, span),
                                        span,
                                    ),
                                    res_rep.clone(),
                                ),
                            },
                        ],
                        default: Some(type_err("JSON の数値 (float)")),
                    },
                    res_rep.clone(),
                    span,
                )
            }
            Ty::Str => {
                let s_id = self.fresh_core_local();
                Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(jv_expr),
                        enum_id: meta.jv_core_id,
                        arms: vec![TagArm {
                            variant_index: 4,
                            bindings: vec![(Some(s_id), PhysicalRep::Str)],
                            body: expr_to_block(
                                ir_ok(
                                    res_enum,
                                    res_rep,
                                    ir_local(s_id, PhysicalRep::Str, span),
                                    span,
                                ),
                                res_rep.clone(),
                            ),
                        }],
                        default: Some(type_err("JSON の文字列 (String)")),
                    },
                    res_rep.clone(),
                    span,
                )
            }
            Ty::Enum(eid, _) if *eid == meta.jv_hir_id => ir_ok(res_enum, res_rep, jv_expr, span),
            Ty::Enum(eid, targs) if *eid == self.hir.option_enum && targs.len() == 1 => {
                let mono_opt = self.ensure_mono_enum(*eid, targs)?;
                let opt_rep = PhysicalRep::Enum(mono_opt.core_id);
                let inner_rep = mono_opt.variants[1].fields[0].2.clone();
                let (inner_dec, inner_res_enum, inner_res_rep, dec_u_rep) =
                    self.ensure_json_decoder_fn(&targs[0], span)?;
                let none_lit = Expr::new(
                    ExprKind::EnumLit {
                        enum_id: mono_opt.core_id,
                        variant_index: 0,
                        fields: Vec::new(),
                    },
                    opt_rep.clone(),
                    span,
                );
                let call_inner = Expr::new(
                    ExprKind::CallDirect {
                        callee: inner_dec,
                        args: vec![jv_expr.clone(), path_expr.clone()],
                    },
                    inner_res_rep,
                    span,
                );
                let u_val = ir_try_result(
                    self,
                    call_inner,
                    inner_res_enum,
                    &dec_u_rep,
                    res_enum,
                    res_rep,
                    span,
                );
                let u_coerced = self.coerce_expr_rep(u_val, &inner_rep, span);
                let some_lit = Expr::new(
                    ExprKind::EnumLit {
                        enum_id: mono_opt.core_id,
                        variant_index: 1,
                        fields: vec![u_coerced],
                    },
                    opt_rep,
                    span,
                );
                Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(jv_expr),
                        enum_id: meta.jv_core_id,
                        arms: vec![TagArm {
                            variant_index: 0,
                            bindings: Vec::new(),
                            body: expr_to_block(
                                ir_ok(res_enum, res_rep, none_lit, span),
                                res_rep.clone(),
                            ),
                        }],
                        default: Some(expr_to_block(
                            ir_ok(res_enum, res_rep, some_lit, span),
                            res_rep.clone(),
                        )),
                    },
                    res_rep.clone(),
                    span,
                )
            }
            Ty::Vec(elem_ty) => {
                let PhysicalRep::Vec(elem_rep) = target_rep else {
                    return self.err("内部エラー: Vec の物理表現が不正です", span);
                };
                self.build_decode_vec_or_set(
                    jv_expr, path_expr, elem_ty, elem_rep, None, res_enum, res_rep, meta, span,
                )?
            }
            Ty::Struct(sid, targs) if Some(*sid) == self.hir.set_struct && targs.len() == 1 => {
                let mono_set = self.ensure_mono_struct(*sid, targs)?;
                let items_rep = mono_set.fields[0].2.clone();
                let PhysicalRep::Vec(elem_rep) = &items_rep else {
                    return self.err("内部エラー: Set.items の物理表現が不正です", span);
                };
                self.build_decode_vec_or_set(
                    jv_expr,
                    path_expr,
                    &targs[0],
                    elem_rep,
                    Some((mono_set.core_id, target_rep.clone())),
                    res_enum,
                    res_rep,
                    meta,
                    span,
                )?
            }
            Ty::Struct(sid, targs) if Some(*sid) == self.hir.map_struct && targs.len() == 2 => self
                .build_decode_map(
                    *sid, targs, jv_expr, path_expr, res_enum, res_rep, meta, span,
                )?,
            Ty::Struct(sid, targs) => self.build_decode_struct(
                *sid, targs, jv_expr, path_expr, res_enum, res_rep, meta, span,
            )?,
            Ty::Enum(eid, targs) => self.build_decode_enum(
                *eid, targs, jv_expr, path_expr, res_enum, res_rep, meta, span,
            )?,
            _ => return self.err("std::json::decode に対応していない型です", span),
        };
        Ok(expr_to_block(out_expr, res_rep.clone()))
    }

    pub(crate) fn build_refinement_chain_cond(
        &mut self,
        ty: &Ty,
        val_local: LocalId,
        val_rep: &PhysicalRep,
        sym_to_local: &HashMap<SymVar, (LocalId, PhysicalRep)>,
        span: Span,
    ) -> R<Expr> {
        let mut cond_opt: Option<Expr> = None;
        let mut cur = ty;
        while let Ty::Refine { base, binder, pred } = cur {
            let one = self.build_runtime_pred_expr(
                pred,
                *binder,
                val_local,
                val_rep,
                sym_to_local,
                span,
            )?;
            cond_opt = Some(match cond_opt {
                None => one,
                Some(prev) => Expr::new(
                    ExprKind::And(Box::new(prev), Box::new(one)),
                    PhysicalRep::Bool,
                    span,
                ),
            });
            cur = base;
        }
        Ok(cond_opt.unwrap_or_else(|| ir_bool(true, span)))
    }

    pub(crate) fn build_refine_violation_msg(
        &self,
        path_expr: Expr,
        val_local: LocalId,
        base_ty: &Ty,
        base_rep: &PhysicalRep,
        span: Span,
    ) -> Expr {
        let val_ref = ir_local(val_local, base_rep.clone(), span);
        match base_ty {
            Ty::Int | Ty::Float | Ty::Bool => ir_cats(
                vec![
                    path_expr,
                    ir_str(": 細分化型の条件を満たしません (値: ", span),
                    ir_to_str(val_ref, span),
                    ir_str(")", span),
                ],
                span,
            ),
            Ty::Str => ir_cats(
                vec![
                    path_expr,
                    ir_str(": 細分化型の条件を満たしません (値: \"", span),
                    val_ref,
                    ir_str("\")", span),
                ],
                span,
            ),
            Ty::Vec(_) => ir_cats(
                vec![
                    path_expr,
                    ir_str(": 配列の細分化型条件を満たしません (要素数: ", span),
                    ir_to_str(ir_vec_len(val_ref, span), span),
                    ir_str(")", span),
                ],
                span,
            ),
            _ => ir_cats(
                vec![path_expr, ir_str(": 細分化型の条件を満たしません", span)],
                span,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_decode_vec_or_set(
        &mut self,
        jv_expr: Expr,
        path_expr: Expr,
        elem_ty: &Ty,
        elem_rep: &PhysicalRep,
        wrap_set: Option<(hibana_core::StructId, PhysicalRep)>,
        res_enum: EnumId,
        res_rep: &PhysicalRep,
        meta: &JsonCoreMeta,
        span: Span,
    ) -> R<Expr> {
        let (elem_dec, elem_res_enum, elem_res_rep, dec_e_rep) =
            self.ensure_json_decoder_fn(elem_ty, span)?;
        let jv_vec_rep = PhysicalRep::Vec(Box::new(meta.jv_rep.clone()));
        let out_vec_rep = PhysicalRep::Vec(Box::new(elem_rep.clone()));

        let arr_id = self.fresh_core_local();
        let out_id = self.fresh_core_local();
        let len_id = self.fresh_core_local();
        let idx_id = self.fresh_core_local();
        let elem_val_id = self.fresh_core_local();

        let item_path = ir_cats(
            vec![
                path_expr.clone(),
                ir_str("[", span),
                ir_to_str(ir_local(idx_id, i64_rep(), span), span),
                ir_str("]", span),
            ],
            span,
        );
        let item_jv = ir_vec_get(
            ir_local(arr_id, jv_vec_rep.clone(), span),
            ir_local(idx_id, i64_rep(), span),
            meta.jv_rep.clone(),
            span,
        );
        let call_elem = Expr::new(
            ExprKind::CallDirect {
                callee: elem_dec,
                args: vec![item_jv, item_path],
            },
            elem_res_rep,
            span,
        );
        let tried_elem = ir_try_result(
            self,
            call_elem,
            elem_res_enum,
            &dec_e_rep,
            res_enum,
            res_rep,
            span,
        );
        let coerced_elem = self.coerce_expr_rep(tried_elem, elem_rep, span);

        let mut loop_stmts = vec![ir_let(
            elem_val_id,
            "$jd_ev",
            false,
            elem_rep.clone(),
            coerced_elem,
            span,
        )];

        if wrap_set.is_some() {
            let dup_id = self.fresh_core_local();
            let k_id = self.fresh_core_local();
            let existing = ir_vec_get(
                ir_local(out_id, out_vec_rep.clone(), span),
                ir_local(k_id, i64_rep(), span),
                elem_rep.clone(),
                span,
            );
            let is_eq = Expr::new(
                ExprKind::DeepEq {
                    eq: true,
                    lhs: Box::new(existing),
                    rhs: Box::new(ir_local(elem_val_id, elem_rep.clone(), span)),
                },
                PhysicalRep::Bool,
                span,
            );
            loop_stmts.push(ir_let(
                dup_id,
                "$jd_dup",
                true,
                PhysicalRep::Bool,
                ir_bool(false, span),
                span,
            ));
            loop_stmts.push(ir_let(
                k_id,
                "$jd_k",
                true,
                i64_rep(),
                ir_int(0, span),
                span,
            ));
            loop_stmts.push(Stmt::While {
                cond: ir_lt(
                    ir_local(k_id, i64_rep(), span),
                    ir_vec_len(ir_local(out_id, out_vec_rep.clone(), span), span),
                    span,
                ),
                body: Block {
                    stmts: vec![
                        Stmt::Expr(Expr::new(
                            ExprKind::If {
                                cond: Box::new(is_eq),
                                then_branch: Block {
                                    stmts: vec![
                                        ir_assign(dup_id, ir_bool(true, span), span),
                                        Stmt::Break { span },
                                    ],
                                    tail: None,
                                    rep: PhysicalRep::Unit,
                                },
                                else_branch: None,
                            },
                            PhysicalRep::Unit,
                            span,
                        )),
                        ir_assign(k_id, ir_add1(k_id, span), span),
                    ],
                    tail: None,
                    rep: PhysicalRep::Unit,
                },
                span,
            });
            loop_stmts.push(Stmt::Expr(Expr::new(
                ExprKind::If {
                    cond: Box::new(Expr::new(
                        ExprKind::Not(Box::new(ir_local(dup_id, PhysicalRep::Bool, span))),
                        PhysicalRep::Bool,
                        span,
                    )),
                    then_branch: Block {
                        stmts: vec![ir_assign(
                            out_id,
                            ir_vec_push(
                                ir_local(out_id, out_vec_rep.clone(), span),
                                ir_local(elem_val_id, elem_rep.clone(), span),
                                out_vec_rep.clone(),
                                span,
                            ),
                            span,
                        )],
                        tail: None,
                        rep: PhysicalRep::Unit,
                    },
                    else_branch: None,
                },
                PhysicalRep::Unit,
                span,
            )));
        } else {
            loop_stmts.push(ir_assign(
                out_id,
                ir_vec_push(
                    ir_local(out_id, out_vec_rep.clone(), span),
                    ir_local(elem_val_id, elem_rep.clone(), span),
                    out_vec_rep.clone(),
                    span,
                ),
                span,
            ));
        }
        loop_stmts.push(ir_assign(idx_id, ir_add1(idx_id, span), span));

        let final_val = if let Some((set_sid, set_rep)) = wrap_set {
            Expr::new(
                ExprKind::StructLit {
                    struct_id: set_sid,
                    fields: vec![ir_local(out_id, out_vec_rep.clone(), span)],
                },
                set_rep,
                span,
            )
        } else {
            ir_local(out_id, out_vec_rep.clone(), span)
        };

        let arm_body = Block {
            stmts: vec![
                ir_let(
                    out_id,
                    "$jd_out",
                    true,
                    out_vec_rep.clone(),
                    Expr::new(
                        ExprKind::VecLit {
                            elem_rep: elem_rep.clone(),
                            elems: Vec::new(),
                        },
                        out_vec_rep,
                        span,
                    ),
                    span,
                ),
                ir_let(
                    len_id,
                    "$jd_len",
                    false,
                    i64_rep(),
                    ir_vec_len(ir_local(arr_id, jv_vec_rep.clone(), span), span),
                    span,
                ),
                ir_let(idx_id, "$jd_i", true, i64_rep(), ir_int(0, span), span),
                Stmt::While {
                    cond: ir_lt(
                        ir_local(idx_id, i64_rep(), span),
                        ir_local(len_id, i64_rep(), span),
                        span,
                    ),
                    body: Block {
                        stmts: loop_stmts,
                        tail: None,
                        rep: PhysicalRep::Unit,
                    },
                    span,
                },
            ],
            tail: Some(Box::new(ir_ok(res_enum, res_rep, final_val, span))),
            rep: res_rep.clone(),
        };

        let err_msg = ir_cats(
            vec![path_expr, ir_str(": JSON の配列が必要です", span)],
            span,
        );
        Ok(Expr::new(
            ExprKind::SwitchTag {
                scrutinee: Box::new(jv_expr),
                enum_id: meta.jv_core_id,
                arms: vec![TagArm {
                    variant_index: 5,
                    bindings: vec![(Some(arr_id), jv_vec_rep)],
                    body: arm_body,
                }],
                default: Some(expr_to_block(
                    ir_err(res_enum, res_rep, err_msg, span),
                    res_rep.clone(),
                )),
            },
            res_rep.clone(),
            span,
        ))
    }
}
