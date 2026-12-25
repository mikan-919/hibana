//! 細分化型の部分型検証、`IntRep` / `OverflowMode` 選定、物理表現キャスト、実行時 `refine<T>(v)` 展開。

use crate::decl::GlobalCtx;
use crate::smt::SymTerm;
use crate::ty::{Ty, collect_type_facts};
use hibana_core::{
    Block, CmpOp, Expr, ExprKind, IntBinOp, IntRep, Lit, LocalId, OverflowMode, Param, PhysicalRep,
    Stmt,
};
use hibana_span::{Error, R, Span};

impl<'a> GlobalCtx<'a> {
    /// `actual` 型（記号値 `actual_sym`）が `expected` 型の部分型（基底型互換＋細分化条件成立）かを検証する。
    pub fn verify_subtype(
        &mut self,
        facts: &[SymTerm],
        actual: &Ty,
        actual_sym: &SymTerm,
        expected: &Ty,
        span: Span,
    ) -> R<()> {
        if *actual == Ty::Never {
            return Ok(());
        }
        self.verify_base_compatible(actual.unrefine(), expected.unrefine(), span)?;

        // `Vec<T>` の共変要素細分化検査
        if let (Ty::Vec(a_elem), Ty::Vec(e_elem)) = (actual.unrefine(), expected.unrefine()) {
            let elem_sv = self.fresh_sym_var();
            let elem_st = if *a_elem.unrefine() == Ty::Float {
                SymTerm::FloatVar(elem_sv)
            } else {
                SymTerm::Var(elem_sv)
            };
            let mut elem_facts = facts.to_vec();
            collect_type_facts(a_elem, &elem_st, &mut elem_facts);
            self.prove_ty_predicates(&elem_facts, &elem_st, e_elem, span)?;
        }

        // `Ref<T>` の厳密不変性（Invariance）検査：`a_elem <: e_elem` かつ `e_elem <: a_elem` の双方向成立が必須！
        // （共変を許すと `Ref<Pos>` を `Ref<int>` として受け取り `-1` を書き込める不健全性が生じるため）
        if let (Ty::Ref(a_elem), Ty::Ref(e_elem)) = (actual.unrefine(), expected.unrefine()) {
            let sv1 = self.fresh_sym_var();
            let st1 = if *a_elem.unrefine() == Ty::Float {
                SymTerm::FloatVar(sv1)
            } else {
                SymTerm::Var(sv1)
            };
            self.verify_subtype(facts, a_elem, &st1, e_elem, span)
                .map_err(|_| {
                    let ename = expected.display_name(&self.struct_names, &self.enum_names);
                    let aname = actual.display_name(&self.struct_names, &self.enum_names);
                    Error::new(format!(
                    "Ref<T> は型 T に関して不変（invariant）です: {ename} が必要ですが {aname} です"
                ))
                .at(span)
                .with_sources(&self.hir.sources)
                })?;
            let sv2 = self.fresh_sym_var();
            let st2 = if *e_elem.unrefine() == Ty::Float {
                SymTerm::FloatVar(sv2)
            } else {
                SymTerm::Var(sv2)
            };
            self.verify_subtype(facts, e_elem, &st2, a_elem, span)
                .map_err(|_| {
                    let ename = expected.display_name(&self.struct_names, &self.enum_names);
                    let aname = actual.display_name(&self.struct_names, &self.enum_names);
                    Error::new(format!(
                    "Ref<T> は型 T に関して不変（invariant）です: {ename} が必要ですが {aname} です"
                ))
                .at(span)
                .with_sources(&self.hir.sources)
                })?;
        }

        let mut local_facts = facts.to_vec();
        collect_type_facts(actual, actual_sym, &mut local_facts);
        self.prove_ty_predicates(&local_facts, actual_sym, expected, span)
    }

