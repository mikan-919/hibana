//! ジェネリック関数呼び出し推論・単相化発火、`?` 早期リターン伝播、二項演算（`Eq` / Z3 ゼロ除算・オーバーフロー証明）。

use crate::closure::{find_effect_call_arg_expr_in_expr, recover_ty_from_mono_key};
use crate::mono::{CheckedExpr, FnChecker};
use crate::refine::cast_expr_rep;
use crate::smt::{SymTerm, SymVar};
use crate::ty::{
    EffectInst, SubstEnv, Ty, apply_sym_subst_to_ty, collect_type_facts, join_int_rep,
};
use hibana_core::{
    Block, CmpOp, Expr, ExprKind, FloatBinOp, IntBinOp, IntRep, OverflowMode, PhysicalRep, Stmt,
    TagArm,
};
use hibana_hir::{
    BinaryOp, HirEffectItem, HirExpr, HirFnId, HirType, HirTypeKind, TraitId, TypeParamId,
};
use hibana_span::{R, Span};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_call_fn(
        &mut self,
        callee: HirFnId,
        explicit_targs: &[HirType],
        args: &[HirExpr],
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let hfn = self.g.fns_hir[&callee];
        if args.len() != hfn.params.len() {
            return self.g.err(
                format!(
                    "関数 {} の引数数が一致しません（期待: {}, 実際: {}）",
                    hfn.name,
                    hfn.params.len(),
                    args.len()
                ),
                span,
            );
        }

        let mut subst = SubstEnv::default();
        if !explicit_targs.is_empty() {
            if explicit_targs.len() != hfn.type_params.len() {
                return self.g.err("関数の型引数数が一致しません", span);
            }
            for (tp, ta) in hfn.type_params.iter().zip(explicit_targs) {
                let r = self.resolve_local_type(ta)?;
                subst.types.insert(tp.id, r);
            }
        } else if let Some(exp) = expected {
            let _ = self.g.match_hir_type_pattern(&hfn.ret, exp, &mut subst)?;
        }

        let mut checked_slots: Vec<Option<(CheckedExpr, Span)>> =
            (0..args.len()).map(|_| None).collect();
        for pass in 0..2 {
            for (idx, (a, p)) in args.iter().zip(&hfn.params).enumerate() {
                if checked_slots[idx].is_some() {
                    continue;
                }
                let is_deferred_pure = matches!(&a.kind, hibana_hir::HirExprKind::Lambda { .. })
                    || matches!(&a.kind, hibana_hir::HirExprKind::Array(xs) if xs.is_empty())
                    || matches!(
                        &a.kind,
                        hibana_hir::HirExprKind::EnumLit {
                            enum_id,
                            type_args: et,
                            fields: ef,
                            ..
                        } if et.is_empty()
                            && ef.is_empty()
                            && !self.g.enums_hir[enum_id].type_params.is_empty()
                    );
                if pass == 0 && is_deferred_pure {
                    continue;
                }

                let exp_param = self.try_partially_resolve_param_hint(&p.ty, &subst)?;
                let ca = self.check_expr(a, exp_param.as_ref())?;
                let _ = self.g.match_hir_type_pattern(&p.ty, &ca.ty, &mut subst)?;

                if let (
                    HirTypeKind::Fn {
                        effects: p_reqs, ..
                    },
                    Ty::Fn {
                        effects: arg_effs, ..
                    },
                ) = (&p.ty.kind, ca.ty.unrefine())
                {
                    let mut declared_trait_ids = HashSet::new();
                    let mut ep_target = None;
                    for r in p_reqs {
                        match &r.item {
                            HirEffectItem::Trait {
                                trait_id,
                                type_args,
                            } => {
                                declared_trait_ids.insert(trait_id.0);
                                if let Some(inst) =
                                    arg_effs.iter().find(|e| e.trait_id == trait_id.0)
                                    && type_args.len() == 1
                                    && let HirTypeKind::Param(tp) = type_args[0].kind
                                    && !subst.types.contains_key(&tp)
                                {
                                    if let Some(mk) = inst.type_args.first()
                                        && let Some(recovered) = recover_ty_from_mono_key(mk)
                                    {
                                        subst.types.insert(tp, recovered);
                                    } else if let Some(eff_arg) =
                                        find_effect_call_arg_expr_in_expr(a, *trait_id)
                                        && let Ok(checked_eff_arg) = self.check_expr(eff_arg, None)
                                    {
                                        subst
                                            .types
                                            .insert(tp, checked_eff_arg.ty.unrefine().clone());
                                    }
                                }
                            }
                            HirEffectItem::Param(ep) => ep_target = Some(*ep),
                        }
                    }
                    if let Some(ep) = ep_target {
                        let residual: BTreeSet<EffectInst> = arg_effs
                            .iter()
                            .filter(|e| !declared_trait_ids.contains(&e.trait_id))
                            .cloned()
                            .collect();
                        subst.effects.entry(ep).or_default().extend(residual);
                    }
                }
                checked_slots[idx] = Some((ca, a.span));
            }
        }
        let checked_args: Vec<(CheckedExpr, Span)> = checked_slots
            .into_iter()
            .map(|s| s.expect("all call args checked"))
            .collect();

        let mut targs = Vec::with_capacity(hfn.type_params.len());
        for tp in &hfn.type_params {
            let t = subst.types.get(&tp.id).cloned().unwrap_or(Ty::Unit);
            targs.push(t);
        }
        let mut eargs = Vec::with_capacity(hfn.effect_params.len());
        for ep in &hfn.effect_params {
            eargs.push(subst.effects.get(&ep.id).cloned().unwrap_or_default());
        }

        let sig = self.g.ensure_mono_fn(callee, &targs, &eargs, span)?;
        for eff in &sig.effects {
            self.require_effect(TraitId(eff.trait_id), None, span)?;
        }

        let mut core_args = Vec::with_capacity(args.len());
        let mut arg_subst: Vec<(SymVar, SymTerm)> = Vec::with_capacity(args.len());
        for (((ca, asp), pty_raw), (&param_sv, prep)) in checked_args
            .into_iter()
            .zip(&sig.param_tys)
            .zip(sig.param_syms.iter().zip(&sig.param_reps))
        {
            let pty = apply_sym_subst_to_ty(pty_raw, &arg_subst);
            let a_sym = ca.sym.clone();
            core_args.push(self.coerce_to(ca, &pty, prep, asp)?);
            arg_subst.push((param_sv, a_sym));
        }

        let ret_ty = apply_sym_subst_to_ty(&sig.ret_ty, &arg_subst);
        let ret_sym = self.g.fresh_opaque();
        collect_type_facts(&ret_ty, &ret_sym, &mut self.facts);
        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::CallDirect {
                    callee: sig.core_id,
                    args: core_args,
                },
                sig.ret_rep,
                span,
            ),
            ty: ret_ty,
            sym: ret_sym,
        })
    }

    fn try_partially_resolve_param_hint(
        &mut self,
        hty: &HirType,
        subst: &SubstEnv,
    ) -> R<Option<Ty>> {
        match &hty.kind {
            HirTypeKind::Param(tp) => Ok(subst.types.get(tp).cloned()),
            HirTypeKind::Fn { params, ret, .. } => {
                let mut p_tys = Vec::with_capacity(params.len());
                for p in params {
                    let Some(pt) = self.try_partially_resolve_param_hint(p, subst)? else {
                        return Ok(None);
                    };
                    p_tys.push(pt);
                }
                let r_ty = self
                    .try_partially_resolve_param_hint(ret, subst)?
                    .unwrap_or(Ty::Param(TypeParamId(u32::MAX)));
                Ok(Some(Ty::Fn {
                    params: p_tys,
                    ret: Box::new(r_ty),
                    effects: BTreeSet::new(),
                    effect_params: BTreeSet::new(),
                }))
            }
            HirTypeKind::Refine { base, .. } => self.try_partially_resolve_param_hint(base, subst),
            _ => {
                if has_unbound_type_param(hty, subst) {
                    Ok(None)
                } else {
                    Ok(self.g.resolve_type(hty, subst, None, &HashMap::new()).ok())
                }
            }
        }
    }

    /// `expr?` の型検査と `SwitchTag` + `Return` への展開（`Option<T>` と `Result<T, E>` に対応）。
    pub(crate) fn check_try_expr(&mut self, inner: &HirExpr, span: Span) -> R<CheckedExpr> {
        let c_inner = self.check_expr(inner, None)?;
        let Ty::Enum(eid, targs) = c_inner.ty.unrefine().clone() else {
            return self.g.err(
                "'?' 演算子は Result<T, E> または Option<T> にのみ使えます",
                span,
            );
        };
        let fn_ret_ty = self.ret_ty.clone();
        let fn_ret_rep = self.ret_rep.clone();

        if eid == self.g.hir.option_enum {
            let Ty::Enum(ret_eid, _) = fn_ret_ty.unrefine() else {
                return self.g.err(
                    "Option に '?' を使う関数の戻り値型は Option<...> が必要です",
                    span,
                );
            };
            if *ret_eid != self.g.hir.option_enum {
                return self.g.err(
                    "Option に '?' を使う関数の戻り値型は Option<...> が必要です",
                    span,
                );
            }
            let ok_ty = targs[0].clone();
            let mono_in = self.g.ensure_mono_enum(eid, &targs)?;
            let PhysicalRep::Enum(ret_enum_core_id) = fn_ret_rep.clone() else {
                unreachable!()
            };
            let ok_rep = mono_in.variants[1].fields[0].2.clone();
            let val_local = self.g.fresh_core_local();
            let ret_none = Stmt::Return {
                value: Some(Expr::new(
                    ExprKind::EnumLit {
                        enum_id: ret_enum_core_id,
                        variant_index: 0,
                        fields: Vec::new(),
                    },
                    fn_ret_rep,
                    span,
                )),
                span,
            };
            let sw = Expr::new(
                ExprKind::SwitchTag {
                    scrutinee: Box::new(c_inner.core),
                    enum_id: mono_in.core_id,
                    arms: vec![
                        TagArm {
                            variant_index: 0,
                            bindings: Vec::new(),
                            body: Block {
                                stmts: vec![ret_none],
                                tail: None,
                                rep: PhysicalRep::Never,
                            },
                        },
                        TagArm {
                            variant_index: 1,
                            bindings: vec![(Some(val_local), ok_rep.clone())],
                            body: Block {
                                stmts: Vec::new(),
                                tail: Some(Box::new(Expr::new(
                                    ExprKind::Local(val_local),
                                    ok_rep.clone(),
                                    span,
                                ))),
                                rep: ok_rep.clone(),
                            },
                        },
                    ],
                    default: None,
                },
                ok_rep,
                span,
            );
            let sym = self.g.fresh_opaque();
            collect_type_facts(&ok_ty, &sym, &mut self.facts);
            return Ok(CheckedExpr {
                core: sw,
                ty: ok_ty,
                sym,
            });
        }

        if eid == self.g.hir.result_enum {
            let Ty::Enum(ret_eid, ret_targs) = fn_ret_ty.unrefine().clone() else {
                return self.g.err(
                    "Result に '?' を使う関数の戻り値型は Result<..., E> が必要です",
                    span,
                );
            };
            if ret_eid != self.g.hir.result_enum {
                return self.g.err(
                    "Result に '?' を使う関数の戻り値型は Result<..., E> が必要です",
                    span,
                );
            }
            let ok_ty = targs[0].clone();
            let err_ty = targs[1].clone();
            let ret_err_ty = ret_targs[1].clone();
            let err_sym = self.g.fresh_opaque();
            self.g
                .verify_subtype(&self.facts, &err_ty, &err_sym, &ret_err_ty, span)?;

            let mono_in = self.g.ensure_mono_enum(eid, &targs)?;
            let mono_ret = self.g.ensure_mono_enum(ret_eid, &ret_targs)?;
            let ok_rep = mono_in.variants[0].fields[0].2.clone();
            let in_err_rep = mono_in.variants[1].fields[0].2.clone();
            let ret_err_rep = mono_ret.variants[1].fields[0].2.clone();

            let ok_local = self.g.fresh_core_local();
            let err_local = self.g.fresh_core_local();
            let casted_err = cast_expr_rep(
                Expr::new(ExprKind::Local(err_local), in_err_rep.clone(), span),
                &ret_err_rep,
                span,
            );
            let ret_err = Stmt::Return {
                value: Some(Expr::new(
                    ExprKind::EnumLit {
                        enum_id: mono_ret.core_id,
                        variant_index: 1,
                        fields: vec![casted_err],
                    },
                    fn_ret_rep,
                    span,
                )),
                span,
            };
            let sw = Expr::new(
                ExprKind::SwitchTag {
                    scrutinee: Box::new(c_inner.core),
                    enum_id: mono_in.core_id,
                    arms: vec![
                        TagArm {
                            variant_index: 0,
                            bindings: vec![(Some(ok_local), ok_rep.clone())],
                            body: Block {
                                stmts: Vec::new(),
                                tail: Some(Box::new(Expr::new(
                                    ExprKind::Local(ok_local),
                                    ok_rep.clone(),
                                    span,
                                ))),
                                rep: ok_rep.clone(),
                            },
                        },
                        TagArm {
                            variant_index: 1,
                            bindings: vec![(Some(err_local), in_err_rep)],
                            body: Block {
                                stmts: vec![ret_err],
                                tail: None,
                                rep: PhysicalRep::Never,
                            },
                        },
                    ],
                    default: None,
                },
                ok_rep,
                span,
            );
            let sym = self.g.fresh_opaque();
            collect_type_facts(&ok_ty, &sym, &mut self.facts);
            return Ok(CheckedExpr {
                core: sw,
                ty: ok_ty,
                sym,
            });
        }

        self.g.err(
            "'?' 演算子は Result<T, E> または Option<T> にのみ使えます",
            span,
        )
    }

    pub(crate) fn check_binary(
        &mut self,
        op: BinaryOp,
        lhs: &HirExpr,
        rhs: &HirExpr,
        span: Span,
    ) -> R<CheckedExpr> {
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            let ca = self.check_expr(lhs, Some(&Ty::Bool))?;
            let a_sym = ca.sym.clone();
            let a_core = self.coerce_to(ca, &Ty::Bool, &PhysicalRep::Bool, lhs.span)?;

            let saved = self.facts.len();
            if op == BinaryOp::And {
                self.facts.push(a_sym.clone());
            } else {
                self.facts.push(SymTerm::not(a_sym.clone()));
            }
            let cb = self.check_expr(rhs, Some(&Ty::Bool))?;
            self.facts.truncate(saved);
            let b_sym = cb.sym.clone();
            let b_core = self.coerce_to(cb, &Ty::Bool, &PhysicalRep::Bool, rhs.span)?;

            let (kind, sym) = if op == BinaryOp::And {
                (
                    ExprKind::And(Box::new(a_core), Box::new(b_core)),
                    SymTerm::and(a_sym, b_sym),
                )
            } else {
                (
                    ExprKind::Or(Box::new(a_core), Box::new(b_core)),
                    SymTerm::or(a_sym, b_sym),
                )
            };
            return Ok(CheckedExpr {
                core: Expr::new(kind, PhysicalRep::Bool, span),
                ty: Ty::Bool,
                sym,
            });
        }

        let ca = self.check_expr(lhs, None)?;
        let cb = self.check_expr(rhs, None)?;
        let base_a = ca.ty.unrefine().clone();
        let base_b = cb.ty.unrefine().clone();

        if op == BinaryOp::Add && base_a == Ty::Str && base_b == Ty::Str {
            let res_sym = self.g.fresh_opaque();
            let len_sum =
                SymTerm::add(SymTerm::Len(Rc::new(ca.sym)), SymTerm::Len(Rc::new(cb.sym)));
            self.facts.push(SymTerm::cmp(
                CmpOp::Eq,
                SymTerm::Len(Rc::new(res_sym.clone())),
                len_sum,
            ));
            return Ok(CheckedExpr {
                core: Expr::new(
                    ExprKind::StrConcat(Box::new(ca.core), Box::new(cb.core)),
                    PhysicalRep::Str,
                    span,
                ),
                ty: Ty::Str,
                sym: res_sym,
            });
        }

        if let Some(cmp_op) = to_cmp_op(op) {
            return match (&base_a, &base_b) {
                (Ty::Int, Ty::Int) => {
                    let ra = ca.core.rep.as_int().unwrap_or(IntRep::Int64);
                    let rb = cb.core.rep.as_int().unwrap_or(IntRep::Int64);
                    let common = join_int_rep(ra, rb);
                    let la = cast_expr_rep(ca.core, &PhysicalRep::Int(common), lhs.span);
                    let lb = cast_expr_rep(cb.core, &PhysicalRep::Int(common), rhs.span);
                    let sym = SymTerm::cmp(cmp_op, ca.sym, cb.sym);
                    Ok(CheckedExpr {
                        core: Expr::new(
                            ExprKind::IntCmp {
                                op: cmp_op,
                                lhs: Box::new(la),
                                rhs: Box::new(lb),
                                operand_rep: common,
                            },
                            PhysicalRep::Bool,
                            span,
                        ),
                        ty: Ty::Bool,
                        sym,
                    })
                }
                (Ty::Float, Ty::Float) => {
                    let sym = SymTerm::cmp(cmp_op, ca.sym, cb.sym);
                    Ok(CheckedExpr {
                        core: Expr::new(
                            ExprKind::FloatCmp {
                                op: cmp_op,
                                lhs: Box::new(ca.core),
                                rhs: Box::new(cb.core),
                            },
                            PhysicalRep::Bool,
                            span,
                        ),
                        ty: Ty::Bool,
                        sym,
                    })
                }
                (Ty::Str, Ty::Str) => Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrCmp {
                            op: cmp_op,
                            lhs: Box::new(ca.core),
                            rhs: Box::new(cb.core),
                        },
                        PhysicalRep::Bool,
                        span,
                    ),
                    ty: Ty::Bool,
                    sym: self.g.fresh_opaque(),
                }),
                (Ty::Bool, Ty::Bool) if matches!(cmp_op, CmpOp::Eq | CmpOp::Ne) => {
                    let eq = cmp_op == CmpOp::Eq;
                    let sym = SymTerm::cmp(cmp_op, ca.sym, cb.sym);
                    Ok(CheckedExpr {
                        core: Expr::new(
                            ExprKind::BoolEq {
                                eq,
                                lhs: Box::new(ca.core),
                                rhs: Box::new(cb.core),
                            },
                            PhysicalRep::Bool,
                            span,
                        ),
                        ty: Ty::Bool,
                        sym,
                    })
                }
                _ if matches!(cmp_op, CmpOp::Eq | CmpOp::Ne) => {
                    self.g.verify_base_compatible(&base_a, &base_b, span)?;
                    if matches!(base_a, Ty::Fn { .. }) {
                        return self.g.err("関数型は == や != で比較できません", span);
                    }
                    let eq = cmp_op == CmpOp::Eq;
                    if !matches!(
                        base_a,
                        Ty::Int | Ty::Float | Ty::Bool | Ty::Str | Ty::Unit | Ty::Ref(_)
                    ) && let Some(eq_tid) = self.g.hir.eq_trait
                        && self.g.satisfies_trait_bound(&base_a, eq_tid, &[])?
                        && let Some(sig) =
                            self.g
                                .resolve_method_call(&base_a, "eq", Some(&Ty::Bool), span)?
                    {
                        let la = self
                            .g
                            .coerce_expr_rep(ca.core, &sig.param_reps[0], lhs.span);
                        let lb = self
                            .g
                            .coerce_expr_rep(cb.core, &sig.param_reps[1], rhs.span);
                        let call = Expr::new(
                            ExprKind::CallDirect {
                                callee: sig.core_id,
                                args: vec![la, lb],
                            },
                            PhysicalRep::Bool,
                            span,
                        );
                        let out = if eq {
                            call
                        } else {
                            Expr::new(ExprKind::Not(Box::new(call)), PhysicalRep::Bool, span)
                        };
                        return Ok(CheckedExpr {
                            core: out,
                            ty: Ty::Bool,
                            sym: self.g.fresh_opaque(),
                        });
                    }
                    Ok(CheckedExpr {
                        core: Expr::new(
                            ExprKind::DeepEq {
                                eq,
                                lhs: Box::new(ca.core),
                                rhs: Box::new(cb.core),
                            },
                            PhysicalRep::Bool,
                            span,
                        ),
                        ty: Ty::Bool,
                        sym: self.g.fresh_opaque(),
                    })
                }
                _ => {
                    let an = base_a.display_name(&self.g.struct_names, &self.g.enum_names);
                    let bn = base_b.display_name(&self.g.struct_names, &self.g.enum_names);
                    self.g.err(
                        format!("型が一致しません: {an} と {bn} は比較できません"),
                        span,
                    )
                }
            };
        }

        if op == BinaryOp::Pow {
            return match (&base_a, &base_b) {
                (Ty::Int, Ty::Int) => {
                    let ra = ca.core.rep.as_int().unwrap_or(IntRep::Int64);
                    let rb = cb.core.rep.as_int().unwrap_or(IntRep::Int64);
                    let (res_sym, operand_rep, mode) = match (&ca.sym, &cb.sym) {
                        (SymTerm::Int(x), SymTerm::Int(y)) if *y >= 0 => {
                            if let Ok(exp) = u32::try_from(*y)
                                && let Some(p) = x.checked_pow(exp)
                                && let Ok(p64) = i64::try_from(p)
                            {
                                let rep = join_int_rep(
                                    join_int_rep(ra, rb),
                                    IntRep::from_bounds(p64, p64),
                                );
                                (SymTerm::Int(p), rep, OverflowMode::ProvenInBounds)
                            } else {
                                (
                                    self.g.fresh_opaque(),
                                    IntRep::Int64,
                                    OverflowMode::Checked64,
                                )
                            }
                        }
                        _ => (
                            self.g.fresh_opaque(),
                            IntRep::Int64,
                            OverflowMode::Checked64,
                        ),
                    };
                    let la = cast_expr_rep(ca.core, &PhysicalRep::Int(operand_rep), lhs.span);
                    let lb = cast_expr_rep(cb.core, &PhysicalRep::Int(operand_rep), rhs.span);
                    Ok(CheckedExpr {
                        core: Expr::new(
                            ExprKind::IntPow {
                                lhs: Box::new(la),
                                rhs: Box::new(lb),
                                operand_rep,
                                mode,
                            },
                            PhysicalRep::Int(operand_rep),
                            span,
                        ),
                        ty: Ty::Int,
                        sym: res_sym,
                    })
                }
                (Ty::Float, Ty::Float) => Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::FloatPow {
                            lhs: Box::new(ca.core),
                            rhs: Box::new(cb.core),
                        },
                        PhysicalRep::Float64,
                        span,
                    ),
                    ty: Ty::Float,
                    sym: self.g.fresh_opaque(),
                }),
                _ => {
                    let an = base_a.display_name(&self.g.struct_names, &self.g.enum_names);
                    let bn = base_b.display_name(&self.g.struct_names, &self.g.enum_names);
                    self.g.err(
                        format!("型が一致しません: {an} と {bn} の間で ** 演算はできません"),
                        span,
                    )
                }
            };
        }

        match (&base_a, &base_b) {
            (Ty::Int, Ty::Int) => {
                let int_op = match op {
                    BinaryOp::Add => IntBinOp::Add,
                    BinaryOp::Sub => IntBinOp::Sub,
                    BinaryOp::Mul => IntBinOp::Mul,
                    BinaryOp::Div => IntBinOp::Div,
                    BinaryOp::Rem => IntBinOp::Rem,
                    _ => unreachable!(),
                };
                if matches!(int_op, IntBinOp::Div | IntBinOp::Rem) {
                    let nz_goal = SymTerm::cmp(CmpOp::Ne, cb.sym.clone(), SymTerm::Int(0));
                    if !self.g.prover.prove(&self.facts, &nz_goal) {
                        return self.g.err("0 で割らないことを証明できません", span);
                    }
                }

                let res_sym = match int_op {
                    IntBinOp::Add => SymTerm::add(ca.sym.clone(), cb.sym.clone()),
                    IntBinOp::Sub => SymTerm::sub(ca.sym.clone(), cb.sym.clone()),
                    IntBinOp::Mul => SymTerm::mul(ca.sym.clone(), cb.sym.clone()),
                    IntBinOp::Div => match (&ca.sym, &cb.sym) {
                        (SymTerm::Int(x), SymTerm::Int(y)) if *y != 0 => SymTerm::Int(x / y),
                        _ => self.g.fresh_opaque(),
                    },
                    IntBinOp::Rem => match (&ca.sym, &cb.sym) {
                        (SymTerm::Int(x), SymTerm::Int(y)) if *y != 0 => SymTerm::Int(x % y),
                        _ => self.g.fresh_opaque(),
                    },
                };

                let ra = ca.core.rep.as_int().unwrap_or(IntRep::Int64);
                let rb = cb.core.rep.as_int().unwrap_or(IntRep::Int64);
                let (operand_rep, mode) = match int_op {
                    IntBinOp::Add | IntBinOp::Sub | IntBinOp::Mul => {
                        let (res_rep, mode) = self.g.select_int_rep_and_mode(&self.facts, &res_sym);
                        if mode == OverflowMode::Checked64 {
                            (IntRep::Int64, OverflowMode::Checked64)
                        } else {
                            (
                                join_int_rep(join_int_rep(ra, rb), res_rep),
                                OverflowMode::ProvenInBounds,
                            )
                        }
                    }
                    IntBinOp::Div | IntBinOp::Rem => {
                        if !ra.is_js_bigint() && !rb.is_js_bigint() {
                            (join_int_rep(ra, rb), OverflowMode::ProvenInBounds)
                        } else if self.g.prover.prove(
                            &self.facts,
                            &SymTerm::cmp(CmpOp::Ne, cb.sym, SymTerm::Int(-1)),
                        ) || self.g.prover.prove(
                            &self.facts,
                            &SymTerm::cmp(CmpOp::Ne, ca.sym, SymTerm::Int(i128::from(i64::MIN))),
                        ) {
                            (IntRep::Int64, OverflowMode::ProvenInBounds)
                        } else {
                            (IntRep::Int64, OverflowMode::Checked64)
                        }
                    }
                };

                let la = cast_expr_rep(ca.core, &PhysicalRep::Int(operand_rep), lhs.span);
                let lb = cast_expr_rep(cb.core, &PhysicalRep::Int(operand_rep), rhs.span);

                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::IntBin {
                            op: int_op,
                            lhs: Box::new(la),
                            rhs: Box::new(lb),
                            operand_rep,
                            mode,
                        },
                        PhysicalRep::Int(operand_rep),
                        span,
                    ),
                    ty: Ty::Int,
                    sym: res_sym,
                })
            }
            (Ty::Float, Ty::Float) => {
                let float_op = match op {
                    BinaryOp::Add => FloatBinOp::Add,
                    BinaryOp::Sub => FloatBinOp::Sub,
                    BinaryOp::Mul => FloatBinOp::Mul,
                    BinaryOp::Div => FloatBinOp::Div,
                    BinaryOp::Rem => FloatBinOp::Rem,
                    _ => unreachable!(),
                };
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::FloatBin {
                            op: float_op,
                            lhs: Box::new(ca.core),
                            rhs: Box::new(cb.core),
                        },
                        PhysicalRep::Float64,
                        span,
                    ),
                    ty: Ty::Float,
                    sym: self.g.fresh_opaque(),
                })
            }
            _ => {
                let an = base_a.display_name(&self.g.struct_names, &self.g.enum_names);
                let bn = base_b.display_name(&self.g.struct_names, &self.g.enum_names);
                self.g.err(
                    format!("型が一致しません: {an} と {bn} の間で算術演算はできません"),
                    span,
                )
            }
        }
    }
}

