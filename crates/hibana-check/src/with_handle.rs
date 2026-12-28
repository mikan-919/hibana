//! `with Cap { op(a) -> ... } in { body }` マルチ操作ケイパビリティハンドラの検査・Core IR 変換。

use crate::closure::{collect_called_fns_in_block, find_effect_call_arg_in_block};
use crate::effects::{collect_free_locals_in_block, collect_mutated_locals_block};
use crate::mono::{CheckedExpr, FnChecker, LocalEntry};
use crate::refine::cast_block_rep;
use crate::smt::SymTerm;
use crate::ty::{CanonTy, EffectInst, SubstEnv, Ty, collect_type_facts};
use hibana_core::{Expr, ExprKind, HandlerArm, Param, PhysicalRep, Stmt};
use hibana_hir::{
    BUILTIN_FAIL_TRAIT, HirBlock, HirEffectItem, HirExprKind, HirTypeKind, HirWithOpArm,
    HirWithProvision, TraitId,
};
use hibana_span::{R, Span};
use std::collections::{HashMap, HashSet};

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_with(
        &mut self,
        provisions: &[HirWithProvision],
        body: &HirBlock,
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let handler_id = self.g.fresh_handler_id();

        // 1. 各 provision の操作網羅性・重複検証とジェネリック型引数の確定
        let mut resolved_substs: Vec<SubstEnv> = Vec::with_capacity(provisions.len());
        let mut provided_insts: Vec<EffectInst> = Vec::with_capacity(provisions.len());
        let mut handles_any_fail = false;

        for p in provisions {
            let htr = self.g.traits_hir[&p.trait_id];
            let mut seen_ops = HashSet::new();
            for arm in &p.arms {
                if !seen_ops.insert(arm.op_name.as_str()) {
                    return self.g.err(
                        format!(
                            "ケイパビリティ {} の操作 {} が with ハンドラ内で重複しています",
                            htr.name, arm.op_name
                        ),
                        arm.span,
                    );
                }
                if !htr.methods.iter().any(|m| m.name == arm.op_name) {
                    return self.g.err(
                        format!(
                            "ケイパビリティ {} に操作 {} は存在しません",
                            htr.name, arm.op_name
                        ),
                        arm.span,
                    );
                }
            }
            for tm in &htr.methods {
                if !seen_ops.contains(tm.name.as_str()) {
                    return self.g.err(
                        format!(
                            "ケイパビリティ {} の操作 {} が with ハンドラで提供されていません",
                            htr.name, tm.name
                        ),
                        p.span,
                    );
                }
            }

            let mut tr_subst = self.subst.clone();
            if !p.type_args.is_empty() {
                if p.type_args.len() != htr.type_params.len() {
                    return self.g.err(
                        format!("ケイパビリティ {} の型引数数が一致しません", htr.name),
                        p.span,
                    );
                }
                for (tp, ta_hir) in htr.type_params.iter().zip(&p.type_args) {
                    let resolved = self.resolve_local_type(ta_hir)?;
                    tr_subst.types.insert(tp.id, resolved);
                }
            } else if !htr.type_params.is_empty() {
                if p.trait_id == BUILTIN_FAIL_TRAIT {
                    handles_any_fail = true;
                }
                self.infer_cap_provision_args(p.trait_id, body, &p.arms, &mut tr_subst)?;
            }

            let mut canon_keys = Vec::with_capacity(htr.type_params.len());
            for tp in &htr.type_params {
                if let Some(ty) = tr_subst.types.get(&tp.id)
                    && !matches!(ty, Ty::Param(_))
                {
                    canon_keys.push(CanonTy::from_ty(ty));
                }
            }
            provided_insts.push(EffectInst {
                trait_id: p.trait_id.0,
                type_args: canon_keys,
            });
            resolved_substs.push(tr_subst);
        }

        // 2. `in { body }` の型検査
        let saved_allowed = self.allowed_effects.clone();
        let saved_allow_fail = self.allow_any_fail;
        let saved_recorded_fails = std::mem::take(&mut self.recorded_fails);
        for inst in &provided_insts {
            self.allowed_effects.insert(inst.clone());
        }
        if handles_any_fail {
            self.allow_any_fail = true;
        }

        let exp_pair = match expected {
            Some(t) => Some((t, self.g.physical_rep_of_ty(t, &self.facts)?)),
            None => None,
        };
        let exp_ref = exp_pair.as_ref().map(|(t, r)| (*t, r));
        let body_res = self.check_block(body, exp_ref, body.span);

        let body_recorded_fails = std::mem::replace(&mut self.recorded_fails, saved_recorded_fails);
        self.allow_any_fail = saved_allow_fail;
        self.allowed_effects = saved_allowed;

        let (mut body_blk, body_ty, body_sym) = body_res?;

        // 型引数省略の `with Fail { fail(e) -> ... }` の場合、body で送出されたエラー型で `Fail<E>` の E を補完
        if handles_any_fail {
            if body_recorded_fails.len() > 1 {
                return self.g.err(
                    "型引数を省略した with Fail ハンドラ内で複数の異なるエラー型が送出されています。with Fail<E> として型を明示するか '? { e -> ... }' で統一してください",
                    span,
                );
            }
            if let Some(inferred_err) = body_recorded_fails.first() {
                for (p, tr_subst) in provisions.iter().zip(&mut resolved_substs) {
                    if p.trait_id == BUILTIN_FAIL_TRAIT && p.type_args.is_empty() {
                        let htr = self.g.traits_hir[&p.trait_id];
                        if let Some(tp) = htr.type_params.first() {
                            tr_subst.types.insert(tp.id, inferred_err.clone());
                        }
                    }
                }
            }
        } else {
            // `with` が `Fail` をハンドルしていない場合、記録された `Fail<E>` を外側に引き継ぐ
            for fty in body_recorded_fails {
                let handled = provisions.iter().zip(&resolved_substs).any(|(p, sub)| {
                    if p.trait_id != BUILTIN_FAIL_TRAIT {
                        return false;
                    }
                    let htr = self.g.traits_hir[&p.trait_id];
                    htr.type_params
                        .first()
                        .and_then(|tp| sub.types.get(&tp.id))
                        .is_some_and(|t| CanonTy::from_ty(t) == CanonTy::from_ty(&fty))
                });
                if !handled
                    && !self
                        .recorded_fails
                        .iter()
                        .any(|t| CanonTy::from_ty(t) == CanonTy::from_ty(&fty))
                {
                    self.recorded_fails.push(fty);
                }
            }
        }

        let handle_ty = expected.cloned().unwrap_or(body_ty);
        let mut handle_rep = if let Some((_, r)) = exp_pair {
            r
        } else if body_blk.rep == PhysicalRep::Never {
            self.g.physical_rep_of_ty(&handle_ty, &self.facts)?
        } else {
            body_blk.rep.clone()
        };

        // 3. 各操作アームの型検査と `HandlerArm` 生成
        let mut arms = Vec::new();
        let mut exit_tys = Vec::new();
        let mut outer_muts = self.outer_mutable_locals.clone();
        for (lid, entry) in &self.locals {
            if entry.mutable {
                outer_muts.insert(*lid);
            }
        }

        for (p, tr_subst) in provisions.iter().zip(resolved_substs) {
            let htr = self.g.traits_hir[&p.trait_id];
            let mut cap_targs = Vec::with_capacity(htr.type_params.len());
            let mut raw_tr_subst = tr_subst.clone();
            for tp in &htr.type_params {
                let resolved_ty = tr_subst.types.get(&tp.id).cloned().unwrap_or(Ty::Unit);
                raw_tr_subst
                    .types
                    .insert(tp.id, resolved_ty.deep_unrefine());
                cap_targs.push(resolved_ty);
            }
            for op_arm in &p.arms {
                let tm = htr
                    .methods
                    .iter()
                    .find(|m| m.name == op_arm.op_name)
                    .expect("validated op exists");
                if op_arm.params.len() != tm.params.len() {
                    return self.g.err(
                        format!(
                            "ハンドラ操作 {}::{} の引数数が宣言と一致しません（期待: {}, 実際: {}）",
                            htr.name,
                            tm.name,
                            tm.params.len(),
                            op_arm.params.len()
                        ),
                        op_arm.span,
                    );
                }

                let free_ids = collect_free_locals_in_block(
                    &op_arm.body,
                    &op_arm.params.iter().map(|lp| lp.id).collect::<HashSet<_>>(),
                );
                let mut captures = Vec::with_capacity(free_ids.len());
                let mut arm_locals = HashMap::new();
                let mut arm_facts = Vec::new();
                for fid in free_ids {
                    if let Some(oe) = self.locals.get(&fid) {
                        let cap_cid = self.g.fresh_core_local();
                        captures.push((
                            cap_cid,
                            oe.name.clone(),
                            oe.rep.clone(),
                            Expr::new(ExprKind::Local(oe.core_id), oe.rep.clone(), op_arm.span),
                        ));
                        let sv = self.g.fresh_sym_var();
                        let st = if *oe.ty.unrefine() == Ty::Float {
                            SymTerm::FloatVar(sv)
                        } else {
                            SymTerm::Var(sv)
                        };
                        collect_type_facts(&oe.ty, &st, &mut arm_facts);
                        arm_locals.insert(
                            fid,
                            LocalEntry {
                                core_id: cap_cid,
                                name: oe.name.clone(),
                                mutable: oe.mutable,
                                ty: oe.ty.clone(),
                                rep: oe.rep.clone(),
                                sym: st,
                            },
                        );
                    }
                }

                let mut arm_params = Vec::with_capacity(op_arm.params.len());
                let mut boundary_coercions: Vec<Stmt> = Vec::new();
                for (lp, (_, _, tm_pty_hir)) in op_arm.params.iter().zip(&tm.params) {
                    let expected_pty =
                        self.g
                            .resolve_type(tm_pty_hir, &tr_subst, None, &HashMap::new())?;
                    let boundary_pty = if htr.type_params.is_empty() {
                        expected_pty.clone()
                    } else {
                        self.g
                            .resolve_type(tm_pty_hir, &raw_tr_subst, None, &HashMap::new())?
                    };
                    let boundary_prep = self.g.physical_rep_of_ty(&boundary_pty, &[])?;
                    let pty = match &lp.ty {
                        Some(ann) => {
                            let resolved = self.resolve_local_type(ann)?;
                            self.g.verify_base_compatible(
                                expected_pty.unrefine(),
                                resolved.unrefine(),
                                lp.span,
                            )?;
                            resolved
                        }
                        None => expected_pty,
                    };
                    let sv = self.g.fresh_sym_var();
                    let st = if *pty.unrefine() == Ty::Float {
                        SymTerm::FloatVar(sv)
                    } else {
                        SymTerm::Var(sv)
                    };
                    collect_type_facts(&pty, &st, &mut arm_facts);
                    let prep = self.g.physical_rep_of_ty(&pty, &arm_facts)?;
                    let cid = self.g.fresh_core_local();
                    arm_locals.insert(
                        lp.id,
                        LocalEntry {
                            core_id: cid,
                            name: lp.name.clone(),
                            mutable: false,
                            ty: pty,
                            rep: prep.clone(),
                            sym: st,
                        },
                    );
                    if prep == boundary_prep {
                        arm_params.push(Param {
                            id: cid,
                            name: lp.name.clone(),
                            rep: boundary_prep,
                        });
                    } else {
                        let raw_cid = self.g.fresh_core_local();
                        arm_params.push(Param {
                            id: raw_cid,
                            name: format!("$raw_{}", lp.name),
                            rep: boundary_prep.clone(),
                        });
                        let coerced_init = self.g.coerce_expr_rep(
                            Expr::new(ExprKind::Local(raw_cid), boundary_prep, lp.span),
                            &prep,
                            lp.span,
                        );
                        boundary_coercions.push(Stmt::Let {
                            id: cid,
                            name: lp.name.clone(),
                            mutable: false,
                            rep: prep,
                            init: coerced_init,
                            span: lp.span,
                        });
                    }
                }

                let tm_ret_ty = self
                    .g
                    .resolve_type(&tm.ret, &tr_subst, None, &HashMap::new())?;
                let boundary_ret_ty = if htr.type_params.is_empty() {
                    tm_ret_ty.clone()
                } else {
                    self.g
                        .resolve_type(&tm.ret, &raw_tr_subst, None, &HashMap::new())?
                };
                let boundary_ret_rep = self.g.physical_rep_of_ty(&boundary_ret_ty, &[])?;
                let arm_ret_rep = self.g.physical_rep_of_ty(&tm_ret_ty, &arm_facts)?;
                let exit_expected = if handle_ty == Ty::Never {
                    expected.cloned()
                } else if expected.is_some() {
                    Some(handle_ty.clone())
                } else {
                    Some(handle_ty.unrefine().clone())
                };

                let mut arm_fc = FnChecker {
                    g: self.g,
                    subst: tr_subst.clone(),
                    self_ty: self.self_ty.clone(),
                    locals: arm_locals,
                    mutated_in_fn: collect_mutated_locals_block(&op_arm.body),
                    outer_mutable_locals: outer_muts.clone(),
                    facts: arm_facts,
                    ret_ty: tm_ret_ty.clone(),
                    ret_rep: arm_ret_rep.clone(),
                    allowed_effects: self.allowed_effects.clone(),
                    named_aliases: self.named_aliases.clone(),
                    loop_depth: 0,
                    exit_target: Some((handler_id, exit_expected, Vec::new())),
                    allow_any_fail: self.allow_any_fail,
                    recorded_fails: Vec::new(),
                };
                let exp_arm = if matches!(tm_ret_ty, Ty::Param(_)) || tm_ret_ty == Ty::Never {
                    None
                } else {
                    Some((&tm_ret_ty, &arm_ret_rep))
                };
                let (mut arm_blk, inferred_arm_ty, _) =
                    arm_fc.check_block(&op_arm.body, exp_arm, op_arm.body.span)?;
                for rf in arm_fc.recorded_fails {
                    if !self
                        .recorded_fails
                        .iter()
                        .any(|t| CanonTy::from_ty(t) == CanonTy::from_ty(&rf))
                    {
                        self.recorded_fails.push(rf);
                    }
                }
                if let Some((_, _, collected)) = arm_fc.exit_target {
                    exit_tys.extend(collected);
                }
                if tm_ret_ty == Ty::Never && inferred_arm_ty != Ty::Never {
                    return self.g.err(
                        format!(
                            "操作 {}::{} の戻り値型は never のため、ハンドラ本体は exit または panic で脱出する必要があります",
                            htr.name, tm.name
                        ),
                        op_arm.span,
                    );
                }
                if !boundary_coercions.is_empty() {
                    boundary_coercions.extend(arm_blk.stmts);
                    arm_blk.stmts = boundary_coercions;
                }
                let final_arm_rep = if matches!(tm_ret_ty, Ty::Param(_)) {
                    self.g.physical_rep_of_ty(&inferred_arm_ty, &self.facts)?
                } else {
                    boundary_ret_rep
                };
                arm_blk = self
                    .g
                    .coerce_block_rep(arm_blk, &final_arm_rep, op_arm.body.span);

                arms.push(HandlerArm {
                    op: self.g.effect_op_id(p.trait_id, &cap_targs, &tm.name),
                    captures,
                    params: arm_params,
                    ret: final_arm_rep,
                    body: arm_blk,
                    span: op_arm.span,
                });
            }
        }

        let mut final_sym = body_sym;
        let final_ty = if handle_ty == Ty::Never
            && let Some(first_exit_ty) = exit_tys.first()
        {
            handle_rep = self.g.physical_rep_of_ty(first_exit_ty, &self.facts)?;
            let sv = self.g.fresh_sym_var();
            final_sym = if *first_exit_ty.unrefine() == Ty::Float {
                SymTerm::FloatVar(sv)
            } else {
                SymTerm::Var(sv)
            };
            first_exit_ty.clone()
        } else if expected.is_none() && !exit_tys.is_empty() {
            let widened = handle_ty.unrefine().clone();
            handle_rep = self.g.physical_rep_of_ty(&widened, &self.facts)?;
            let sv = self.g.fresh_sym_var();
            final_sym = if widened == Ty::Float {
                SymTerm::FloatVar(sv)
            } else {
                SymTerm::Var(sv)
            };
            widened
        } else {
            handle_ty
        };

        body_blk = if body_blk.rep == PhysicalRep::Never {
            cast_block_rep(body_blk, &handle_rep, body.span)
        } else {
            self.g.coerce_block_rep(body_blk, &handle_rep, body.span)
        };
        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::Handle {
                    handler_id,
                    arms,
                    body: body_blk,
                },
                handle_rep,
                span,
            ),
            ty: final_ty,
            sym: final_sym,
        })
    }

    fn infer_cap_provision_args(
        &mut self,
        trait_id: TraitId,
        with_body: &HirBlock,
        arms: &[HirWithOpArm],
        tr_subst: &mut SubstEnv,
    ) -> R<()> {
        let htr = self.g.traits_hir[&trait_id];
        for arm in arms {
            let Some(tm) = htr.methods.iter().find(|m| m.name == arm.op_name) else {
                continue;
            };
            for (lp, (_, _, phty)) in arm.params.iter().zip(&tm.params) {
                if let Some(ann) = &lp.ty
                    && let Ok(resolved) = self.resolve_local_type(ann)
                {
                    let _ = self
                        .g
                        .match_hir_type_pattern(phty, resolved.unrefine(), tr_subst)?;
                }
            }
            if let HirTypeKind::Param(tp) = tm.ret.kind
                && !tr_subst.types.contains_key(&tp)
                && let Some(tail) = &arm.body.tail
                && !matches!(tail.kind, HirExprKind::Exit(_))
                && let Some(inferred_ty) = self.check_expr_snapshot(tail)
            {
                tr_subst.types.insert(tp, inferred_ty);
            }
        }
        if tr_subst.types.len() < htr.type_params.len() {
            let mut body_called_fns = Vec::new();
            collect_called_fns_in_block(with_body, &mut body_called_fns);
            for fid in body_called_fns {
                if let Some(hfn) = self.g.fns_hir.get(&fid)
                    && let Some(reqs) = &hfn.effects
                {
                    for r in reqs {
                        if let HirEffectItem::Trait {
                            trait_id: rtid,
                            type_args,
                        } = &r.item
                            && *rtid == trait_id
                            && type_args.len() == htr.type_params.len()
                        {
                            for (tp, ta_hir) in htr.type_params.iter().zip(type_args) {
                                if !tr_subst.types.contains_key(&tp.id)
                                    && let Ok(resolved) = self.resolve_local_type(ta_hir)
                                    && !matches!(resolved, Ty::Param(_))
                                {
                                    tr_subst.types.insert(tp.id, resolved);
                                }
                            }
                        }
                    }
                }
            }
        }
        if tr_subst.types.len() < htr.type_params.len()
            && let Some(eff_arg) = find_effect_call_arg_in_block(with_body, trait_id)
            && let Some(tm) = htr.methods.first()
            && let Some((_, _, phty)) = tm.params.first()
            && let Some(checked_arg_ty) = self.check_expr_snapshot(eff_arg)
        {
            let _ = self
                .g
                .match_hir_type_pattern(phty, checked_arg_ty.unrefine(), tr_subst)?;
        }
        for tp in &htr.type_params {
            tr_subst.types.entry(tp.id).or_insert(Ty::Str);
        }
        Ok(())
    }
}