    pub fn verify_base_compatible(&self, a: &Ty, e: &Ty, span: Span) -> R<()> {
        let ok = match (a, e) {
            (Ty::Never, _) => true,
            (Ty::Unit, Ty::Unit)
            | (Ty::Bool, Ty::Bool)
            | (Ty::Int, Ty::Int)
            | (Ty::Float, Ty::Float)
            | (Ty::Str, Ty::Str) => true,
            (Ty::Param(p1), Ty::Param(p2)) => p1 == p2,
            (Ty::Vec(x), Ty::Vec(y)) | (Ty::Ref(x), Ty::Ref(y)) => {
                self.verify_base_compatible(x.unrefine(), y.unrefine(), span)?;
                true
            }
            (Ty::Struct(s1, a1), Ty::Struct(s2, a2)) => {
                if s1 != s2 || a1.len() != a2.len() {
                    false
                } else {
                    for (x, y) in a1.iter().zip(a2) {
                        self.verify_base_compatible(x.unrefine(), y.unrefine(), span)?;
                    }
                    true
                }
            }
            (Ty::Enum(e1, a1), Ty::Enum(e2, a2)) => {
                if e1 != e2 || a1.len() != a2.len() {
                    false
                } else {
                    for (x, y) in a1.iter().zip(a2) {
                        self.verify_base_compatible(x.unrefine(), y.unrefine(), span)?;
                    }
                    true
                }
            }
            (
                Ty::Fn {
                    params: p1,
                    ret: r1,
                    effects: ef1,
                    ..
                },
                Ty::Fn {
                    params: p2,
                    ret: r2,
                    effects: ef2,
                    ..
                },
            ) => {
                if p1.len() != p2.len() || !ef1.is_subset(ef2) {
                    false
                } else {
                    for (x, y) in p1.iter().zip(p2) {
                        self.verify_base_compatible(y.unrefine(), x.unrefine(), span)?;
                    }
                    self.verify_base_compatible(r1.unrefine(), r2.unrefine(), span)?;
                    true
                }
            }
            _ => false,
        };
        if !ok {
            let expected_name = e.display_name(&self.struct_names, &self.enum_names);
            let actual_name = a.display_name(&self.struct_names, &self.enum_names);
            return Err(Error::new(format!(
                "型が一致しません: {expected_name} が必要ですが {actual_name} です"
            ))
            .at(span)
            .with_sources(&self.hir.sources));
        }
        Ok(())
    }

    pub fn prove_ty_predicates(
        &mut self,
        facts: &[SymTerm],
        actual_sym: &SymTerm,
        expected: &Ty,
        span: Span,
    ) -> R<()> {
        if let Ty::Refine { base, binder, pred } = expected {
            self.prove_ty_predicates(facts, actual_sym, base, span)?;
            let goal = pred.subst(*binder, actual_sym);
            if !self.prover.prove(facts, &goal) {
                return Err(Error::new("細分化型の条件を証明できません")
                    .at(span)
                    .with_sources(&self.hir.sources));
            }
        }
        Ok(())
    }

    /// 整数演算結果の記号項 `res_sym` から `(IntRep, OverflowMode)` を 1 パス優先で選ぶ。
    pub fn select_int_rep_and_mode(
        &mut self,
        facts: &[SymTerm],
        res_sym: &SymTerm,
    ) -> (IntRep, OverflowMode) {
        self.prover.select_int_rep_and_mode(facts, res_sym)
    }

