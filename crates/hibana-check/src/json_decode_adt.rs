//! `std::json` デコーダ合成（構造体・列挙型の復元と呼び出し箇所検査 `check_json_from_value`）。

use crate::decl::GlobalCtx;
use crate::json_decode::{has_outer_local_refinement, ir_guard_err, ir_try_result};
use crate::json_ir::{
    JsonCoreMeta, ir_cats, ir_eq_str, ir_err, ir_int, ir_let, ir_local, ir_ne_int, ir_ok, ir_str,
    ir_vec_get, ir_vec_len,
};
use crate::mono::{CheckedExpr, FnChecker};
use crate::refine::expr_to_block;
use crate::smt::{SymTerm, SymVar};
use crate::ty::Ty;
use hibana_core::{Block, EnumId, Expr, ExprKind, LocalId, PhysicalRep, Stmt, TagArm};
use hibana_hir::{HirEnumId, HirExpr, HirStructId, HirType};
use hibana_span::{R, Span};
use std::collections::HashMap;

impl<'a> GlobalCtx<'a> {
    #[allow(clippy::too_many_arguments)]
    fn decode_obj_field_expr(
        &mut self,
        pairs_expr: Expr,
        key_name: &str,
        sub_path: Expr,
        fty: &Ty,
        frep: &PhysicalRep,
        res_enum: EnumId,
        res_rep: &PhysicalRep,
        meta: &JsonCoreMeta,
        span: Span,
    ) -> R<Expr> {
        let (find_fn, opt_jv_enum, opt_jv_rep) = self.ensure_json_obj_find_fn(meta, span)?;
        let (f_dec, f_res_enum, f_res_rep, dec_f_rep) = self.ensure_json_decoder_fn(fty, span)?;
        let found_call = Expr::new(
            ExprKind::CallDirect {
                callee: find_fn,
                args: vec![pairs_expr, ir_str(key_name, span)],
            },
            opt_jv_rep,
            span,
        );
        let some_b = self.fresh_core_local();
        let dec_call = Expr::new(
            ExprKind::CallDirect {
                callee: f_dec,
                args: vec![
                    ir_local(some_b, meta.jv_rep.clone(), span),
                    sub_path.clone(),
                ],
            },
            f_res_rep,
            span,
        );
        let tried = ir_try_result(
            self, dec_call, f_res_enum, &dec_f_rep, res_enum, res_rep, span,
        );
        let some_val = self.coerce_expr_rep(tried, frep, span);

        let none_arm_body = if let Ty::Enum(eid, opt_args) = fty
            && *eid == self.hir.option_enum
            && opt_args.len() == 1
        {
            let mono_fopt = self.ensure_mono_enum(*eid, opt_args)?;
            let none_val = Expr::new(
                ExprKind::EnumLit {
                    enum_id: mono_fopt.core_id,
                    variant_index: 0,
                    fields: Vec::new(),
                },
                PhysicalRep::Enum(mono_fopt.core_id),
                span,
            );
            let coerced_none = self.coerce_expr_rep(none_val, frep, span);
            expr_to_block(coerced_none, frep.clone())
        } else {
            let miss_msg = ir_cats(
                vec![sub_path, ir_str(": 必須フィールドがありません", span)],
                span,
            );
            Block {
                stmts: vec![Stmt::Return {
                    value: Some(ir_err(res_enum, res_rep, miss_msg, span)),
                    span,
                }],
                tail: None,
                rep: PhysicalRep::Never,
            }
        };

        Ok(Expr::new(
            ExprKind::SwitchTag {
                scrutinee: Box::new(found_call),
                enum_id: opt_jv_enum,
                arms: vec![
                    TagArm {
                        variant_index: 0,
                        bindings: Vec::new(),
                        body: none_arm_body,
                    },
                    TagArm {
                        variant_index: 1,
                        bindings: vec![(Some(some_b), meta.jv_rep.clone())],
                        body: expr_to_block(some_val, frep.clone()),
                    },
                ],
                default: None,
            },
            frep.clone(),
            span,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_decode_struct(
        &mut self,
        sid: HirStructId,
        targs: &[Ty],
        jv_expr: Expr,
        path_expr: Expr,
        res_enum: EnumId,
        res_rep: &PhysicalRep,
        meta: &JsonCoreMeta,
        span: Span,
    ) -> R<Expr> {
        let hst = self.structs_hir[&sid];
        let mono_st = self.ensure_mono_struct(sid, targs)?;
        let st_rep = PhysicalRep::Struct(mono_st.core_id);

        if hst.is_tuple && mono_st.fields.len() == 1 {
            let (_, fty, frep) = mono_st.fields[0].clone();
            let (f_dec, f_res_enum, f_res_rep, dec_f_rep) =
                self.ensure_json_decoder_fn(&fty, span)?;
            let call = Expr::new(
                ExprKind::CallDirect {
                    callee: f_dec,
                    args: vec![jv_expr, path_expr],
                },
                f_res_rep,
                span,
            );
            let tried = ir_try_result(self, call, f_res_enum, &dec_f_rep, res_enum, res_rep, span);
            let coerced = self.coerce_expr_rep(tried, &frep, span);
            let lit = Expr::new(
                ExprKind::StructLit {
                    struct_id: mono_st.core_id,
                    fields: vec![coerced],
                },
                st_rep,
                span,
            );
            return Ok(ir_ok(res_enum, res_rep, lit, span));
        }

        if hst.is_tuple {
            let jv_vec_rep = PhysicalRep::Vec(Box::new(meta.jv_rep.clone()));
            let arr_id = self.fresh_core_local();
            let expected_len = mono_st.fields.len() as i64;
            let len_err = ir_cats(
                vec![
                    path_expr.clone(),
                    ir_str(
                        format!(": 要素数 {expected_len} の JSON 配列が必要です"),
                        span,
                    ),
                ],
                span,
            );
            let mut stmts = vec![ir_guard_err(
                ir_ne_int(
                    ir_vec_len(ir_local(arr_id, jv_vec_rep.clone(), span), span),
                    ir_int(expected_len, span),
                    span,
                ),
                res_enum,
                res_rep,
                len_err,
                span,
            )];
            let mut field_exprs = Vec::with_capacity(mono_st.fields.len());
            for (idx, (_, fty, frep)) in mono_st.fields.iter().cloned().enumerate() {
                let (f_dec, f_res_enum, f_res_rep, dec_f_rep) =
                    self.ensure_json_decoder_fn(&fty, span)?;
                let sub_path = ir_cats(
                    vec![path_expr.clone(), ir_str(format!("[{idx}]"), span)],
                    span,
                );
                let item_jv = ir_vec_get(
                    ir_local(arr_id, jv_vec_rep.clone(), span),
                    ir_int(idx as i64, span),
                    meta.jv_rep.clone(),
                    span,
                );
                let call = Expr::new(
                    ExprKind::CallDirect {
                        callee: f_dec,
                        args: vec![item_jv, sub_path],
                    },
                    f_res_rep,
                    span,
                );
                let tried =
                    ir_try_result(self, call, f_res_enum, &dec_f_rep, res_enum, res_rep, span);
                let coerced = self.coerce_expr_rep(tried, &frep, span);
                let fid = self.fresh_core_local();
                stmts.push(ir_let(
                    fid,
                    &format!("$jt_{idx}"),
                    false,
                    frep.clone(),
                    coerced,
                    span,
                ));
                field_exprs.push(ir_local(fid, frep, span));
            }
            let lit = Expr::new(
                ExprKind::StructLit {
                    struct_id: mono_st.core_id,
                    fields: field_exprs,
                },
                st_rep,
                span,
            );
            let arm_body = Block {
                stmts,
                tail: Some(Box::new(ir_ok(res_enum, res_rep, lit, span))),
                rep: res_rep.clone(),
            };
            let err_msg = ir_cats(
                vec![path_expr, ir_str(": JSON の配列が必要です", span)],
                span,
            );
            return Ok(Expr::new(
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
            ));
        }

        let pairs_vec_rep = PhysicalRep::Vec(Box::new(meta.pair_rep.clone()));
        let pairs_id = self.fresh_core_local();
        let mut stmts = Vec::with_capacity(mono_st.fields.len());
        let mut field_exprs = Vec::with_capacity(mono_st.fields.len());
        for (fname, fty, frep) in mono_st.fields.iter().cloned() {
            let sub_path = ir_cats(
                vec![path_expr.clone(), ir_str(format!(".{fname}"), span)],
                span,
            );
            let fval = self.decode_obj_field_expr(
                ir_local(pairs_id, pairs_vec_rep.clone(), span),
                &fname,
                sub_path,
                &fty,
                &frep,
                res_enum,
                res_rep,
                meta,
                span,
            )?;
            let fid = self.fresh_core_local();
            stmts.push(ir_let(
                fid,
                &format!("$jf_{fname}"),
                false,
                frep.clone(),
                fval,
                span,
            ));
            field_exprs.push(ir_local(fid, frep, span));
        }
        let lit = Expr::new(
            ExprKind::StructLit {
                struct_id: mono_st.core_id,
                fields: field_exprs,
            },
            st_rep,
            span,
        );
        let arm_body = Block {
            stmts,
            tail: Some(Box::new(ir_ok(res_enum, res_rep, lit, span))),
            rep: res_rep.clone(),
        };
        let err_msg = ir_cats(
            vec![path_expr, ir_str(": JSON のオブジェクトが必要です", span)],
            span,
        );
        Ok(Expr::new(
            ExprKind::SwitchTag {
                scrutinee: Box::new(jv_expr),
                enum_id: meta.jv_core_id,
                arms: vec![TagArm {
                    variant_index: 6,
                    bindings: vec![(Some(pairs_id), pairs_vec_rep)],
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_decode_enum(
        &mut self,
        eid: HirEnumId,
        targs: &[Ty],
        jv_expr: Expr,
        path_expr: Expr,
        res_enum: EnumId,
        res_rep: &PhysicalRep,
        meta: &JsonCoreMeta,
        span: Span,
    ) -> R<Expr> {
        let hen = self.enums_hir[&eid];
        let mono_en = self.ensure_mono_enum(eid, targs)?;
        let en_rep = PhysicalRep::Enum(mono_en.core_id);
        let all_unit = hen.variants.iter().all(|v| v.fields.is_empty());

        let build_str_unit_dispatch = |tag_local: LocalId, err_prefix: Expr| -> Expr {
            let unknown = ir_err(
                res_enum,
                res_rep,
                ir_cats(
                    vec![
                        err_prefix,
                        ir_str(": 不明な列挙型バリアント \"", span),
                        ir_local(tag_local, PhysicalRep::Str, span),
                        ir_str("\" です", span),
                    ],
                    span,
                ),
                span,
            );
            let mut cur = unknown;
            for (v_idx, mv) in mono_en.variants.iter().enumerate().rev() {
                if !mv.fields.is_empty() {
                    continue;
                }
                let raw_vname = hen.variants[v_idx].name.clone();
                let ok_v = ir_ok(
                    res_enum,
                    res_rep,
                    Expr::new(
                        ExprKind::EnumLit {
                            enum_id: mono_en.core_id,
                            variant_index: v_idx,
                            fields: Vec::new(),
                        },
                        en_rep.clone(),
                        span,
                    ),
                    span,
                );
                cur = Expr::new(
                    ExprKind::If {
                        cond: Box::new(ir_eq_str(
                            ir_local(tag_local, PhysicalRep::Str, span),
                            ir_str(raw_vname, span),
                            span,
                        )),
                        then_branch: expr_to_block(ok_v, res_rep.clone()),
                        else_branch: Some(expr_to_block(cur, res_rep.clone())),
                    },
                    res_rep.clone(),
                    span,
                );
            }
            cur
        };

        if all_unit {
            let s_id = self.fresh_core_local();
            let dispatch = build_str_unit_dispatch(s_id, path_expr.clone());
            let err_msg = ir_cats(
                vec![
                    path_expr,
                    ir_str(": バリアント名の JSON 文字列が必要です", span),
                ],
                span,
            );
            return Ok(Expr::new(
                ExprKind::SwitchTag {
                    scrutinee: Box::new(jv_expr),
                    enum_id: meta.jv_core_id,
                    arms: vec![TagArm {
                        variant_index: 4,
                        bindings: vec![(Some(s_id), PhysicalRep::Str)],
                        body: expr_to_block(dispatch, res_rep.clone()),
                    }],
                    default: Some(expr_to_block(
                        ir_err(res_enum, res_rep, err_msg, span),
                        res_rep.clone(),
                    )),
                },
                res_rep.clone(),
                span,
            ));
        }

        // タグ付きデータ列挙型: {"type": "Variant", "value": ...}（0 引数バリアントは単体文字列も許容）
        let unit_str_id = self.fresh_core_local();
        let unit_str_dispatch = build_str_unit_dispatch(unit_str_id, path_expr.clone());

        let pairs_vec_rep = PhysicalRep::Vec(Box::new(meta.pair_rep.clone()));
        let jv_vec_rep = PhysicalRep::Vec(Box::new(meta.jv_rep.clone()));
        let pairs_id = self.fresh_core_local();
        let tag_id = self.fresh_core_local();
        let type_path = ir_cats(vec![path_expr.clone(), ir_str(".type", span)], span);
        let tag_val_expr = self.decode_obj_field_expr(
            ir_local(pairs_id, pairs_vec_rep.clone(), span),
            "type",
            type_path.clone(),
            &Ty::Str,
            &PhysicalRep::Str,
            res_enum,
            res_rep,
            meta,
            span,
        )?;

        let mut dispatch_cur = ir_err(
            res_enum,
            res_rep,
            ir_cats(
                vec![
                    type_path,
                    ir_str(": 不明な列挙型バリアント \"", span),
                    ir_local(tag_id, PhysicalRep::Str, span),
                    ir_str("\" です", span),
                ],
                span,
            ),
            span,
        );

        let variants_cloned = mono_en.variants.clone();
        for (v_idx, mv) in variants_cloned.iter().enumerate().rev() {
            let raw_vname = hen.variants[v_idx].name.clone();
            let v_block = if mv.fields.is_empty() {
                let lit = Expr::new(
                    ExprKind::EnumLit {
                        enum_id: mono_en.core_id,
                        variant_index: v_idx,
                        fields: Vec::new(),
                    },
                    en_rep.clone(),
                    span,
                );
                expr_to_block(ir_ok(res_enum, res_rep, lit, span), res_rep.clone())
            } else if hen.variants[v_idx].is_record {
                let mut f_stmts = Vec::with_capacity(mv.fields.len());
                let mut f_exprs = Vec::with_capacity(mv.fields.len());
                for (fname, fty, frep) in &mv.fields {
                    let f_path = ir_cats(
                        vec![path_expr.clone(), ir_str(format!(".{fname}"), span)],
                        span,
                    );
                    let fval = self.decode_obj_field_expr(
                        ir_local(pairs_id, pairs_vec_rep.clone(), span),
                        fname,
                        f_path,
                        fty,
                        frep,
                        res_enum,
                        res_rep,
                        meta,
                        span,
                    )?;
                    let flocal = self.fresh_core_local();
                    f_stmts.push(ir_let(
                        flocal,
                        &format!("$jer_{fname}"),
                        false,
                        frep.clone(),
                        fval,
                        span,
                    ));
                    f_exprs.push(ir_local(flocal, frep.clone(), span));
                }
                let lit = Expr::new(
                    ExprKind::EnumLit {
                        enum_id: mono_en.core_id,
                        variant_index: v_idx,
                        fields: f_exprs,
                    },
                    en_rep.clone(),
                    span,
                );
                Block {
                    stmts: f_stmts,
                    tail: Some(Box::new(ir_ok(res_enum, res_rep, lit, span))),
                    rep: res_rep.clone(),
                }
            } else if mv.fields.len() == 1 {
                let (_, fty, frep) = &mv.fields[0];
                let val_path = ir_cats(vec![path_expr.clone(), ir_str(".value", span)], span);
                let fval = self.decode_obj_field_expr(
                    ir_local(pairs_id, pairs_vec_rep.clone(), span),
                    "value",
                    val_path,
                    fty,
                    frep,
                    res_enum,
                    res_rep,
                    meta,
                    span,
                )?;
                let lit = Expr::new(
                    ExprKind::EnumLit {
                        enum_id: mono_en.core_id,
                        variant_index: v_idx,
                        fields: vec![fval],
                    },
                    en_rep.clone(),
                    span,
                );
                expr_to_block(ir_ok(res_enum, res_rep, lit, span), res_rep.clone())
            } else {
                let val_path = ir_cats(vec![path_expr.clone(), ir_str(".value", span)], span);
                let val_jv = self.decode_obj_field_expr(
                    ir_local(pairs_id, pairs_vec_rep.clone(), span),
                    "value",
                    val_path.clone(),
                    &Ty::Enum(meta.jv_hir_id, Vec::new()),
                    &meta.jv_rep,
                    res_enum,
                    res_rep,
                    meta,
                    span,
                )?;
                let arr_b = self.fresh_core_local();
                let arr_id = self.fresh_core_local();
                let expected_k = mv.fields.len() as i64;
                let arr_err = ir_cats(
                    vec![
                        val_path.clone(),
                        ir_str(
                            format!(": 要素数 {expected_k} の JSON 配列が必要です"),
                            span,
                        ),
                    ],
                    span,
                );
                let extract_arr = Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(val_jv),
                        enum_id: meta.jv_core_id,
                        arms: vec![TagArm {
                            variant_index: 5,
                            bindings: vec![(Some(arr_b), jv_vec_rep.clone())],
                            body: expr_to_block(
                                ir_local(arr_b, jv_vec_rep.clone(), span),
                                jv_vec_rep.clone(),
                            ),
                        }],
                        default: Some(Block {
                            stmts: vec![Stmt::Return {
                                value: Some(ir_err(res_enum, res_rep, arr_err.clone(), span)),
                                span,
                            }],
                            tail: None,
                            rep: PhysicalRep::Never,
                        }),
                    },
                    jv_vec_rep.clone(),
                    span,
                );
                let mut v_stmts = vec![
                    ir_let(
                        arr_id,
                        "$jev_arr",
                        false,
                        jv_vec_rep.clone(),
                        extract_arr,
                        span,
                    ),
                    ir_guard_err(
                        ir_ne_int(
                            ir_vec_len(ir_local(arr_id, jv_vec_rep.clone(), span), span),
                            ir_int(expected_k, span),
                            span,
                        ),
                        res_enum,
                        res_rep,
                        arr_err,
                        span,
                    ),
                ];
                let mut f_exprs = Vec::with_capacity(mv.fields.len());
                for (f_idx, (_, fty, frep)) in mv.fields.iter().enumerate() {
                    let (f_dec, f_res_enum, f_res_rep, dec_f_rep) =
                        self.ensure_json_decoder_fn(fty, span)?;
                    let sub_p = ir_cats(
                        vec![val_path.clone(), ir_str(format!("[{f_idx}]"), span)],
                        span,
                    );
                    let item_jv = ir_vec_get(
                        ir_local(arr_id, jv_vec_rep.clone(), span),
                        ir_int(f_idx as i64, span),
                        meta.jv_rep.clone(),
                        span,
                    );
                    let call = Expr::new(
                        ExprKind::CallDirect {
                            callee: f_dec,
                            args: vec![item_jv, sub_p],
                        },
                        f_res_rep,
                        span,
                    );
                    let tried =
                        ir_try_result(self, call, f_res_enum, &dec_f_rep, res_enum, res_rep, span);
                    let coerced = self.coerce_expr_rep(tried, frep, span);
                    let fid = self.fresh_core_local();
                    v_stmts.push(ir_let(
                        fid,
                        &format!("$jev_{f_idx}"),
                        false,
                        frep.clone(),
                        coerced,
                        span,
                    ));
                    f_exprs.push(ir_local(fid, frep.clone(), span));
                }
                let lit = Expr::new(
                    ExprKind::EnumLit {
                        enum_id: mono_en.core_id,
                        variant_index: v_idx,
                        fields: f_exprs,
                    },
                    en_rep.clone(),
                    span,
                );
                Block {
                    stmts: v_stmts,
                    tail: Some(Box::new(ir_ok(res_enum, res_rep, lit, span))),
                    rep: res_rep.clone(),
                }
            };

            dispatch_cur = Expr::new(
                ExprKind::If {
                    cond: Box::new(ir_eq_str(
                        ir_local(tag_id, PhysicalRep::Str, span),
                        ir_str(raw_vname, span),
                        span,
                    )),
                    then_branch: v_block,
                    else_branch: Some(expr_to_block(dispatch_cur, res_rep.clone())),
                },
                res_rep.clone(),
                span,
            );
        }

        let obj_body = Block {
            stmts: vec![ir_let(
                tag_id,
                "$je_tag",
                false,
                PhysicalRep::Str,
                tag_val_expr,
                span,
            )],
            tail: Some(Box::new(dispatch_cur)),
            rep: res_rep.clone(),
        };
        let err_msg = ir_cats(
            vec![
                path_expr,
                ir_str(": 列挙型の JSON オブジェクトが必要です", span),
            ],
            span,
        );
        Ok(Expr::new(
            ExprKind::SwitchTag {
                scrutinee: Box::new(jv_expr),
                enum_id: meta.jv_core_id,
                arms: vec![
                    TagArm {
                        variant_index: 4,
                        bindings: vec![(Some(unit_str_id), PhysicalRep::Str)],
                        body: expr_to_block(unit_str_dispatch, res_rep.clone()),
                    },
                    TagArm {
                        variant_index: 6,
                        bindings: vec![(Some(pairs_id), pairs_vec_rep)],
                        body: obj_body,
                    },
                ],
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

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_json_from_value(
        &mut self,
        target_hty: &HirType,
        arg_expr: &HirExpr,
        span: Span,
    ) -> R<CheckedExpr> {
        let target_ty = self.resolve_local_type(target_hty)?;
        self.g.validate_json_serializable_ty(&target_ty, span)?;
        let target_rep = self.g.physical_rep_of_ty(&target_ty, &self.facts)?;
        let meta = self.g.json_core_meta(span)?;
        let jv_ty = Ty::Enum(meta.jv_hir_id, Vec::new());
        let c_jv = self.check_expr(arg_expr, Some(&jv_ty))?;
        let jv_core = self.coerce_to(c_jv, &jv_ty, &meta.jv_rep, arg_expr.span)?;

        let res_enum_hir = self.g.hir.result_enum;
        let res_targs = vec![target_ty.clone(), Ty::Str];
        let mono_res = self.g.ensure_mono_enum(res_enum_hir, &res_targs)?;
        let expected_res_rep = PhysicalRep::Enum(mono_res.core_id);

        if has_outer_local_refinement(&target_ty) {
            let mut snap_stmts = Vec::new();
            let mut sym_to_local: HashMap<SymVar, (LocalId, PhysicalRep)> = HashMap::new();
            for entry in self.locals.values() {
                if let SymTerm::Var(sv) | SymTerm::FloatVar(sv) = entry.sym {
                    if entry.mutable {
                        let snap_id = self.g.fresh_core_local();
                        snap_stmts.push(ir_let(
                            snap_id,
                            &format!("$snap_{}", entry.name),
                            false,
                            entry.rep.clone(),
                            ir_local(entry.core_id, entry.rep.clone(), span),
                            span,
                        ));
                        sym_to_local.insert(sv, (snap_id, entry.rep.clone()));
                    } else {
                        sym_to_local.insert(sv, (entry.core_id, entry.rep.clone()));
                    }
                }
            }
            let base_ty = target_ty.unrefine().clone();
            let (base_fn, base_res_enum, base_res_rep, base_rep) =
                self.g.ensure_json_decoder_fn(&base_ty, span)?;
            let call_base = Expr::new(
                ExprKind::CallDirect {
                    callee: base_fn,
                    args: vec![jv_core, ir_str("$", span)],
                },
                base_res_rep,
                span,
            );
            let ok_b = self.g.fresh_core_local();
            let err_b = self.g.fresh_core_local();
            let cond = self.g.build_refinement_chain_cond(
                &target_ty,
                ok_b,
                &base_rep,
                &sym_to_local,
                span,
            )?;
            let ok_val =
                self.g
                    .coerce_expr_rep(ir_local(ok_b, base_rep.clone(), span), &target_rep, span);
            let ok_payload =
                self.g
                    .coerce_expr_rep(ok_val, &mono_res.variants[0].fields[0].2, span);
            let err_msg = self.g.build_refine_violation_msg(
                ir_str("$", span),
                ok_b,
                &base_ty,
                &base_rep,
                span,
            );
            let check_if = Expr::new(
                ExprKind::If {
                    cond: Box::new(cond),
                    then_branch: expr_to_block(
                        ir_ok(mono_res.core_id, &expected_res_rep, ok_payload, span),
                        expected_res_rep.clone(),
                    ),
                    else_branch: Some(expr_to_block(
                        ir_err(mono_res.core_id, &expected_res_rep, err_msg, span),
                        expected_res_rep.clone(),
                    )),
                },
                expected_res_rep.clone(),
                span,
            );
            let sw = Expr::new(
                ExprKind::SwitchTag {
                    scrutinee: Box::new(call_base),
                    enum_id: base_res_enum,
                    arms: vec![
                        TagArm {
                            variant_index: 0,
                            bindings: vec![(Some(ok_b), base_rep)],
                            body: expr_to_block(check_if, expected_res_rep.clone()),
                        },
                        TagArm {
                            variant_index: 1,
                            bindings: vec![(Some(err_b), PhysicalRep::Str)],
                            body: expr_to_block(
                                ir_err(
                                    mono_res.core_id,
                                    &expected_res_rep,
                                    ir_local(err_b, PhysicalRep::Str, span),
                                    span,
                                ),
                                expected_res_rep.clone(),
                            ),
                        },
                    ],
                    default: None,
                },
                expected_res_rep.clone(),
                span,
            );
            return Ok(CheckedExpr {
                core: Expr::new(
                    ExprKind::Block(Block {
                        stmts: snap_stmts,
                        tail: Some(Box::new(sw)),
                        rep: expected_res_rep.clone(),
                    }),
                    expected_res_rep,
                    span,
                ),
                ty: Ty::Enum(res_enum_hir, res_targs),
                sym: self.g.fresh_opaque(),
            });
        }

        let (dec_fn, _, dec_res_rep, _) = self.g.ensure_json_decoder_fn(&target_ty, span)?;
        let raw_call = Expr::new(
            ExprKind::CallDirect {
                callee: dec_fn,
                args: vec![jv_core, ir_str("$", span)],
            },
            dec_res_rep,
            span,
        );
        let coerced = self.g.coerce_expr_rep(raw_call, &expected_res_rep, span);
        Ok(CheckedExpr {
            core: coerced,
            ty: Ty::Enum(res_enum_hir, res_targs),
            sym: self.g.fresh_opaque(),
        })
    }
}
