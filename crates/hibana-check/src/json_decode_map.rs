//! `std::json` デコーダ合成（JSON オブジェクト検索ヘルパーと `Map<K, V>` の復元）。

use crate::decl::GlobalCtx;
use crate::json_decode::{ir_guard_err, ir_try_result};
use crate::json_ir::{
    JsonCoreMeta, i64_rep, ir_add1, ir_assign, ir_bool, ir_cats, ir_eq_str, ir_err, ir_field,
    ir_int, ir_let, ir_local, ir_lt, ir_ne_int, ir_ok, ir_str, ir_to_str, ir_vec_get, ir_vec_len,
    ir_vec_push,
};
use crate::refine::expr_to_block;
use crate::ty::Ty;
use hibana_core::{
    Block, EnumId, Expr, ExprKind, FnId, Function, LocalId, Param, PhysicalRep, Stmt, StructId,
    TagArm,
};
use hibana_hir::HirStructId;
use hibana_span::{R, Span};

impl<'a> GlobalCtx<'a> {
    /// `Vec<Pair<String, JsonValue>>` から指定キーの最後の値を返す共有 Core IR ヘルパーを取得する。
    pub(crate) fn ensure_json_obj_find_fn(
        &mut self,
        meta: &JsonCoreMeta,
        span: Span,
    ) -> R<(FnId, EnumId, PhysicalRep)> {
        let jv_ty = Ty::Enum(meta.jv_hir_id, Vec::new());
        let mono_opt = self.ensure_mono_enum(self.hir.option_enum, &[jv_ty])?;
        let opt_enum = mono_opt.core_id;
        let opt_rep = PhysicalRep::Enum(opt_enum);
        if let Some(&fid) = self.json_decoders.get("$obj_find_last") {
            return Ok((fid, opt_enum, opt_rep));
        }

        let fn_id = self.fresh_fn_id();
        self.json_decoders.insert("$obj_find_last".into(), fn_id);

        let pairs_vec_rep = PhysicalRep::Vec(Box::new(meta.pair_rep.clone()));
        let pairs_param = self.fresh_core_local();
        let key_param = self.fresh_core_local();
        let res_id = self.fresh_core_local();
        let len_id = self.fresh_core_local();
        let idx_id = self.fresh_core_local();
        let cur_id = self.fresh_core_local();

        let none_expr = Expr::new(
            ExprKind::EnumLit {
                enum_id: opt_enum,
                variant_index: 0,
                fields: Vec::new(),
            },
            opt_rep.clone(),
            span,
        );
        let cur_pair = ir_vec_get(
            ir_local(pairs_param, pairs_vec_rep.clone(), span),
            ir_local(idx_id, i64_rep(), span),
            meta.pair_rep.clone(),
            span,
        );
        let cur_k = ir_field(
            ir_local(cur_id, meta.pair_rep.clone(), span),
            meta.pair_core_id,
            0,
            PhysicalRep::Str,
            span,
        );
        let cur_v = ir_field(
            ir_local(cur_id, meta.pair_rep.clone(), span),
            meta.pair_core_id,
            1,
            meta.jv_rep.clone(),
            span,
        );
        let some_v = Expr::new(
            ExprKind::EnumLit {
                enum_id: opt_enum,
                variant_index: 1,
                fields: vec![cur_v],
            },
            opt_rep.clone(),
            span,
        );
        let body = Block {
            stmts: vec![
                ir_let(res_id, "$of_res", true, opt_rep.clone(), none_expr, span),
                ir_let(
                    len_id,
                    "$of_len",
                    false,
                    i64_rep(),
                    ir_vec_len(ir_local(pairs_param, pairs_vec_rep.clone(), span), span),
                    span,
                ),
                ir_let(idx_id, "$of_i", true, i64_rep(), ir_int(0, span), span),
                Stmt::While {
                    cond: ir_lt(
                        ir_local(idx_id, i64_rep(), span),
                        ir_local(len_id, i64_rep(), span),
                        span,
                    ),
                    body: Block {
                        stmts: vec![
                            ir_let(
                                cur_id,
                                "$of_p",
                                false,
                                meta.pair_rep.clone(),
                                cur_pair,
                                span,
                            ),
                            Stmt::Expr(Expr::new(
                                ExprKind::If {
                                    cond: Box::new(ir_eq_str(
                                        cur_k,
                                        ir_local(key_param, PhysicalRep::Str, span),
                                        span,
                                    )),
                                    then_branch: Block {
                                        stmts: vec![ir_assign(res_id, some_v, span)],
                                        tail: None,
                                        rep: PhysicalRep::Unit,
                                    },
                                    else_branch: None,
                                },
                                PhysicalRep::Unit,
                                span,
                            )),
                            ir_assign(idx_id, ir_add1(idx_id, span), span),
                        ],
                        tail: None,
                        rep: PhysicalRep::Unit,
                    },
                    span,
                },
            ],
            tail: Some(Box::new(ir_local(res_id, opt_rep.clone(), span))),
            rep: opt_rep.clone(),
        };

        self.core_functions.push(Function {
            id: fn_id,
            name: format!("__json_obj_find_{}", fn_id.0),
            params: vec![
                Param {
                    id: pairs_param,
                    name: "pairs".into(),
                    rep: pairs_vec_rep,
                },
                Param {
                    id: key_param,
                    name: "key".into(),
                    rep: PhysicalRep::Str,
                },
            ],
            ret: opt_rep.clone(),
            takes_ctx: false,
            body,
            span,
        });
        Ok((fn_id, opt_enum, opt_rep))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_map_upsert_stmts(
        &mut self,
        out_id: LocalId,
        entries_rep: &PhysicalRep,
        kv_sid: StructId,
        kv_rep: &PhysicalRep,
        k_id: LocalId,
        k_rep: &PhysicalRep,
        v_id: LocalId,
        v_rep: &PhysicalRep,
        span: Span,
    ) -> Vec<Stmt> {
        let found_id = self.fresh_core_local();
        let m_id = self.fresh_core_local();
        let new_pair_id = self.fresh_core_local();

        let new_pair = Expr::new(
            ExprKind::StructLit {
                struct_id: kv_sid,
                fields: vec![
                    ir_local(k_id, k_rep.clone(), span),
                    ir_local(v_id, v_rep.clone(), span),
                ],
            },
            kv_rep.clone(),
            span,
        );
        let existing_pair = ir_vec_get(
            ir_local(out_id, entries_rep.clone(), span),
            ir_local(m_id, i64_rep(), span),
            kv_rep.clone(),
            span,
        );
        let existing_k = ir_field(existing_pair, kv_sid, 0, k_rep.clone(), span);
        let k_eq = Expr::new(
            ExprKind::DeepEq {
                eq: true,
                lhs: Box::new(existing_k),
                rhs: Box::new(ir_local(k_id, k_rep.clone(), span)),
            },
            PhysicalRep::Bool,
            span,
        );
        let replaced_vec = Expr::new(
            ExprKind::VecSet {
                vec: Box::new(ir_local(out_id, entries_rep.clone(), span)),
                index: Box::new(ir_local(m_id, i64_rep(), span)),
                elem: Box::new(ir_local(new_pair_id, kv_rep.clone(), span)),
                proven_in_bounds: true,
            },
            entries_rep.clone(),
            span,
        );
        vec![
            ir_let(new_pair_id, "$jm_np", false, kv_rep.clone(), new_pair, span),
            ir_let(
                found_id,
                "$jm_fnd",
                true,
                PhysicalRep::Bool,
                ir_bool(false, span),
                span,
            ),
            ir_let(m_id, "$jm_m", true, i64_rep(), ir_int(0, span), span),
            Stmt::While {
                cond: ir_lt(
                    ir_local(m_id, i64_rep(), span),
                    ir_vec_len(ir_local(out_id, entries_rep.clone(), span), span),
                    span,
                ),
                body: Block {
                    stmts: vec![
                        Stmt::Expr(Expr::new(
                            ExprKind::If {
                                cond: Box::new(k_eq),
                                then_branch: Block {
                                    stmts: vec![
                                        ir_assign(out_id, replaced_vec, span),
                                        ir_assign(found_id, ir_bool(true, span), span),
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
                        ir_assign(m_id, ir_add1(m_id, span), span),
                    ],
                    tail: None,
                    rep: PhysicalRep::Unit,
                },
                span,
            },
            Stmt::Expr(Expr::new(
                ExprKind::If {
                    cond: Box::new(Expr::new(
                        ExprKind::Not(Box::new(ir_local(found_id, PhysicalRep::Bool, span))),
                        PhysicalRep::Bool,
                        span,
                    )),
                    then_branch: Block {
                        stmts: vec![ir_assign(
                            out_id,
                            ir_vec_push(
                                ir_local(out_id, entries_rep.clone(), span),
                                ir_local(new_pair_id, kv_rep.clone(), span),
                                entries_rep.clone(),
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
            )),
        ]
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_decode_map(
        &mut self,
        map_sid: HirStructId,
        targs: &[Ty],
        jv_expr: Expr,
        path_expr: Expr,
        res_enum: EnumId,
        res_rep: &PhysicalRep,
        meta: &JsonCoreMeta,
        span: Span,
    ) -> R<Expr> {
        let mono_map = self.ensure_mono_struct(map_sid, targs)?;
        let map_rep = PhysicalRep::Struct(mono_map.core_id);
        let entries_rep = mono_map.fields[0].2.clone();
        let pair_hir = self.hir.pair_struct.expect("std::Pair present");
        let mono_kv = self.ensure_mono_struct(pair_hir, targs)?;
        let k_rep = mono_kv.fields[0].2.clone();
        let v_rep = mono_kv.fields[1].2.clone();
        let kv_rep = PhysicalRep::Struct(mono_kv.core_id);

        let (k_dec, k_res_enum, k_res_rep, dec_k_rep) =
            self.ensure_json_decoder_fn(&targs[0], span)?;
        let (v_dec, v_res_enum, v_res_rep, dec_v_rep) =
            self.ensure_json_decoder_fn(&targs[1], span)?;

        let out_id = self.fresh_core_local();
        let len_id = self.fresh_core_local();
        let idx_id = self.fresh_core_local();
        let k_val_id = self.fresh_core_local();
        let v_val_id = self.fresh_core_local();
        let upsert = self.build_map_upsert_stmts(
            out_id,
            &entries_rep,
            mono_kv.core_id,
            &kv_rep,
            k_val_id,
            &k_rep,
            v_val_id,
            &v_rep,
            span,
        );
        let map_lit = Expr::new(
            ExprKind::StructLit {
                struct_id: mono_map.core_id,
                fields: vec![ir_local(out_id, entries_rep.clone(), span)],
            },
            map_rep,
            span,
        );

        if *targs[0].unrefine() == Ty::Str {
            let pairs_vec_rep = PhysicalRep::Vec(Box::new(meta.pair_rep.clone()));
            let pairs_id = self.fresh_core_local();
            let cur_p_id = self.fresh_core_local();
            let sub_path_id = self.fresh_core_local();

            let raw_k = ir_field(
                ir_local(cur_p_id, meta.pair_rep.clone(), span),
                meta.pair_core_id,
                0,
                PhysicalRep::Str,
                span,
            );
            let raw_v = ir_field(
                ir_local(cur_p_id, meta.pair_rep.clone(), span),
                meta.pair_core_id,
                1,
                meta.jv_rep.clone(),
                span,
            );
            let k_jv = Expr::new(
                ExprKind::EnumLit {
                    enum_id: meta.jv_core_id,
                    variant_index: 4,
                    fields: vec![raw_k.clone()],
                },
                meta.jv_rep.clone(),
                span,
            );
            let k_tried = ir_try_result(
                self,
                Expr::new(
                    ExprKind::CallDirect {
                        callee: k_dec,
                        args: vec![k_jv, ir_local(sub_path_id, PhysicalRep::Str, span)],
                    },
                    k_res_rep,
                    span,
                ),
                k_res_enum,
                &dec_k_rep,
                res_enum,
                res_rep,
                span,
            );
            let v_tried = ir_try_result(
                self,
                Expr::new(
                    ExprKind::CallDirect {
                        callee: v_dec,
                        args: vec![raw_v, ir_local(sub_path_id, PhysicalRep::Str, span)],
                    },
                    v_res_rep,
                    span,
                ),
                v_res_enum,
                &dec_v_rep,
                res_enum,
                res_rep,
                span,
            );
            let k_coerced = self.coerce_expr_rep(k_tried, &k_rep, span);
            let v_coerced = self.coerce_expr_rep(v_tried, &v_rep, span);

            let mut loop_stmts = vec![
                ir_let(
                    cur_p_id,
                    "$jm_p",
                    false,
                    meta.pair_rep.clone(),
                    ir_vec_get(
                        ir_local(pairs_id, pairs_vec_rep.clone(), span),
                        ir_local(idx_id, i64_rep(), span),
                        meta.pair_rep.clone(),
                        span,
                    ),
                    span,
                ),
                ir_let(
                    sub_path_id,
                    "$jm_sp",
                    false,
                    PhysicalRep::Str,
                    ir_cats(vec![path_expr.clone(), ir_str(".", span), raw_k], span),
                    span,
                ),
                ir_let(k_val_id, "$jm_k", false, k_rep, k_coerced, span),
                ir_let(v_val_id, "$jm_v", false, v_rep, v_coerced, span),
            ];
            loop_stmts.extend(upsert);
            loop_stmts.push(ir_assign(idx_id, ir_add1(idx_id, span), span));

            let arm_body = Block {
                stmts: vec![
                    ir_let(
                        out_id,
                        "$jm_out",
                        true,
                        entries_rep.clone(),
                        Expr::new(
                            ExprKind::VecLit {
                                elem_rep: kv_rep,
                                elems: Vec::new(),
                            },
                            entries_rep,
                            span,
                        ),
                        span,
                    ),
                    ir_let(
                        len_id,
                        "$jm_len",
                        false,
                        i64_rep(),
                        ir_vec_len(ir_local(pairs_id, pairs_vec_rep.clone(), span), span),
                        span,
                    ),
                    ir_let(idx_id, "$jm_i", true, i64_rep(), ir_int(0, span), span),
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
                tail: Some(Box::new(ir_ok(res_enum, res_rep, map_lit, span))),
                rep: res_rep.clone(),
            };
            let err_msg = ir_cats(
                vec![path_expr, ir_str(": JSON のオブジェクトが必要です", span)],
                span,
            );
            return Ok(Expr::new(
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
            ));
        }

        // 非文字列キー Map<K, V>: JSON 配列 `[[k, v], ...]` から復元する
        let jv_vec_rep = PhysicalRep::Vec(Box::new(meta.jv_rep.clone()));
        let items_id = self.fresh_core_local();
        let entry_path_id = self.fresh_core_local();
        let pair_arr_id = self.fresh_core_local();
        let pair_b = self.fresh_core_local();

        let entry_jv = ir_vec_get(
            ir_local(items_id, jv_vec_rep.clone(), span),
            ir_local(idx_id, i64_rep(), span),
            meta.jv_rep.clone(),
            span,
        );
        let pair_err = ir_cats(
            vec![
                ir_local(entry_path_id, PhysicalRep::Str, span),
                ir_str(": [key, value] の 2 要素配列が必要です", span),
            ],
            span,
        );
        let extract_pair_arr = Expr::new(
            ExprKind::SwitchTag {
                scrutinee: Box::new(entry_jv),
                enum_id: meta.jv_core_id,
                arms: vec![TagArm {
                    variant_index: 5,
                    bindings: vec![(Some(pair_b), jv_vec_rep.clone())],
                    body: expr_to_block(
                        ir_local(pair_b, jv_vec_rep.clone(), span),
                        jv_vec_rep.clone(),
                    ),
                }],
                default: Some(Block {
                    stmts: vec![Stmt::Return {
                        value: Some(ir_err(res_enum, res_rep, pair_err.clone(), span)),
                        span,
                    }],
                    tail: None,
                    rep: PhysicalRep::Never,
                }),
            },
            jv_vec_rep.clone(),
            span,
        );
        let k_tried = ir_try_result(
            self,
            Expr::new(
                ExprKind::CallDirect {
                    callee: k_dec,
                    args: vec![
                        ir_vec_get(
                            ir_local(pair_arr_id, jv_vec_rep.clone(), span),
                            ir_int(0, span),
                            meta.jv_rep.clone(),
                            span,
                        ),
                        ir_cats(
                            vec![
                                ir_local(entry_path_id, PhysicalRep::Str, span),
                                ir_str("[0]", span),
                            ],
                            span,
                        ),
                    ],
                },
                k_res_rep,
                span,
            ),
            k_res_enum,
            &dec_k_rep,
            res_enum,
            res_rep,
            span,
        );
        let v_tried = ir_try_result(
            self,
            Expr::new(
                ExprKind::CallDirect {
                    callee: v_dec,
                    args: vec![
                        ir_vec_get(
                            ir_local(pair_arr_id, jv_vec_rep.clone(), span),
                            ir_int(1, span),
                            meta.jv_rep.clone(),
                            span,
                        ),
                        ir_cats(
                            vec![
                                ir_local(entry_path_id, PhysicalRep::Str, span),
                                ir_str("[1]", span),
                            ],
                            span,
                        ),
                    ],
                },
                v_res_rep,
                span,
            ),
            v_res_enum,
            &dec_v_rep,
            res_enum,
            res_rep,
            span,
        );
        let k_coerced = self.coerce_expr_rep(k_tried, &k_rep, span);
        let v_coerced = self.coerce_expr_rep(v_tried, &v_rep, span);

        let mut loop_stmts = vec![
            ir_let(
                entry_path_id,
                "$jm_ep",
                false,
                PhysicalRep::Str,
                ir_cats(
                    vec![
                        path_expr.clone(),
                        ir_str("[", span),
                        ir_to_str(ir_local(idx_id, i64_rep(), span), span),
                        ir_str("]", span),
                    ],
                    span,
                ),
                span,
            ),
            ir_let(
                pair_arr_id,
                "$jm_pa",
                false,
                jv_vec_rep.clone(),
                extract_pair_arr,
                span,
            ),
            ir_guard_err(
                ir_ne_int(
                    ir_vec_len(ir_local(pair_arr_id, jv_vec_rep.clone(), span), span),
                    ir_int(2, span),
                    span,
                ),
                res_enum,
                res_rep,
                pair_err,
                span,
            ),
            ir_let(k_val_id, "$jm_k", false, k_rep, k_coerced, span),
            ir_let(v_val_id, "$jm_v", false, v_rep, v_coerced, span),
        ];
        loop_stmts.extend(upsert);
        loop_stmts.push(ir_assign(idx_id, ir_add1(idx_id, span), span));

        let arm_body = Block {
            stmts: vec![
                ir_let(
                    out_id,
                    "$jm_out",
                    true,
                    entries_rep.clone(),
                    Expr::new(
                        ExprKind::VecLit {
                            elem_rep: kv_rep,
                            elems: Vec::new(),
                        },
                        entries_rep,
                        span,
                    ),
                    span,
                ),
                ir_let(
                    len_id,
                    "$jm_len",
                    false,
                    i64_rep(),
                    ir_vec_len(ir_local(items_id, jv_vec_rep.clone(), span), span),
                    span,
                ),
                ir_let(idx_id, "$jm_i", true, i64_rep(), ir_int(0, span), span),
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
            tail: Some(Box::new(ir_ok(res_enum, res_rep, map_lit, span))),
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
                    bindings: vec![(Some(items_id), jv_vec_rep)],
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