    /// 記号条件式 `SymTerm`（`target_var` を `val_local` に束縛したもの）を実行時に評価する Core IR の `bool` 式へ変換する（`refine<T>(v)` 用）。
    pub fn build_runtime_pred_expr(
        &self,
        pred: &SymTerm,
        binder: crate::smt::SymVar,
        val_local: LocalId,
        val_rep: &PhysicalRep,
        sym_to_local: &std::collections::HashMap<crate::smt::SymVar, (LocalId, PhysicalRep)>,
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
                match (&la.rep, &lb.rep) {
                    (PhysicalRep::Int(ra), PhysicalRep::Int(rb)) => {
                        let common = (*ra).max(*rb);
                        let ca = cast_expr_rep(la, &PhysicalRep::Int(common), span);
                        let cb = cast_expr_rep(lb, &PhysicalRep::Int(common), span);
                        Ok(Expr::new(
                            ExprKind::IntCmp {
                                op: *op,
                                lhs: Box::new(ca),
                                rhs: Box::new(cb),
                                operand_rep: common,
                            },
                            PhysicalRep::Bool,
                            span,
                        ))
                    }
                    (PhysicalRep::Float64, PhysicalRep::Float64) => Ok(Expr::new(
                        ExprKind::FloatCmp {
                            op: *op,
                            lhs: Box::new(la),
                            rhs: Box::new(lb),
                        },
                        PhysicalRep::Bool,
                        span,
                    )),
                    (PhysicalRep::Bool, PhysicalRep::Bool)
                        if matches!(op, CmpOp::Eq | CmpOp::Ne) =>
                    {
                        Ok(Expr::new(
                            ExprKind::BoolEq {
                                eq: *op == CmpOp::Eq,
                                lhs: Box::new(la),
                                rhs: Box::new(lb),
                            },
                            PhysicalRep::Bool,
                            span,
                        ))
                    }
                    _ => self.err("refine<T> の条件を実行時検査に変換できません", span),
                }
            }
            _ => self.err("refine<T> の条件を実行時検査に変換できません", span),
        }
    }

    fn build_runtime_term_expr(
        &self,
        term: &SymTerm,
        binder: crate::smt::SymVar,
        val_local: LocalId,
        val_rep: &PhysicalRep,
        sym_to_local: &std::collections::HashMap<crate::smt::SymVar, (LocalId, PhysicalRep)>,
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
                    _ => return self.err("refine<T> 内の len 対象が不正です", span),
                };
                Ok(Expr::new(kind, PhysicalRep::Int(IntRep::Int64), span))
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
                let la = cast_expr_rep(
                    self.build_runtime_term_expr(
                        a,
                        binder,
                        val_local,
                        val_rep,
                        sym_to_local,
                        span,
                    )?,
                    &PhysicalRep::Int(IntRep::Int64),
                    span,
                );
                let lb = cast_expr_rep(
                    self.build_runtime_term_expr(
                        b,
                        binder,
                        val_local,
                        val_rep,
                        sym_to_local,
                        span,
                    )?,
                    &PhysicalRep::Int(IntRep::Int64),
                    span,
                );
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
    /// 複合型（異なる単相化 `EnumId` / `StructId` / `Vec` 要素幅を含む）の物理表現を `target_rep` へ変換する。
    pub fn coerce_expr_rep(&mut self, expr: Expr, target_rep: &PhysicalRep, span: Span) -> Expr {
        if expr.rep == PhysicalRep::Never || &expr.rep == target_rep {
            return expr;
        }
        match (&expr.rep.clone(), target_rep) {
            (PhysicalRep::Int(_), PhysicalRep::Int(_)) => cast_expr_rep(expr, target_rep, span),
            (PhysicalRep::Vec(fe), PhysicalRep::Vec(te)) => {
                if let ExprKind::VecLit { elems, .. } = expr.kind {
                    let casted = elems
                        .into_iter()
                        .map(|e| self.coerce_expr_rep(e, te, span))
                        .collect();
                    return Expr::new(
                        ExprKind::VecLit {
                            elem_rep: (**te).clone(),
                            elems: casted,
                        },
                        target_rep.clone(),
                        span,
                    );
                }
                let src_id = self.fresh_core_local();
                let out_id = self.fresh_core_local();
                let idx_id = self.fresh_core_local();
                let src_rep = PhysicalRep::Vec(fe.clone());
                let i64_rep = PhysicalRep::Int(IntRep::Int64);
                let elem_get = Expr::new(
                    ExprKind::VecGet {
                        vec: Box::new(Expr::new(ExprKind::Local(src_id), src_rep.clone(), span)),
                        index: Box::new(Expr::new(ExprKind::Local(idx_id), i64_rep.clone(), span)),
                    },
                    (**fe).clone(),
                    span,
                );
                let elem_cast = self.coerce_expr_rep(elem_get, te, span);
                let pushed = Expr::new(
                    ExprKind::VecPush {
                        vec: Box::new(Expr::new(ExprKind::Local(out_id), target_rep.clone(), span)),
                        elem: Box::new(elem_cast),
                    },
                    target_rep.clone(),
                    span,
                );
                let next_i = Expr::new(
                    ExprKind::IntBin {
                        op: IntBinOp::Add,
                        lhs: Box::new(Expr::new(ExprKind::Local(idx_id), i64_rep.clone(), span)),
                        rhs: Box::new(Expr::new(ExprKind::Lit(Lit::Int(1)), i64_rep.clone(), span)),
                        operand_rep: IntRep::Int64,
                        mode: OverflowMode::ProvenInBounds,
                    },
                    i64_rep.clone(),
                    span,
                );
                let cond = Expr::new(
                    ExprKind::IntCmp {
                        op: CmpOp::Lt,
                        lhs: Box::new(Expr::new(ExprKind::Local(idx_id), i64_rep.clone(), span)),
                        rhs: Box::new(Expr::new(
                            ExprKind::VecLen(Box::new(Expr::new(
                                ExprKind::Local(src_id),
                                src_rep.clone(),
                                span,
                            ))),
                            i64_rep.clone(),
                            span,
                        )),
                        operand_rep: IntRep::Int64,
                    },
                    PhysicalRep::Bool,
                    span,
                );
                Expr::new(
                    ExprKind::Block(Block {
                        stmts: vec![
                            Stmt::Let {
                                id: src_id,
                                name: "$vsrc".into(),
                                mutable: false,
                                rep: src_rep,
                                init: expr,
                                span,
                            },
                            Stmt::Let {
                                id: out_id,
                                name: "$vdst".into(),
                                mutable: true,
                                rep: target_rep.clone(),
                                init: Expr::new(
                                    ExprKind::VecLit {
                                        elem_rep: (**te).clone(),
                                        elems: Vec::new(),
                                    },
                                    target_rep.clone(),
                                    span,
                                ),
                                span,
                            },
                            Stmt::Let {
                                id: idx_id,
                                name: "$vi".into(),
                                mutable: true,
                                rep: i64_rep,
                                init: Expr::new(
                                    ExprKind::Lit(Lit::Int(0)),
                                    PhysicalRep::Int(IntRep::Int64),
                                    span,
                                ),
                                span,
                            },
                            Stmt::While {
                                cond,
                                body: Block {
                                    stmts: vec![
                                        Stmt::Assign {
                                            target: out_id,
                                            value: pushed,
                                            span,
                                        },
                                        Stmt::Assign {
                                            target: idx_id,
                                            value: next_i,
                                            span,
                                        },
                                    ],
                                    tail: None,
                                    rep: PhysicalRep::Unit,
                                },
                                span,
                            },
                        ],
                        tail: Some(Box::new(Expr::new(
                            ExprKind::Local(out_id),
                            target_rep.clone(),
                            span,
                        ))),
                        rep: target_rep.clone(),
                    }),
                    target_rep.clone(),
                    span,
                )
            }
            (PhysicalRep::Struct(fsid), PhysicalRep::Struct(tsid)) => {
                let Some(fdef) = self.core_structs.iter().find(|s| s.id == *fsid).cloned() else {
                    return expr;
                };
                let Some(tdef) = self.core_structs.iter().find(|s| s.id == *tsid).cloned() else {
                    return expr;
                };
                if let ExprKind::StructLit { fields, .. } = expr.kind {
                    let casted = fields
                        .into_iter()
                        .zip(&tdef.fields)
                        .map(|(f, (_, trep))| self.coerce_expr_rep(f, trep, span))
                        .collect();
                    return Expr::new(
                        ExprKind::StructLit {
                            struct_id: *tsid,
                            fields: casted,
                        },
                        target_rep.clone(),
                        span,
                    );
                }
                let tmp = self.fresh_core_local();
                let mut fields = Vec::with_capacity(tdef.fields.len());
                for (i, ((_, frep), (_, trep))) in fdef.fields.iter().zip(&tdef.fields).enumerate()
                {
                    let fg = Expr::new(
                        ExprKind::FieldGet {
                            base: Box::new(Expr::new(
                                ExprKind::Local(tmp),
                                PhysicalRep::Struct(*fsid),
                                span,
                            )),
                            struct_id: *fsid,
                            field_index: i,
                        },
                        frep.clone(),
                        span,
                    );
                    fields.push(self.coerce_expr_rep(fg, trep, span));
                }
                Expr::new(
                    ExprKind::Block(Block {
                        stmts: vec![Stmt::Let {
                            id: tmp,
                            name: "$scast".into(),
                            mutable: false,
                            rep: PhysicalRep::Struct(*fsid),
                            init: expr,
                            span,
                        }],
                        tail: Some(Box::new(Expr::new(
                            ExprKind::StructLit {
                                struct_id: *tsid,
                                fields,
                            },
                            target_rep.clone(),
                            span,
                        ))),
                        rep: target_rep.clone(),
                    }),
                    target_rep.clone(),
                    span,
                )
            }
            (PhysicalRep::Enum(feid), PhysicalRep::Enum(teid)) => {
                let Some(fdef) = self.core_enums.iter().find(|e| e.id == *feid).cloned() else {
                    return expr;
                };
                let Some(tdef) = self.core_enums.iter().find(|e| e.id == *teid).cloned() else {
                    return expr;
                };
                if let ExprKind::EnumLit {
                    variant_index,
                    fields,
                    ..
                } = expr.kind
                {
                    let tv = &tdef.variants[variant_index];
                    let casted = fields
                        .into_iter()
                        .zip(&tv.fields)
                        .map(|(f, trep)| self.coerce_expr_rep(f, trep, span))
                        .collect();
                    return Expr::new(
                        ExprKind::EnumLit {
                            enum_id: *teid,
                            variant_index,
                            fields: casted,
                        },
                        target_rep.clone(),
                        span,
                    );
                }
                let mut arms = Vec::with_capacity(fdef.variants.len());
                for (vidx, (fv, tv)) in fdef.variants.iter().zip(&tdef.variants).enumerate() {
                    let mut bindings = Vec::with_capacity(fv.fields.len());
                    let mut rebuilt = Vec::with_capacity(tv.fields.len());
                    for (frep, trep) in fv.fields.iter().zip(&tv.fields) {
                        let bid = self.fresh_core_local();
                        bindings.push((Some(bid), frep.clone()));
                        let loc = Expr::new(ExprKind::Local(bid), frep.clone(), span);
                        rebuilt.push(self.coerce_expr_rep(loc, trep, span));
                    }
                    arms.push(hibana_core::TagArm {
                        variant_index: vidx,
                        bindings,
                        body: Block {
                            stmts: Vec::new(),
                            tail: Some(Box::new(Expr::new(
                                ExprKind::EnumLit {
                                    enum_id: *teid,
                                    variant_index: vidx,
                                    fields: rebuilt,
                                },
                                target_rep.clone(),
                                span,
                            ))),
                            rep: target_rep.clone(),
                        },
                    });
                }
                Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(expr),
                        enum_id: *feid,
                        arms,
                        default: None,
                    },
                    target_rep.clone(),
                    span,
                )
            }
            (
                PhysicalRep::Fn {
                    params: fp,
                    ret: fr,
                    ..
                },
                PhysicalRep::Fn {
                    params: tp,
                    ret: tr,
                    takes_ctx: tc,
                },
            ) if fp.len() == tp.len() => {
                let src_rep = expr.rep.clone();
                let fn_cap = self.fresh_core_local();
                let mut params = Vec::with_capacity(tp.len());
                let mut args = Vec::with_capacity(tp.len());
                for (i, (f_prep, t_prep)) in fp.iter().zip(tp).enumerate() {
                    let pid = self.fresh_core_local();
                    params.push(Param {
                        id: pid,
                        name: format!("$fp{i}"),
                        rep: t_prep.clone(),
                    });
                    let arg_loc = Expr::new(ExprKind::Local(pid), t_prep.clone(), span);
                    args.push(self.coerce_expr_rep(arg_loc, f_prep, span));
                }
                let call = Expr::new(
                    ExprKind::CallIndirect {
                        callee: Box::new(Expr::new(ExprKind::Local(fn_cap), src_rep.clone(), span)),
                        args,
                    },
                    (**fr).clone(),
                    span,
                );
                let coerced_ret = self.coerce_expr_rep(call, tr, span);
                Expr::new(
                    ExprKind::Closure {
                        captures: vec![(fn_cap, "$fwrap".into(), src_rep, expr)],
                        params,
                        ret: (**tr).clone(),
                        takes_ctx: *tc,
                        body: Block {
                            stmts: Vec::new(),
                            tail: Some(Box::new(coerced_ret)),
                            rep: (**tr).clone(),
                        },
                    },
                    target_rep.clone(),
                    span,
                )
            }
            _ => cast_expr_rep(expr, target_rep, span),
        }
    }

    pub fn coerce_block_rep(
        &mut self,
        mut block: Block,
        target_rep: &PhysicalRep,
        span: Span,
    ) -> Block {
        if block.rep == PhysicalRep::Never || &block.rep == target_rep {
            return block;
        }
        if let Some(tail) = block.tail.take() {
            block.tail = Some(Box::new(self.coerce_expr_rep(*tail, target_rep, span)));
        }
        block.rep = target_rep.clone();
        block
    }
}

