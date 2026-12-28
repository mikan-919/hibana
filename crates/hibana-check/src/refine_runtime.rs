//! 細分化型述語 `SymTerm` の実行時検査式（`refine<T>(v)` / `std::json::decode<T>` / `extern` 境界）への展開。

use crate::decl::GlobalCtx;
use crate::refine::{cast_expr_rep, expr_to_block};
use crate::smt::{SymTerm, SymVar};
use crate::ty::join_int_rep;
use hibana_core::{
    CmpOp, EnumId, Expr, ExprKind, FloatBinOp, IntBinOp, IntRep, Lit, LocalId, OverflowMode,
    PhysicalRep, TagArm,
};
use hibana_span::{Error, R, Span};
use std::collections::HashMap;

impl<'a> GlobalCtx<'a> {
    /// 記号条件式 `SymTerm`（`binder` を `val_local` に束縛したもの）を実行時 `bool` 式へ変換する。
    pub fn build_runtime_pred_expr(
        &mut self,
        pred: &SymTerm,
        binder: SymVar,
        val_local: LocalId,
        val_rep: &PhysicalRep,
        sym_to_local: &HashMap<SymVar, (LocalId, PhysicalRep)>,
        span: Span,
    ) -> R<Expr> {
        match pred {
            SymTerm::Bool(b) => Ok(Expr::new(
                ExprKind::Lit(Lit::Bool(*b)),
                PhysicalRep::Bool,
                span,
            )),
            SymTerm::Not(x) => {
                let inner = self.build_runtime_pred_expr(
                    x,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                Ok(Expr::new(
                    ExprKind::Not(Box::new(inner)),
                    PhysicalRep::Bool,
                    span,
                ))
            }
            SymTerm::And(a, b) => {
                let la = self.build_runtime_pred_expr(
                    a,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                let lb = self.build_runtime_pred_expr(
                    b,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                Ok(Expr::new(
                    ExprKind::And(Box::new(la), Box::new(lb)),
                    PhysicalRep::Bool,
                    span,
                ))
            }
            SymTerm::Or(a, b) => {
                let la = self.build_runtime_pred_expr(
                    a,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                let lb = self.build_runtime_pred_expr(
                    b,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                Ok(Expr::new(
                    ExprKind::Or(Box::new(la), Box::new(lb)),
                    PhysicalRep::Bool,
                    span,
                ))
            }
            SymTerm::Cmp(op, a, b) => {
                if matches!(op, CmpOp::Eq | CmpOp::Ne)
                    && let Some(fast) = self.try_build_fast_variant_tag_cmp(
                        *op == CmpOp::Eq,
                        a,
                        b,
                        binder,
                        val_local,
                        val_rep,
                        sym_to_local,
                        span,
                    )?
                {
                    return Ok(fast);
                }

                let mut enum_guards = Vec::new();
                self.collect_enum_field_guards(
                    a,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                    &mut enum_guards,
                )?;
                self.collect_enum_field_guards(
                    b,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                    &mut enum_guards,
                )?;

                let la = self.build_runtime_term_expr(
                    a,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                let lb = self.build_runtime_term_expr(
                    b,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                let cmp_expr = match (&la.rep, &lb.rep) {
                    (PhysicalRep::Int(ra), PhysicalRep::Int(rb)) => {
                        let common = (*ra).max(*rb);
                        let ca = cast_expr_rep(la, &PhysicalRep::Int(common), span);
                        let cb = cast_expr_rep(lb, &PhysicalRep::Int(common), span);
                        Expr::new(
                            ExprKind::IntCmp {
                                op: *op,
                                lhs: Box::new(ca),
                                rhs: Box::new(cb),
                                operand_rep: common,
                            },
                            PhysicalRep::Bool,
                            span,
                        )
                    }
                    (PhysicalRep::Float64, PhysicalRep::Float64) => Expr::new(
                        ExprKind::FloatCmp {
                            op: *op,
                            lhs: Box::new(la),
                            rhs: Box::new(lb),
                        },
                        PhysicalRep::Bool,
                        span,
                    ),
                    (PhysicalRep::Bool, PhysicalRep::Bool)
                        if matches!(op, CmpOp::Eq | CmpOp::Ne) =>
                    {
                        Expr::new(
                            ExprKind::BoolEq {
                                eq: *op == CmpOp::Eq,
                                lhs: Box::new(la),
                                rhs: Box::new(lb),
                            },
                            PhysicalRep::Bool,
                            span,
                        )
                    }
                    (PhysicalRep::Str, PhysicalRep::Str) => Expr::new(
                        ExprKind::StrCmp {
                            op: *op,
                            lhs: Box::new(la),
                            rhs: Box::new(lb),
                        },
                        PhysicalRep::Bool,
                        span,
                    ),
                    _ => return self.err("refine<T> の条件を実行時検査に変換できません", span),
                };

                let mut guarded = cmp_expr;
                for g_expr in enum_guards.into_iter().rev() {
                    guarded = Expr::new(
                        ExprKind::And(Box::new(g_expr), Box::new(guarded)),
                        PhysicalRep::Bool,
                        span,
                    );
                }
                Ok(guarded)
            }
            _ => self.err("refine<T> の条件を実行時検査に変換できません", span),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn try_build_fast_variant_tag_cmp(
        &mut self,
        is_eq: bool,
        a: &SymTerm,
        b: &SymTerm,
        binder: SymVar,
        val_local: LocalId,
        val_rep: &PhysicalRep,
        sym_to_local: &HashMap<SymVar, (LocalId, PhysicalRep)>,
        span: Span,
    ) -> R<Option<Expr>> {
        let (inner, vname) = match (a, b) {
            (SymTerm::VariantTag(x), SymTerm::Str(s)) => (x.as_ref(), s.as_ref()),
            (SymTerm::Str(s), SymTerm::VariantTag(x)) => (x.as_ref(), s.as_ref()),
            _ => return Ok(None),
        };
        let scrut =
            self.build_runtime_term_expr(inner, binder, val_local, val_rep, sym_to_local, span)?;
        let PhysicalRep::Enum(core_eid) = scrut.rep else {
            return Ok(None);
        };
        let Some(edef) = self.core_enums.iter().find(|e| e.id == core_eid).cloned() else {
            return Ok(None);
        };
        let Some(hir_eid) = self.hir_enum_of_core_id(core_eid) else {
            return Ok(None);
        };
        let hen = self.enums_hir[&hir_eid];
        let Some(v_idx) = hen.variants.iter().position(|v| v.name == vname) else {
            return Ok(Some(Expr::new(
                ExprKind::Lit(Lit::Bool(!is_eq)),
                PhysicalRep::Bool,
                span,
            )));
        };
        let bindings = edef.variants[v_idx]
            .fields
            .iter()
            .map(|r| (None, r.clone()))
            .collect();
        let hit_expr = Expr::new(ExprKind::Lit(Lit::Bool(is_eq)), PhysicalRep::Bool, span);
        let miss_expr = Expr::new(ExprKind::Lit(Lit::Bool(!is_eq)), PhysicalRep::Bool, span);
        let default = if edef.variants.len() <= 1 {
            None
        } else {
            Some(expr_to_block(miss_expr, PhysicalRep::Bool))
        };
        Ok(Some(Expr::new(
            ExprKind::SwitchTag {
                scrutinee: Box::new(scrut),
                enum_id: core_eid,
                arms: vec![TagArm {
                    variant_index: v_idx,
                    bindings,
                    body: expr_to_block(hit_expr, PhysicalRep::Bool),
                }],
                default,
            },
            PhysicalRep::Bool,
            span,
        )))
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_enum_field_guards(
        &mut self,
        term: &SymTerm,
        binder: SymVar,
        val_local: LocalId,
        val_rep: &PhysicalRep,
        sym_to_local: &HashMap<SymVar, (LocalId, PhysicalRep)>,
        span: Span,
        out: &mut Vec<Expr>,
    ) -> R<()> {
        match term {
            SymTerm::Field(inner, fname) => {
                self.collect_enum_field_guards(
                    inner,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                    out,
                )?;
                let base_expr = self.build_runtime_term_expr(
                    inner,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                if let PhysicalRep::Enum(core_eid) = base_expr.rep
                    && let Some(guard) =
                        self.build_enum_has_field_guard(base_expr, core_eid, fname, span)?
                {
                    out.push(guard);
                }
            }
            SymTerm::Len(x) | SymTerm::VariantTag(x) | SymTerm::Neg(x) | SymTerm::Not(x) => {
                self.collect_enum_field_guards(
                    x,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                    out,
                )?;
            }
            SymTerm::Add(a, b)
            | SymTerm::Sub(a, b)
            | SymTerm::Mul(a, b)
            | SymTerm::Cmp(_, a, b)
            | SymTerm::And(a, b)
            | SymTerm::Or(a, b) => {
                self.collect_enum_field_guards(
                    a,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                    out,
                )?;
                self.collect_enum_field_guards(
                    b,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                    out,
                )?;
            }
            SymTerm::App(_, args) => {
                for a in args {
                    self.collect_enum_field_guards(
                        a,
                        binder,
                        val_local,
                        val_rep,
                        sym_to_local,
                        span,
                        out,
                    )?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn build_enum_has_field_guard(
        &self,
        base_expr: Expr,
        core_eid: EnumId,
        fname: &str,
        span: Span,
    ) -> R<Option<Expr>> {
        let Some(edef) = self.core_enums.iter().find(|e| e.id == core_eid) else {
            return Ok(None);
        };
        let Some(hir_eid) = self.hir_enum_of_core_id(core_eid) else {
            return Ok(None);
        };
        let hen = self.enums_hir[&hir_eid];
        let mut arms = Vec::new();
        for (v_idx, hv) in hen.variants.iter().enumerate() {
            if hv.fields.iter().any(|(n, _)| n == fname) {
                let bindings = edef.variants[v_idx]
                    .fields
                    .iter()
                    .map(|r| (None, r.clone()))
                    .collect();
                arms.push(TagArm {
                    variant_index: v_idx,
                    bindings,
                    body: expr_to_block(
                        Expr::new(ExprKind::Lit(Lit::Bool(true)), PhysicalRep::Bool, span),
                        PhysicalRep::Bool,
                    ),
                });
            }
        }
        if arms.len() == hen.variants.len() {
            return Ok(None);
        }
        Ok(Some(Expr::new(
            ExprKind::SwitchTag {
                scrutinee: Box::new(base_expr),
                enum_id: core_eid,
                arms,
                default: Some(expr_to_block(
                    Expr::new(ExprKind::Lit(Lit::Bool(false)), PhysicalRep::Bool, span),
                    PhysicalRep::Bool,
                )),
            },
            PhysicalRep::Bool,
            span,
        )))
    }

    pub(crate) fn build_runtime_term_expr(
        &mut self,
        term: &SymTerm,
        binder: SymVar,
        val_local: LocalId,
        val_rep: &PhysicalRep,
        sym_to_local: &HashMap<SymVar, (LocalId, PhysicalRep)>,
        span: Span,
    ) -> R<Expr> {
        match term {
            SymTerm::Int(n) => {
                let n64 = i64::try_from(*n).map_err(|_| {
                    Error::new("refine<T> の定数が 64 ビット範囲を超えています").at(span)
                })?;
                Ok(Expr::new(
                    ExprKind::Lit(Lit::Int(n64)),
                    PhysicalRep::Int(IntRep::Int64),
                    span,
                ))
            }
            SymTerm::FloatBits(bits) => Ok(Expr::new(
                ExprKind::Lit(Lit::Float(f64::from_bits(*bits))),
                PhysicalRep::Float64,
                span,
            )),
            SymTerm::Bool(b) => Ok(Expr::new(
                ExprKind::Lit(Lit::Bool(*b)),
                PhysicalRep::Bool,
                span,
            )),
            SymTerm::Str(s) => Ok(Expr::new(
                ExprKind::Lit(Lit::Str(s.to_string())),
                PhysicalRep::Str,
                span,
            )),
            SymTerm::Var(v) | SymTerm::FloatVar(v) if *v == binder => {
                Ok(Expr::new(ExprKind::Local(val_local), val_rep.clone(), span))
            }
            SymTerm::Var(v) | SymTerm::FloatVar(v) => {
                let Some((lid, lrep)) = sym_to_local.get(v) else {
                    return self.err("refine<T> の条件内の外側変数を解決できません", span);
                };
                Ok(Expr::new(ExprKind::Local(*lid), lrep.clone(), span))
            }
            SymTerm::Len(inner) => {
                let x = self.build_runtime_term_expr(
                    inner,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                let kind = match &x.rep {
                    PhysicalRep::Str => ExprKind::StrLen(Box::new(x)),
                    PhysicalRep::Vec(_) => ExprKind::VecLen(Box::new(x)),
                    PhysicalRep::Struct(sid)
                        if self
                            .hir_struct_of_core_id(*sid)
                            .is_some_and(|hsid| self.is_len_collection_struct(hsid)) =>
                    {
                        let sid = *sid;
                        let Some(sdef) = self.core_structs.iter().find(|s| s.id == sid) else {
                            return self
                                .err("refine<T> 内のコレクション定義が見つかりません", span);
                        };
                        let vec_rep = sdef.fields[0].1.clone();
                        ExprKind::VecLen(Box::new(Expr::new(
                            ExprKind::FieldGet {
                                base: Box::new(x),
                                struct_id: sid,
                                field_index: 0,
                            },
                            vec_rep,
                            span,
                        )))
                    }
                    _ => return self.err("refine<T> 内の len 対象が不正です", span),
                };
                Ok(Expr::new(kind, PhysicalRep::Int(IntRep::Int64), span))
            }
            SymTerm::VariantTag(inner) => {
                let x = self.build_runtime_term_expr(
                    inner,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                let PhysicalRep::Enum(core_eid) = x.rep else {
                    return self.err("refine<T> 内の .tag() 対象が列挙型ではありません", span);
                };
                let Some(edef) = self.core_enums.iter().find(|e| e.id == core_eid).cloned() else {
                    return self.err("refine<T> 内の列挙型定義が見つかりません", span);
                };
                let Some(hir_eid) = self.hir_enum_of_core_id(core_eid) else {
                    return self.err("refine<T> 内の列挙型定義が見つかりません", span);
                };
                let hen = self.enums_hir[&hir_eid];
                let mut arms = Vec::with_capacity(edef.variants.len());
                for (v_idx, cv) in edef.variants.iter().enumerate() {
                    let bindings = cv.fields.iter().map(|r| (None, r.clone())).collect();
                    let s_expr = Expr::new(
                        ExprKind::Lit(Lit::Str(hen.variants[v_idx].name.clone())),
                        PhysicalRep::Str,
                        span,
                    );
                    arms.push(TagArm {
                        variant_index: v_idx,
                        bindings,
                        body: expr_to_block(s_expr, PhysicalRep::Str),
                    });
                }
                Ok(Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(x),
                        enum_id: core_eid,
                        arms,
                        default: None,
                    },
                    PhysicalRep::Str,
                    span,
                ))
            }
            SymTerm::Field(inner, fname) => {
                let x = self.build_runtime_term_expr(
                    inner,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                match x.rep {
                    PhysicalRep::Struct(sid) => {
                        let Some(sdef) = self.core_structs.iter().find(|s| s.id == sid) else {
                            return self.err("refine<T> 内の構造体定義が見つかりません", span);
                        };
                        let Some((f_idx, (_, f_rep))) = sdef
                            .fields
                            .iter()
                            .enumerate()
                            .find(|(_, (n, _))| n == fname)
                        else {
                            return self.err(
                                format!("refine<T> 内の構造体にフィールド {fname} がありません"),
                                span,
                            );
                        };
                        let f_rep = f_rep.clone();
                        Ok(Expr::new(
                            ExprKind::FieldGet {
                                base: Box::new(x),
                                struct_id: sid,
                                field_index: f_idx,
                            },
                            f_rep,
                            span,
                        ))
                    }
                    PhysicalRep::Enum(core_eid) => {
                        self.build_runtime_enum_field_expr(x, core_eid, fname, span)
                    }
                    _ => self.err(
                        "refine<T> 内のフィールド参照対象が構造体または列挙型ではありません",
                        span,
                    ),
                }
            }
            SymTerm::Neg(x) => {
                let inner = self.build_runtime_term_expr(
                    x,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                if inner.rep == PhysicalRep::Float64 {
                    return Ok(Expr::new(
                        ExprKind::FloatNeg(Box::new(inner)),
                        PhysicalRep::Float64,
                        span,
                    ));
                }
                let c = cast_expr_rep(inner, &PhysicalRep::Int(IntRep::Int64), span);
                Ok(Expr::new(
                    ExprKind::IntNeg {
                        expr: Box::new(c),
                        mode: OverflowMode::Checked64,
                    },
                    PhysicalRep::Int(IntRep::Int64),
                    span,
                ))
            }
            SymTerm::Add(a, b) | SymTerm::Sub(a, b) | SymTerm::Mul(a, b) => {
                let ra = self.build_runtime_term_expr(
                    a,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                let rb = self.build_runtime_term_expr(
                    b,
                    binder,
                    val_local,
                    val_rep,
                    sym_to_local,
                    span,
                )?;
                if ra.rep == PhysicalRep::Float64 || rb.rep == PhysicalRep::Float64 {
                    let fop = match term {
                        SymTerm::Add(..) => FloatBinOp::Add,
                        SymTerm::Sub(..) => FloatBinOp::Sub,
                        _ => FloatBinOp::Mul,
                    };
                    return Ok(Expr::new(
                        ExprKind::FloatBin {
                            op: fop,
                            lhs: Box::new(ra),
                            rhs: Box::new(rb),
                        },
                        PhysicalRep::Float64,
                        span,
                    ));
                }
                let la = cast_expr_rep(ra, &PhysicalRep::Int(IntRep::Int64), span);
                let lb = cast_expr_rep(rb, &PhysicalRep::Int(IntRep::Int64), span);
                let op = match term {
                    SymTerm::Add(..) => IntBinOp::Add,
                    SymTerm::Sub(..) => IntBinOp::Sub,
                    _ => IntBinOp::Mul,
                };
                Ok(Expr::new(
                    ExprKind::IntBin {
                        op,
                        lhs: Box::new(la),
                        rhs: Box::new(lb),
                        operand_rep: IntRep::Int64,
                        mode: OverflowMode::Checked64,
                    },
                    PhysicalRep::Int(IntRep::Int64),
                    span,
                ))
            }
            _ => self.err("refine<T> の条件項を実行時検査に変換できません", span),
        }
    }

    fn build_runtime_enum_field_expr(
        &mut self,
        scrut: Expr,
        core_eid: EnumId,
        fname: &str,
        span: Span,
    ) -> R<Expr> {
        let Some(edef) = self.core_enums.iter().find(|e| e.id == core_eid).cloned() else {
            return self.err("refine<T> 内の列挙型定義が見つかりません", span);
        };
        let Some(hir_eid) = self.hir_enum_of_core_id(core_eid) else {
            return self.err("refine<T> 内の列挙型定義が見つかりません", span);
        };
        let hen = self.enums_hir[&hir_eid];
        let mut hits: Vec<(usize, usize, PhysicalRep)> = Vec::new();
        for (v_idx, hv) in hen.variants.iter().enumerate() {
            if let Some(f_idx) = hv.fields.iter().position(|(n, _)| n == fname) {
                hits.push((v_idx, f_idx, edef.variants[v_idx].fields[f_idx].clone()));
            }
        }
        if hits.is_empty() {
            return self.err(
                format!(
                    "refine<T> 内の列挙型 {} にフィールド {fname} がありません",
                    hen.name
                ),
                span,
            );
        }
        let mut out_rep = hits[0].2.clone();
        for (_, _, r) in &hits[1..] {
            match (&out_rep, r) {
                (PhysicalRep::Int(a), PhysicalRep::Int(b)) => {
                    out_rep = PhysicalRep::Int(join_int_rep(*a, *b));
                }
                (a, b) if a == b => {}
                _ => {
                    return self.err(
                        format!(
                            "refine<T> 内で列挙型 {} の異なるバリアントにある同名フィールド '{fname}' の型が一致しません",
                            hen.name
                        ),
                        span,
                    );
                }
            }
        }
        let mut arms = Vec::with_capacity(hits.len());
        for (v_idx, f_idx, f_rep) in &hits {
            let bid = self.fresh_core_local();
            let bindings = edef.variants[*v_idx]
                .fields
                .iter()
                .enumerate()
                .map(|(i, r)| (if i == *f_idx { Some(bid) } else { None }, r.clone()))
                .collect();
            let val = cast_expr_rep(
                Expr::new(ExprKind::Local(bid), f_rep.clone(), span),
                &out_rep,
                span,
            );
            arms.push(TagArm {
                variant_index: *v_idx,
                bindings,
                body: expr_to_block(val, out_rep.clone()),
            });
        }
        let default = if arms.len() == edef.variants.len() {
            None
        } else {
            let trap = Expr::new(
                ExprKind::Panic(Box::new(Expr::new(
                    ExprKind::Lit(Lit::Str("到達不能な細分化フィールド参照".into())),
                    PhysicalRep::Str,
                    span,
                ))),
                PhysicalRep::Never,
                span,
            );
            Some(expr_to_block(trap, PhysicalRep::Never))
        };
        Ok(Expr::new(
            ExprKind::SwitchTag {
                scrutinee: Box::new(scrut),
                enum_id: core_eid,
                arms,
                default,
            },
            out_rep,
            span,
        ))
    }
}
