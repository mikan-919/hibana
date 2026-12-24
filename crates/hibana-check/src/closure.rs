//! 値キャプチャ無名関数 `fn(...)` と `with` 代数的効果ハンドラの検査・Core IR 変換。

use crate::effects::{collect_free_locals_in_block, collect_mutated_locals_block};
use crate::mono::{CheckedExpr, FnChecker, LocalEntry};
use crate::refine::{cast_block_rep, cast_expr_rep};
use crate::smt::SymTerm;
use crate::ty::{EffectInst, MonoTypeKey, SubstEnv, Ty, collect_type_facts};
use hibana_core::{Block, EffectOpId, Expr, ExprKind, HandlerArm, Param, PhysicalRep, Stmt};
use hibana_hir::{
    HirBlock, HirEffectItem, HirEnumId, HirExpr, HirExprKind, HirFnId, HirLambdaParam, HirStmt,
    HirStructId, HirType, HirTypeKind, HirWithProvision, TraitId,
};
use hibana_span::{R, Span};
use std::collections::{BTreeSet, HashMap, HashSet};

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_lambda(
        &mut self,
        params: &[HirLambdaParam],
        ret_ann: Option<&HirType>,
        body: &HirBlock,
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let exp_fn = match expected.map(Ty::unrefine) {
            Some(Ty::Fn {
                params: ep,
                ret: er,
                effects: ee,
                ..
            }) => {
                let concrete_ret = if matches!(er.unrefine(), Ty::Param(_)) {
                    None
                } else {
                    Some((**er).clone())
                };
                Some((ep.clone(), concrete_ret, ee.clone()))
            }
            _ => None,
        };
        if let Some((ref ep, _, _)) = exp_fn
            && ep.len() != params.len()
        {
            return self
                .g
                .err("無名関数の引数数が期待する型と一致しません", span);
        }

        let free_ids = collect_free_locals_in_block(
            body,
            &params.iter().map(|p| p.id).collect::<HashSet<_>>(),
        );
        let mut captures = Vec::with_capacity(free_ids.len());
        let mut inner_locals = HashMap::new();
        let mut inner_facts = Vec::new();
        for fid in free_ids {
            if let Some(oe) = self.locals.get(&fid) {
                let cap_cid = self.g.fresh_core_local();
                captures.push((
                    cap_cid,
                    oe.name.clone(),
                    oe.rep.clone(),
                    Expr::new(ExprKind::Local(oe.core_id), oe.rep.clone(), span),
                ));
                let sv = self.g.fresh_sym_var();
                let st = SymTerm::Var(sv);
                collect_type_facts(&oe.ty, &st, &mut inner_facts);
                inner_locals.insert(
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

        let mut param_tys = Vec::with_capacity(params.len());
        let mut param_reps = Vec::with_capacity(params.len());
        let mut core_params = Vec::with_capacity(params.len());

        for (i, p) in params.iter().enumerate() {
            let pty = if let Some(ann) = &p.ty {
                self.resolve_local_type(ann)?
            } else if let Some((ref ep, _, _)) = exp_fn {
                ep[i].clone()
            } else {
                return self.g.err(
                    format!(
                        "無名関数の引数 {} の型を推論できません。型注釈を付けてください",
                        p.name
                    ),
                    p.span,
                );
            };
            let sv = self.g.fresh_sym_var();
            let st = SymTerm::Var(sv);
            collect_type_facts(&pty, &st, &mut inner_facts);
            let prep = self.g.physical_rep_of_ty(&pty, &inner_facts)?;
            let cid = self.g.fresh_core_local();
            inner_locals.insert(
                p.id,
                LocalEntry {
                    core_id: cid,
                    name: p.name.clone(),
                    mutable: false,
                    ty: pty.clone(),
                    rep: prep.clone(),
                    sym: st,
                },
            );
            param_tys.push(pty);
            param_reps.push(prep.clone());
            core_params.push(Param {
                id: cid,
                name: p.name.clone(),
                rep: prep,
            });
        }

        let mut body_effs = self.g.collect_effects_in_block(body);
        if let Some((_, _, ref ee)) = exp_fn {
            body_effs.extend(ee.iter().cloned());
        }

        let explicit_ret = match ret_ann {
            Some(rt) => Some(self.resolve_local_type(rt)?),
            None => exp_fn.and_then(|(_, er, _)| er),
        };
        let explicit_ret_rep = match &explicit_ret {
            Some(rt) => Some(self.g.physical_rep_of_ty(rt, &inner_facts)?),
            None => None,
        };

        let mut inner_fc = FnChecker {
            g: self.g,
            subst: self.subst.clone(),
            self_ty: self.self_ty.clone(),
            locals: inner_locals,
            mutated_in_fn: collect_mutated_locals_block(body),
            facts: inner_facts,
            ret_ty: explicit_ret.clone().unwrap_or(Ty::Unit),
            ret_rep: explicit_ret_rep.clone().unwrap_or(PhysicalRep::Unit),
            allowed_effects: body_effs.clone(),
            named_aliases: HashMap::new(),
            loop_depth: 0,
            exit_target: None,
        };

        let exp_pair = explicit_ret.as_ref().zip(explicit_ret_rep.as_ref());
        let (body_blk, body_ty, _) = inner_fc.check_block(body, exp_pair, body.span)?;
        let final_ret_ty = explicit_ret.unwrap_or(body_ty);
        let final_ret_rep = if body_blk.rep == PhysicalRep::Never {
            self.g.physical_rep_of_ty(&final_ret_ty, &self.facts)?
        } else {
            body_blk.rep.clone()
        };
        let takes_ctx = !body_effs.is_empty();
        let fn_rep = PhysicalRep::Fn {
            params: param_reps,
            ret: Box::new(final_ret_rep.clone()),
            takes_ctx,
        };

        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::Closure {
                    captures,
                    params: core_params,
                    ret: final_ret_rep,
                    takes_ctx,
                    body: body_blk,
                },
                fn_rep,
                span,
            ),
            ty: Ty::Fn {
                params: param_tys,
                ret: Box::new(final_ret_ty),
                effects: body_effs,
                effect_params: BTreeSet::new(),
            },
            sym: self.g.fresh_opaque(),
        })
    }

    pub(crate) fn check_with(
        &mut self,
        provisions: &[HirWithProvision],
        body: &HirBlock,
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let handler_id = self.g.fresh_handler_id();

        let saved_allowed = self.allowed_effects.clone();
        for p in provisions {
            self.allowed_effects.insert(EffectInst {
                trait_id: p.trait_id.0,
                type_args: Vec::new(),
            });
        }
        let exp_pair = match expected {
            Some(t) => Some((t, self.g.physical_rep_of_ty(t, &self.facts)?)),
            None => None,
        };
        let exp_ref = exp_pair.as_ref().map(|(t, r)| (*t, r));
        let (mut body_blk, body_ty, body_sym) = self.check_block(body, exp_ref, body.span)?;
        self.allowed_effects = saved_allowed;

        let handle_ty = expected.cloned().unwrap_or(body_ty);
        let mut handle_rep = if let Some((_, r)) = exp_pair {
            r
        } else if body_blk.rep == PhysicalRep::Never {
            self.g.physical_rep_of_ty(&handle_ty, &self.facts)?
        } else {
            body_blk.rep.clone()
        };

        let mut arms = Vec::new();
        let mut exit_tys = Vec::new();
        for p in provisions {
            let htr = self.g.traits_hir[&p.trait_id];
            if let HirExprKind::Lambda {
                params: lparams,
                ret: lret,
                body: lbody,
            } = &p.handler.kind
            {
                if htr.methods.len() != 1 {
                    return self.g.err(
                        format!(
                            "トレイト {} はメソッドが複数あるため無名関数では提供できません",
                            htr.name
                        ),
                        p.span,
                    );
                }
                let tm = &htr.methods[0];
                if lparams.len() != tm.params.len() {
                    return self.g.err(
                        "ハンドラ無名関数の引数数がトレイト宣言と一致しません",
                        p.span,
                    );
                }

                let mut tr_subst = self.subst.clone();
                if !htr.type_params.is_empty() {
                    self.infer_trait_provision_args(p.trait_id, body, lbody, &mut tr_subst)?;
                }

                let free_ids = collect_free_locals_in_block(
                    lbody,
                    &lparams.iter().map(|lp| lp.id).collect::<HashSet<_>>(),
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
                            Expr::new(ExprKind::Local(oe.core_id), oe.rep.clone(), p.span),
                        ));
                        let sv = self.g.fresh_sym_var();
                        let st = SymTerm::Var(sv);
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

                let mut arm_params = Vec::with_capacity(lparams.len());
                for (lp, (_, _, tm_pty_hir)) in lparams.iter().zip(&tm.params) {
                    let expected_pty =
                        self.g
                            .resolve_type(tm_pty_hir, &tr_subst, None, &HashMap::new())?;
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
                    let st = SymTerm::Var(sv);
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
                    arm_params.push(Param {
                        id: cid,
                        name: lp.name.clone(),
                        rep: prep,
                    });
                }

                let tm_ret_ty = self
                    .g
                    .resolve_type(&tm.ret, &tr_subst, None, &HashMap::new())?;
                if let Some(ann_ret) = lret {
                    let r = self.resolve_local_type(ann_ret)?;
                    self.g
                        .verify_base_compatible(r.unrefine(), tm_ret_ty.unrefine(), p.span)?;
                }
                let arm_ret_rep = self.g.physical_rep_of_ty(&tm_ret_ty, &arm_facts)?;
                let exit_expected = if handle_ty == Ty::Never {
                    expected.cloned()
                } else {
                    Some(handle_ty.clone())
                };

                let mut arm_fc = FnChecker {
                    g: self.g,
                    subst: tr_subst,
                    self_ty: self.self_ty.clone(),
                    locals: arm_locals,
                    mutated_in_fn: collect_mutated_locals_block(lbody),
                    facts: arm_facts,
                    ret_ty: tm_ret_ty.clone(),
                    ret_rep: arm_ret_rep.clone(),
                    allowed_effects: self.allowed_effects.clone(),
                    named_aliases: self.named_aliases.clone(),
                    loop_depth: 0,
                    exit_target: Some((handler_id, exit_expected, Vec::new())),
                };
                let exp_arm = if matches!(tm_ret_ty, Ty::Param(_)) {
                    None
                } else {
                    Some((&tm_ret_ty, &arm_ret_rep))
                };
                let (arm_blk, inferred_arm_ty, _) =
                    arm_fc.check_block(lbody, exp_arm, lbody.span)?;
                if let Some((_, _, collected)) = arm_fc.exit_target {
                    exit_tys.extend(collected);
                }
                let final_arm_rep = if matches!(tm_ret_ty, Ty::Param(_)) {
                    self.g.physical_rep_of_ty(&inferred_arm_ty, &self.facts)?
                } else {
                    arm_ret_rep
                };

                arms.push(HandlerArm {
                    op: EffectOpId::new(format!("{}::{}", htr.name, tm.name)),
                    captures,
                    params: arm_params,
                    ret: final_arm_rep,
                    body: arm_blk,
                    span: p.span,
                });
            } else {
                let h_val = self.check_expr(&p.handler, None)?;
                let val_rep = h_val.core.rep.clone();
                let val_expr = h_val.core;

                let mut found_imp = None;
                for (imp_idx, imp) in self.g.hir.impls.iter().enumerate() {
                    if imp.trait_id != p.trait_id {
                        continue;
                    }
                    let mut imp_subst = SubstEnv::default();
                    if self.g.match_hir_type_pattern(
                        &imp.target_ty,
                        h_val.ty.unrefine(),
                        &mut imp_subst,
                    )? {
                        let mut tr_subst = SubstEnv::default();
                        for (tp, ta_hir) in htr.type_params.iter().zip(&imp.trait_args) {
                            let r = self.g.resolve_type(
                                ta_hir,
                                &imp_subst,
                                Some(&h_val.ty),
                                &HashMap::new(),
                            )?;
                            tr_subst.types.insert(tp.id, r);
                        }
                        found_imp = Some((imp_idx, imp_subst, tr_subst));
                        break;
                    }
                }
                let Some((imp_idx, imp_subst, tr_subst)) = found_imp else {
                    let tname = &htr.name;
                    let vname = h_val
                        .ty
                        .display_name(&self.g.struct_names, &self.g.enum_names);
                    return self.g.err(
                        format!("型 {vname} にトレイト {tname} の実装がありません"),
                        p.span,
                    );
                };

                let shared_cap_id = self.g.fresh_core_local();
                let mut first_arm = true;
                for tm in &htr.methods {
                    let sig = self.g.ensure_mono_impl_method(
                        imp_idx, &tm.name, &h_val.ty, &imp_subst, &tr_subst, p.span,
                    )?;
                    for eff in &sig.effects {
                        self.require_effect(TraitId(eff.trait_id), None, p.span)?;
                    }
                    let cap_local = if first_arm {
                        first_arm = false;
                        shared_cap_id
                    } else {
                        self.g.fresh_core_local()
                    };
                    let mut arm_params = Vec::with_capacity(sig.param_reps.len() - 1);
                    let mut call_args = Vec::with_capacity(sig.param_reps.len());
                    call_args.push(cast_expr_rep(
                        Expr::new(ExprKind::Local(cap_local), val_rep.clone(), p.span),
                        &sig.param_reps[0],
                        p.span,
                    ));
                    for (idx, prep) in sig.param_reps.iter().skip(1).enumerate() {
                        let pid = self.g.fresh_core_local();
                        arm_params.push(Param {
                            id: pid,
                            name: format!("p{idx}"),
                            rep: prep.clone(),
                        });
                        call_args.push(Expr::new(ExprKind::Local(pid), prep.clone(), p.span));
                    }
                    let call_expr = Expr::new(
                        ExprKind::CallDirect {
                            callee: sig.core_id,
                            args: call_args,
                        },
                        sig.ret_rep.clone(),
                        p.span,
                    );
                    let arm_body = if sig.ret_rep == PhysicalRep::Unit {
                        Block {
                            stmts: vec![Stmt::Expr(call_expr)],
                            tail: None,
                            rep: PhysicalRep::Unit,
                        }
                    } else {
                        Block {
                            stmts: Vec::new(),
                            tail: Some(Box::new(call_expr)),
                            rep: sig.ret_rep.clone(),
                        }
                    };
                    arms.push(HandlerArm {
                        op: EffectOpId::new(format!("{}::{}", htr.name, tm.name)),
                        captures: vec![(
                            cap_local,
                            "self".into(),
                            val_rep.clone(),
                            val_expr.clone(),
                        )],
                        params: arm_params,
                        ret: sig.ret_rep,
                        body: arm_body,
                        span: p.span,
                    });
                }
            }
        }

        let final_ty = if handle_ty == Ty::Never
            && let Some(first_exit_ty) = exit_tys.first()
        {
            handle_rep = self.g.physical_rep_of_ty(first_exit_ty, &self.facts)?;
            first_exit_ty.clone()
        } else {
            handle_ty
        };

        body_blk = cast_block_rep(body_blk, &handle_rep, body.span);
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
            sym: body_sym,
        })
    }

    fn infer_trait_provision_args(
        &mut self,
        trait_id: TraitId,
        with_body: &HirBlock,
        handler_body: &HirBlock,
        tr_subst: &mut SubstEnv,
    ) -> R<()> {
        let htr = self.g.traits_hir[&trait_id];
        let tm = &htr.methods[0];
        if let HirTypeKind::Param(tp) = tm.ret.kind
            && !tr_subst.types.contains_key(&tp)
            && let Some(tail) = &handler_body.tail
            && !matches!(tail.kind, HirExprKind::Exit(_))
            && let Ok(checked) = self.check_expr(tail, None)
        {
            tr_subst.types.insert(tp, checked.ty);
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
            && let Some((_, _, phty)) = tm.params.first()
            && let Ok(checked_arg) = self.check_expr(eff_arg, None)
        {
            let _ = self
                .g
                .match_hir_type_pattern(phty, checked_arg.ty.unrefine(), tr_subst)?;
        }
        for tp in &htr.type_params {
            tr_subst.types.entry(tp.id).or_insert(Ty::Str);
        }
        Ok(())
    }
}