/// 式の物理表現を `target_rep` へ変換する（整数表現幅の拡縮や空配列リテラルの要素表現確定を含む）。
pub fn cast_expr_rep(expr: Expr, target_rep: &PhysicalRep, span: Span) -> Expr {
    if expr.rep == PhysicalRep::Never || &expr.rep == target_rep {
        return expr;
    }
    if let (PhysicalRep::Int(from), PhysicalRep::Int(to)) = (&expr.rep, target_rep) {
        if let ExprKind::Lit(Lit::Int(n)) = expr.kind
            && to.contains(n)
        {
            return Expr::new(ExprKind::Lit(Lit::Int(n)), PhysicalRep::Int(*to), expr.span);
        }
        return Expr::new(
            ExprKind::IntCast {
                from: *from,
                to: *to,
                mode: OverflowMode::ProvenInBounds,
                expr: Box::new(expr),
            },
            PhysicalRep::Int(*to),
            span,
        );
    }
    if let (PhysicalRep::Vec(from_elem), PhysicalRep::Vec(to_elem)) = (&expr.rep, target_rep)
        && from_elem != to_elem
        && let ExprKind::VecLit { elems, .. } = expr.kind
    {
        let casted_elems = elems
            .into_iter()
            .map(|e| cast_expr_rep(e, to_elem, span))
            .collect();
        return Expr::new(
            ExprKind::VecLit {
                elem_rep: (**to_elem).clone(),
                elems: casted_elems,
            },
            target_rep.clone(),
            expr.span,
        );
    }
    expr
}

pub fn cast_block_rep(mut block: Block, target_rep: &PhysicalRep, span: Span) -> Block {
    if block.rep == PhysicalRep::Never || &block.rep == target_rep {
        return block;
    }
    if let Some(tail) = block.tail.take() {
        block.tail = Some(Box::new(cast_expr_rep(*tail, target_rep, span)));
    }
    block.rep = target_rep.clone();
    block
}

pub fn expr_to_block(expr: Expr, rep: PhysicalRep) -> Block {
    if let ExprKind::Block(b) = expr.kind {
        return cast_block_rep(b, &rep, expr.span);
    }
    let sp = expr.span;
    Block {
        stmts: Vec::new(),
        tail: Some(Box::new(cast_expr_rep(expr, &rep, sp))),
        rep,
    }
}

pub fn stmt_diverges(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Return { .. } => true,
        Stmt::Expr(e) => e.rep == PhysicalRep::Never,
        Stmt::Let { init, .. } | Stmt::Assign { value: init, .. } => init.rep == PhysicalRep::Never,
        Stmt::While { .. } => false,
    }
}
