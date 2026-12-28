//! `std::json` エンコーダ合成（`__json_to_value<T>(val) -> JsonValue`）：
//! 証明済みの細分化述語を消去し、単相化済みの物理表現から直接 `JsonValue` を構築する Core IR 関数を自動導出する。

use crate::decl::GlobalCtx;
use crate::json_ir::{
    JsonCoreMeta, i64_rep, ir_add1, ir_assign, ir_field, ir_int, ir_let, ir_local, ir_lt, ir_str,
    ir_vec_get, ir_vec_len, ir_vec_push,
};
use crate::mono::{CheckedExpr, FnChecker};
use crate::refine::{cast_expr_rep, expr_to_block};
use crate::ty::{MonoTypeKey, Ty};
use hibana_core::{
    Block, Expr, ExprKind, FnId, Function, LocalId, Param, PhysicalRep, Stmt, StructId, TagArm,
};
use hibana_hir::{HirExpr, HirType};
use hibana_span::{R, Span};

impl<'a> GlobalCtx<'a> {
    pub(crate) fn ensure_json_encoder_fn(
        &mut self,
        ty: &Ty,
        rep: &PhysicalRep,
        span: Span,
    ) -> R<FnId> {
        let mkey = MonoTypeKey::from_ty_and_rep(ty, rep);
        let cache_key = format!("{mkey:?}");
        if let Some(&fid) = self.json_encoders.get(&cache_key) {
            return Ok(fid);
        }
        let meta = self.json_core_meta(span)?;
        let fn_id = self.fresh_fn_id();
        self.json_encoders.insert(cache_key, fn_id);

        let val_param = self.fresh_core_local();
        let body = self.build_json_encode_body(ty.unrefine(), rep, val_param, &meta, span)?;
        self.core_functions.push(Function {
            id: fn_id,
            name: format!("__json_enc_{}", fn_id.0),
            params: vec![Param {
                id: val_param,
                name: "v".into(),
                rep: rep.clone(),
            }],
            ret: meta.jv_rep,
            takes_ctx: false,
            body,
            span,
        });
        Ok(fn_id)
    }