fn to_cmp_op(op: BinaryOp) -> Option<CmpOp> {
    match op {
        BinaryOp::Eq => Some(CmpOp::Eq),
        BinaryOp::Ne => Some(CmpOp::Ne),
        BinaryOp::Lt => Some(CmpOp::Lt),
        BinaryOp::Le => Some(CmpOp::Le),
        BinaryOp::Gt => Some(CmpOp::Gt),
        BinaryOp::Ge => Some(CmpOp::Ge),
        _ => None,
    }
}

fn has_unbound_type_param(hty: &HirType, subst: &SubstEnv) -> bool {
    match &hty.kind {
        HirTypeKind::Param(tp) => !subst.types.contains_key(tp),
        HirTypeKind::Vec(inner)
        | HirTypeKind::Ref(inner)
        | HirTypeKind::Refine { base: inner, .. } => has_unbound_type_param(inner, subst),
        HirTypeKind::Struct(_, args) | HirTypeKind::Enum(_, args) | HirTypeKind::Alias(_, args) => {
            args.iter().any(|a| has_unbound_type_param(a, subst))
        }
        HirTypeKind::Fn { params, ret, .. } => {
            params.iter().any(|p| has_unbound_type_param(p, subst))
                || has_unbound_type_param(ret, subst)
        }
        _ => false,
    }
}