pub(crate) fn find_effect_call_arg_in_block(b: &HirBlock, target_tid: TraitId) -> Option<&HirExpr> {
    for s in &b.stmts {
        let hit = match s {
            HirStmt::Let { init, .. }
            | HirStmt::LetPat { init, .. }
            | HirStmt::Assign { value: init, .. } => {
                find_effect_call_arg_expr_in_expr(init, target_tid)
            }
            HirStmt::While { cond, body, .. } => {
                find_effect_call_arg_expr_in_expr(cond, target_tid)
                    .or_else(|| find_effect_call_arg_in_block(body, target_tid))
            }
            HirStmt::Return { value: Some(v), .. } => {
                find_effect_call_arg_expr_in_expr(v, target_tid)
            }
            HirStmt::Expr(e) => find_effect_call_arg_expr_in_expr(e, target_tid),
            _ => None,
        };
        if hit.is_some() {
            return hit;
        }
    }
    b.tail
        .as_deref()
        .and_then(|t| find_effect_call_arg_expr_in_expr(t, target_tid))
}

pub(crate) fn find_effect_call_arg_expr_in_expr(
    e: &HirExpr,
    target_tid: TraitId,
) -> Option<&HirExpr> {
    match &e.kind {
        HirExprKind::CallEffect { trait_id, args, .. } if *trait_id == target_tid => args.first(),
        HirExprKind::Lambda { body, .. } | HirExprKind::Block(body) => {
            find_effect_call_arg_in_block(body, target_tid)
        }
        HirExprKind::Unary { expr: x, .. }
        | HirExprKind::Field { base: x, .. }
        | HirExprKind::Try(x)
        | HirExprKind::Exit(x) => find_effect_call_arg_expr_in_expr(x, target_tid),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => find_effect_call_arg_expr_in_expr(lhs, target_tid)
            .or_else(|| find_effect_call_arg_expr_in_expr(rhs, target_tid)),
        HirExprKind::Array(xs)
        | HirExprKind::EnumLit { fields: xs, .. }
        | HirExprKind::CallBuiltin { args: xs, .. }
        | HirExprKind::CallFn { args: xs, .. }
        | HirExprKind::CallEffect { args: xs, .. } => xs
            .iter()
            .find_map(|x| find_effect_call_arg_expr_in_expr(x, target_tid)),
        HirExprKind::StructLit { fields, .. } => fields
            .iter()
            .find_map(|(_, f)| find_effect_call_arg_expr_in_expr(f, target_tid)),
        HirExprKind::MethodCall { receiver, args, .. } => {
            find_effect_call_arg_expr_in_expr(receiver, target_tid).or_else(|| {
                args.iter()
                    .find_map(|a| find_effect_call_arg_expr_in_expr(a, target_tid))
            })
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => find_effect_call_arg_expr_in_expr(cond, target_tid)
            .or_else(|| find_effect_call_arg_in_block(then_branch, target_tid))
            .or_else(|| {
                else_branch
                    .as_deref()
                    .and_then(|els| find_effect_call_arg_expr_in_expr(els, target_tid))
            }),
        HirExprKind::Match { scrutinee, arms } => {
            find_effect_call_arg_expr_in_expr(scrutinee, target_tid).or_else(|| {
                arms.iter()
                    .find_map(|a| find_effect_call_arg_expr_in_expr(&a.body, target_tid))
            })
        }
        HirExprKind::With { provisions, body } => {
            if provisions.iter().any(|p| p.trait_id == target_tid) {
                None
            } else {
                find_effect_call_arg_in_block(body, target_tid)
            }
        }
        _ => None,
    }
}

pub(crate) fn recover_ty_from_mono_key(mk: &MonoTypeKey) -> Option<Ty> {
    match mk {
        MonoTypeKey::Unit => Some(Ty::Unit),
        MonoTypeKey::Bool => Some(Ty::Bool),
        MonoTypeKey::Int(_) => Some(Ty::Int),
        MonoTypeKey::Float => Some(Ty::Float),
        MonoTypeKey::Str => Some(Ty::Str),
        MonoTypeKey::Never => Some(Ty::Never),
        MonoTypeKey::Vec(inner) => Some(Ty::Vec(Box::new(recover_ty_from_mono_key(inner)?))),
        MonoTypeKey::Ref(inner) => Some(Ty::Ref(Box::new(recover_ty_from_mono_key(inner)?))),
        MonoTypeKey::Struct(sid, args) => {
            let mut rargs = Vec::with_capacity(args.len());
            for a in args {
                rargs.push(recover_ty_from_mono_key(a)?);
            }
            Some(Ty::Struct(HirStructId(*sid), rargs))
        }
        MonoTypeKey::Enum(eid, args) => {
            let mut rargs = Vec::with_capacity(args.len());
            for a in args {
                rargs.push(recover_ty_from_mono_key(a)?);
            }
            Some(Ty::Enum(HirEnumId(*eid), rargs))
        }
        MonoTypeKey::Fn { .. } => None,
    }
}

fn collect_called_fns_in_block(b: &HirBlock, out: &mut Vec<HirFnId>) {
    for s in &b.stmts {
        match s {
            HirStmt::Let { init, .. }
            | HirStmt::LetPat { init, .. }
            | HirStmt::Assign { value: init, .. } => collect_called_fns_in_expr(init, out),
            HirStmt::While { cond, body, .. } => {
                collect_called_fns_in_expr(cond, out);
                collect_called_fns_in_block(body, out);
            }
            HirStmt::Return { value: Some(v), .. } => collect_called_fns_in_expr(v, out),
            HirStmt::Expr(e) => collect_called_fns_in_expr(e, out),
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        collect_called_fns_in_expr(t, out);
    }
}

fn collect_called_fns_in_expr(e: &HirExpr, out: &mut Vec<HirFnId>) {
    match &e.kind {
        HirExprKind::CallFn { callee, args, .. } => {
            if !out.contains(callee) {
                out.push(*callee);
            }
            for a in args {
                collect_called_fns_in_expr(a, out);
            }
        }
        HirExprKind::Unary { expr: x, .. }
        | HirExprKind::Field { base: x, .. }
        | HirExprKind::Try(x)
        | HirExprKind::Exit(x) => collect_called_fns_in_expr(x, out),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_called_fns_in_expr(lhs, out);
            collect_called_fns_in_expr(rhs, out);
        }
        HirExprKind::Array(xs)
        | HirExprKind::EnumLit { fields: xs, .. }
        | HirExprKind::CallBuiltin { args: xs, .. }
        | HirExprKind::CallEffect { args: xs, .. } => {
            for x in xs {
                collect_called_fns_in_expr(x, out);
            }
        }
        HirExprKind::StructLit { fields, .. } => {
            for (_, f) in fields {
                collect_called_fns_in_expr(f, out);
            }
        }
        HirExprKind::MethodCall { receiver, args, .. } => {
            collect_called_fns_in_expr(receiver, out);
            for a in args {
                collect_called_fns_in_expr(a, out);
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_called_fns_in_expr(cond, out);
            collect_called_fns_in_block(then_branch, out);
            if let Some(els) = else_branch {
                collect_called_fns_in_expr(els, out);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_called_fns_in_expr(scrutinee, out);
            for arm in arms {
                collect_called_fns_in_expr(&arm.body, out);
            }
        }
        HirExprKind::Block(b) => collect_called_fns_in_block(b, out),
        HirExprKind::With { provisions, body } => {
            for p in provisions {
                collect_called_fns_in_expr(&p.handler, out);
            }
            collect_called_fns_in_block(body, out);
        }
        _ => {}
    }
}