    fn build_json_encode_body(
        &mut self,
        base_ty: &Ty,
        rep: &PhysicalRep,
        val_param: LocalId,
        meta: &JsonCoreMeta,
        span: Span,
    ) -> R<Block> {
        let val_expr = ir_local(val_param, rep.clone(), span);
        let jv_var = |v_idx: usize, fields: Vec<Expr>| {
            Expr::new(
                ExprKind::EnumLit {
                    enum_id: meta.jv_core_id,
                    variant_index: v_idx,
                    fields,
                },
                meta.jv_rep.clone(),
                span,
            )
        };
        let mk_pair = |k_expr: Expr, v_expr: Expr| {
            Expr::new(
                ExprKind::StructLit {
                    struct_id: meta.pair_core_id,
                    fields: vec![k_expr, v_expr],
                },
                meta.pair_rep.clone(),
                span,
            )
        };

        let out_expr = match base_ty {
            Ty::Unit => jv_var(0, Vec::new()),
            Ty::Bool => jv_var(1, vec![val_expr]),
            Ty::Int => jv_var(2, vec![cast_expr_rep(val_expr, &i64_rep(), span)]),
            Ty::Float => jv_var(3, vec![val_expr]),
            Ty::Str => jv_var(4, vec![val_expr]),
            Ty::Enum(eid, _) if *eid == meta.jv_hir_id => val_expr,
            Ty::Enum(eid, targs) if *eid == self.hir.option_enum && targs.len() == 1 => {
                let mono_opt = self.ensure_mono_enum(*eid, targs)?;
                let inner_rep = mono_opt.variants[1].fields[0].2.clone();
                let inner_enc = self.ensure_json_encoder_fn(&targs[0], &inner_rep, span)?;
                let some_b = self.fresh_core_local();
                let some_call = Expr::new(
                    ExprKind::CallDirect {
                        callee: inner_enc,
                        args: vec![ir_local(some_b, inner_rep.clone(), span)],
                    },
                    meta.jv_rep.clone(),
                    span,
                );
                Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(val_expr),
                        enum_id: mono_opt.core_id,
                        arms: vec![
                            TagArm {
                                variant_index: 0,
                                bindings: Vec::new(),
                                body: expr_to_block(jv_var(0, Vec::new()), meta.jv_rep.clone()),
                            },
                            TagArm {
                                variant_index: 1,
                                bindings: vec![(Some(some_b), inner_rep)],
                                body: expr_to_block(some_call, meta.jv_rep.clone()),
                            },
                        ],
                        default: None,
                    },
                    meta.jv_rep.clone(),
                    span,
                )
            }
            Ty::Vec(elem_ty) => {
                let PhysicalRep::Vec(elem_rep) = rep else {
                    return self.err("内部エラー: Vec の物理表現が不正です", span);
                };
                self.build_encode_vec_loop(val_expr, elem_ty, elem_rep, meta, span)?
            }
            Ty::Struct(sid, targs) if Some(*sid) == self.hir.set_struct && targs.len() == 1 => {
                let mono_set = self.ensure_mono_struct(*sid, targs)?;
                let items_rep = mono_set.fields[0].2.clone();
                let PhysicalRep::Vec(elem_rep) = &items_rep else {
                    return self.err("内部エラー: Set.items の物理表現が不正です", span);
                };
                let items_expr = ir_field(val_expr, mono_set.core_id, 0, items_rep.clone(), span);
                self.build_encode_vec_loop(items_expr, &targs[0], elem_rep, meta, span)?
            }
            Ty::Struct(sid, targs) if Some(*sid) == self.hir.map_struct && targs.len() == 2 => {
                let mono_map = self.ensure_mono_struct(*sid, targs)?;
                let entries_rep = mono_map.fields[0].2.clone();
                let pair_hir = self.hir.pair_struct.expect("std::Pair present");
                let mono_kv = self.ensure_mono_struct(pair_hir, targs)?;
                let k_rep = mono_kv.fields[0].2.clone();
                let v_rep = mono_kv.fields[1].2.clone();
                let kv_rep = PhysicalRep::Struct(mono_kv.core_id);
                let entries_expr = ir_field(val_expr, mono_map.core_id, 0, entries_rep, span);
                self.build_encode_map_loop(
                    entries_expr,
                    &targs[0],
                    &k_rep,
                    &targs[1],
                    &v_rep,
                    mono_kv.core_id,
                    &kv_rep,
                    meta,
                    span,
                )?
            }
            Ty::Struct(sid, targs) => {
                let hst = self.structs_hir[sid];
                let mono_st = self.ensure_mono_struct(*sid, targs)?;
                if hst.is_tuple && mono_st.fields.len() == 1 {
                    let (_, fty, frep) = &mono_st.fields[0];
                    let f_enc = self.ensure_json_encoder_fn(fty, frep, span)?;
                    let f_get = ir_field(val_expr, mono_st.core_id, 0, frep.clone(), span);
                    Expr::new(
                        ExprKind::CallDirect {
                            callee: f_enc,
                            args: vec![f_get],
                        },
                        meta.jv_rep.clone(),
                        span,
                    )
                } else if hst.is_tuple {
                    let mut items = Vec::with_capacity(mono_st.fields.len());
                    for (idx, (_, fty, frep)) in mono_st.fields.iter().enumerate() {
                        let f_enc = self.ensure_json_encoder_fn(fty, frep, span)?;
                        let f_get =
                            ir_field(val_expr.clone(), mono_st.core_id, idx, frep.clone(), span);
                        items.push(Expr::new(
                            ExprKind::CallDirect {
                                callee: f_enc,
                                args: vec![f_get],
                            },
                            meta.jv_rep.clone(),
                            span,
                        ));
                    }
                    let arr_vec = Expr::new(
                        ExprKind::VecLit {
                            elem_rep: meta.jv_rep.clone(),
                            elems: items,
                        },
                        PhysicalRep::Vec(Box::new(meta.jv_rep.clone())),
                        span,
                    );
                    jv_var(5, vec![arr_vec])
                } else {
                    let mut pairs = Vec::with_capacity(mono_st.fields.len());
                    for (idx, (fname, fty, frep)) in mono_st.fields.iter().enumerate() {
                        let f_enc = self.ensure_json_encoder_fn(fty, frep, span)?;
                        let f_get =
                            ir_field(val_expr.clone(), mono_st.core_id, idx, frep.clone(), span);
                        let enc_val = Expr::new(
                            ExprKind::CallDirect {
                                callee: f_enc,
                                args: vec![f_get],
                            },
                            meta.jv_rep.clone(),
                            span,
                        );
                        pairs.push(mk_pair(ir_str(fname.clone(), span), enc_val));
                    }
                    let obj_vec = Expr::new(
                        ExprKind::VecLit {
                            elem_rep: meta.pair_rep.clone(),
                            elems: pairs,
                        },
                        PhysicalRep::Vec(Box::new(meta.pair_rep.clone())),
                        span,
                    );
                    jv_var(6, vec![obj_vec])
                }
            }
            Ty::Enum(eid, targs) => {
                let hen = self.enums_hir[eid];
                let mono_en = self.ensure_mono_enum(*eid, targs)?;
                let all_unit = hen.variants.iter().all(|v| v.fields.is_empty());
                let mut arms = Vec::with_capacity(mono_en.variants.len());
                for (v_idx, mv) in mono_en.variants.iter().enumerate() {
                    let raw_vname = hen.variants[v_idx].name.clone();
                    if all_unit {
                        arms.push(TagArm {
                            variant_index: v_idx,
                            bindings: Vec::new(),
                            body: expr_to_block(
                                jv_var(4, vec![ir_str(raw_vname, span)]),
                                meta.jv_rep.clone(),
                            ),
                        });
                        continue;
                    }
                    let mut bindings = Vec::with_capacity(mv.fields.len());
                    let mut enc_fields = Vec::with_capacity(mv.fields.len());
                    for (_, fty, frep) in &mv.fields {
                        let bid = self.fresh_core_local();
                        bindings.push((Some(bid), frep.clone()));
                        let f_enc = self.ensure_json_encoder_fn(fty, frep, span)?;
                        enc_fields.push(Expr::new(
                            ExprKind::CallDirect {
                                callee: f_enc,
                                args: vec![ir_local(bid, frep.clone(), span)],
                            },
                            meta.jv_rep.clone(),
                            span,
                        ));
                    }
                    let mut obj_pairs = vec![mk_pair(
                        ir_str("type", span),
                        jv_var(4, vec![ir_str(raw_vname, span)]),
                    )];
                    if hen.variants[v_idx].is_record {
                        for ((fname, _, _), enc_f) in mv.fields.iter().zip(enc_fields) {
                            obj_pairs.push(mk_pair(ir_str(fname.clone(), span), enc_f));
                        }
                    } else if enc_fields.len() == 1 {
                        obj_pairs.push(mk_pair(ir_str("value", span), enc_fields.pop().unwrap()));
                    } else if enc_fields.len() >= 2 {
                        let arr_vec = Expr::new(
                            ExprKind::VecLit {
                                elem_rep: meta.jv_rep.clone(),
                                elems: enc_fields,
                            },
                            PhysicalRep::Vec(Box::new(meta.jv_rep.clone())),
                            span,
                        );
                        obj_pairs.push(mk_pair(ir_str("value", span), jv_var(5, vec![arr_vec])));
                    }
                    let obj_vec = Expr::new(
                        ExprKind::VecLit {
                            elem_rep: meta.pair_rep.clone(),
                            elems: obj_pairs,
                        },
                        PhysicalRep::Vec(Box::new(meta.pair_rep.clone())),
                        span,
                    );
                    arms.push(TagArm {
                        variant_index: v_idx,
                        bindings,
                        body: expr_to_block(jv_var(6, vec![obj_vec]), meta.jv_rep.clone()),
                    });
                }
                Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(val_expr),
                        enum_id: mono_en.core_id,
                        arms,
                        default: None,
                    },
                    meta.jv_rep.clone(),
                    span,
                )
            }
            _ => return self.err("std::json::encode に対応していない型です", span),
        };
        Ok(expr_to_block(out_expr, meta.jv_rep.clone()))
    }

    fn build_encode_vec_loop(
        &mut self,
        vec_expr: Expr,
        elem_ty: &Ty,
        elem_rep: &PhysicalRep,
        meta: &JsonCoreMeta,
        span: Span,
    ) -> R<Expr> {
        let elem_enc = self.ensure_json_encoder_fn(elem_ty, elem_rep, span)?;
        let jv_vec_rep = PhysicalRep::Vec(Box::new(meta.jv_rep.clone()));
        let src_rep = vec_expr.rep.clone();

        let src_id = self.fresh_core_local();
        let out_id = self.fresh_core_local();
        let len_id = self.fresh_core_local();
        let idx_id = self.fresh_core_local();

        let elem_get = ir_vec_get(
            ir_local(src_id, src_rep.clone(), span),
            ir_local(idx_id, i64_rep(), span),
            elem_rep.clone(),
            span,
        );
        let elem_jv = Expr::new(
            ExprKind::CallDirect {
                callee: elem_enc,
                args: vec![elem_get],
            },
            meta.jv_rep.clone(),
            span,
        );
        let stmts = vec![
            ir_let(src_id, "$j_xs", false, src_rep.clone(), vec_expr, span),
            ir_let(
                out_id,
                "$j_out",
                true,
                jv_vec_rep.clone(),
                Expr::new(
                    ExprKind::VecLit {
                        elem_rep: meta.jv_rep.clone(),
                        elems: Vec::new(),
                    },
                    jv_vec_rep.clone(),
                    span,
                ),
                span,
            ),
            ir_let(
                len_id,
                "$j_len",
                false,
                i64_rep(),
                ir_vec_len(ir_local(src_id, src_rep, span), span),
                span,
            ),
            ir_let(idx_id, "$j_i", true, i64_rep(), ir_int(0, span), span),
            Stmt::While {
                cond: ir_lt(
                    ir_local(idx_id, i64_rep(), span),
                    ir_local(len_id, i64_rep(), span),
                    span,
                ),
                body: Block {
                    stmts: vec![
                        ir_assign(
                            out_id,
                            ir_vec_push(
                                ir_local(out_id, jv_vec_rep.clone(), span),
                                elem_jv,
                                jv_vec_rep.clone(),
                                span,
                            ),
                            span,
                        ),
                        ir_assign(idx_id, ir_add1(idx_id, span), span),
                    ],
                    tail: None,
                    rep: PhysicalRep::Unit,
                },
                span,
            },
        ];
        let tail = Expr::new(
            ExprKind::EnumLit {
                enum_id: meta.jv_core_id,
                variant_index: 5,
                fields: vec![ir_local(out_id, jv_vec_rep, span)],
            },
            meta.jv_rep.clone(),
            span,
        );
        Ok(Expr::new(
            ExprKind::Block(Block {
                stmts,
                tail: Some(Box::new(tail)),
                rep: meta.jv_rep.clone(),
            }),
            meta.jv_rep.clone(),
            span,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_encode_map_loop(
        &mut self,
        entries_expr: Expr,
        k_ty: &Ty,
        k_rep: &PhysicalRep,
        v_ty: &Ty,
        v_rep: &PhysicalRep,
        kv_struct_id: StructId,
        kv_rep: &PhysicalRep,
        meta: &JsonCoreMeta,
        span: Span,
    ) -> R<Expr> {
        let v_enc = self.ensure_json_encoder_fn(v_ty, v_rep, span)?;
        let is_str_key = *k_ty.unrefine() == Ty::Str;
        let k_enc_opt = if is_str_key {
            None
        } else {
            Some(self.ensure_json_encoder_fn(k_ty, k_rep, span)?)
        };

        let elem_out_rep = if is_str_key {
            meta.pair_rep.clone()
        } else {
            meta.jv_rep.clone()
        };
        let out_vec_rep = PhysicalRep::Vec(Box::new(elem_out_rep.clone()));
        let entries_rep = entries_expr.rep.clone();

        let src_id = self.fresh_core_local();
        let out_id = self.fresh_core_local();
        let len_id = self.fresh_core_local();
        let idx_id = self.fresh_core_local();
        let cur_kv_id = self.fresh_core_local();

        let k_get = ir_field(
            ir_local(cur_kv_id, kv_rep.clone(), span),
            kv_struct_id,
            0,
            k_rep.clone(),
            span,
        );
        let v_get = ir_field(
            ir_local(cur_kv_id, kv_rep.clone(), span),
            kv_struct_id,
            1,
            v_rep.clone(),
            span,
        );
        let v_jv = Expr::new(
            ExprKind::CallDirect {
                callee: v_enc,
                args: vec![v_get],
            },
            meta.jv_rep.clone(),
            span,
        );
        let pushed_item = if let Some(k_enc) = k_enc_opt {
            let k_jv = Expr::new(
                ExprKind::CallDirect {
                    callee: k_enc,
                    args: vec![k_get],
                },
                meta.jv_rep.clone(),
                span,
            );
            let pair_arr = Expr::new(
                ExprKind::VecLit {
                    elem_rep: meta.jv_rep.clone(),
                    elems: vec![k_jv, v_jv],
                },
                PhysicalRep::Vec(Box::new(meta.jv_rep.clone())),
                span,
            );
            Expr::new(
                ExprKind::EnumLit {
                    enum_id: meta.jv_core_id,
                    variant_index: 5,
                    fields: vec![pair_arr],
                },
                meta.jv_rep.clone(),
                span,
            )
        } else {
            Expr::new(
                ExprKind::StructLit {
                    struct_id: meta.pair_core_id,
                    fields: vec![k_get, v_jv],
                },
                meta.pair_rep.clone(),
                span,
            )
        };

        let stmts = vec![
            ir_let(
                src_id,
                "$jm_es",
                false,
                entries_rep.clone(),
                entries_expr,
                span,
            ),
            ir_let(
                out_id,
                "$jm_out",
                true,
                out_vec_rep.clone(),
                Expr::new(
                    ExprKind::VecLit {
                        elem_rep: elem_out_rep,
                        elems: Vec::new(),
                    },
                    out_vec_rep.clone(),
                    span,
                ),
                span,
            ),
            ir_let(
                len_id,
                "$jm_len",
                false,
                i64_rep(),
                ir_vec_len(ir_local(src_id, entries_rep.clone(), span), span),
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
                    stmts: vec![
                        ir_let(
                            cur_kv_id,
                            "$jm_kv",
                            false,
                            kv_rep.clone(),
                            ir_vec_get(
                                ir_local(src_id, entries_rep, span),
                                ir_local(idx_id, i64_rep(), span),
                                kv_rep.clone(),
                                span,
                            ),
                            span,
                        ),
                        ir_assign(
                            out_id,
                            ir_vec_push(
                                ir_local(out_id, out_vec_rep.clone(), span),
                                pushed_item,
                                out_vec_rep.clone(),
                                span,
                            ),
                            span,
                        ),
                        ir_assign(idx_id, ir_add1(idx_id, span), span),
                    ],
                    tail: None,
                    rep: PhysicalRep::Unit,
                },
                span,
            },
        ];
        let variant_idx = if is_str_key { 6 } else { 5 };
        let tail = Expr::new(
            ExprKind::EnumLit {
                enum_id: meta.jv_core_id,
                variant_index: variant_idx,
                fields: vec![ir_local(out_id, out_vec_rep, span)],
            },
            meta.jv_rep.clone(),
            span,
        );
        Ok(Expr::new(
            ExprKind::Block(Block {
                stmts,
                tail: Some(Box::new(tail)),
                rep: meta.jv_rep.clone(),
            }),
            meta.jv_rep.clone(),
            span,
        ))
    }
}

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_json_to_value(
        &mut self,
        target_hty: &HirType,
        arg_expr: &HirExpr,
        span: Span,
    ) -> R<CheckedExpr> {
        let target_ty = self.resolve_local_type(target_hty)?;
        self.g.validate_json_serializable_ty(&target_ty, span)?;
        let target_rep = self.g.physical_rep_of_ty(&target_ty, &self.facts)?;
        let c_val = self.check_expr(arg_expr, Some(&target_ty))?;
        let val_core = self.coerce_to(c_val, &target_ty, &target_rep, arg_expr.span)?;
        let meta = self.g.json_core_meta(span)?;
        let enc_fn = self
            .g
            .ensure_json_encoder_fn(&target_ty, &target_rep, span)?;
        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::CallDirect {
                    callee: enc_fn,
                    args: vec![val_core],
                },
                meta.jv_rep,
                span,
            ),
            ty: Ty::Enum(meta.jv_hir_id, Vec::new()),
            sym: self.g.fresh_opaque(),
        })
    }
}
