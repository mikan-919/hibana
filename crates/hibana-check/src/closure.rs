//! 値キャプチャ無名関数 `{ x -> ... }` の検査・Core IR 変換および効果引数逆引きヘルパ。

use crate::effects::{collect_free_locals_in_block, collect_mutated_locals_block};
use crate::mono::{CheckedExpr, FnChecker, LocalEntry};
use crate::smt::SymTerm;
use crate::try_fail::{auto_caught_fail_error_ty, wrap_auto_fail_handler};
use crate::ty::{EffectInst, MonoTypeKey, Ty, collect_type_facts};
use hibana_core::{Expr, ExprKind, Param, PhysicalRep};
use hibana_hir::{
    BUILTIN_FAIL_TRAIT, HirBlock, HirEnumId, HirExpr, HirExprKind, HirFnId, HirLambdaParam,
    HirStmt, HirStructId, HirType, TraitId,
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

        let mut outer_muts = self.outer_mutable_locals.clone();
        for (lid, entry) in &self.locals {
            if entry.mutable {
                outer_muts.insert(*lid);
            }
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
                let st = if *oe.ty.unrefine() == Ty::Float {
                    SymTerm::FloatVar(sv)
                } else {
                    SymTerm::Var(sv)
                };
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
            let st = if *pty.unrefine() == Ty::Float {
                SymTerm::FloatVar(sv)
            } else {
                SymTerm::Var(sv)
            };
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
        let explicit_auto_catch = explicit_ret
            .as_ref()
            .and_then(|rt| auto_caught_fail_error_ty(rt, self.g.hir));

        let mut inner_allowed = body_effs.clone();
        if let Some(ref err_ty) = explicit_auto_catch {
            let err_rep = self.g.physical_rep_of_ty(err_ty, &inner_facts)?;
            inner_allowed.insert(EffectInst {
                trait_id: BUILTIN_FAIL_TRAIT.0,
                type_args: vec![MonoTypeKey::from_ty_and_rep(err_ty, &err_rep)],
            });
        }

        let mut inner_fc = FnChecker {
            g: self.g,
            subst: self.subst.clone(),
            self_ty: self.self_ty.clone(),
            locals: inner_locals,
            mutated_in_fn: collect_mutated_locals_block(body),
            outer_mutable_locals: outer_muts,
            facts: inner_facts,
            ret_ty: explicit_ret.clone().unwrap_or(Ty::Unit),
            ret_rep: explicit_ret_rep.clone().unwrap_or(PhysicalRep::Unit),
            allowed_effects: inner_allowed,
            named_aliases: HashMap::new(),
            loop_depth: 0,
            exit_target: None,
            allow_any_fail: explicit_auto_catch.is_none(),
            recorded_fails: Vec::new(),
        };

        let exp_pair = explicit_ret.as_ref().zip(explicit_ret_rep.as_ref());
        let (mut body_blk, body_ty, _) = inner_fc.check_block(body, exp_pair, body.span)?;
        let recorded_fails = std::mem::take(&mut inner_fc.recorded_fails);

        let final_ret_ty = explicit_ret.unwrap_or(body_ty);
        let final_ret_rep = if body_blk.rep == PhysicalRep::Never {
            self.g.physical_rep_of_ty(&final_ret_ty, &self.facts)?
        } else {
            body_blk.rep.clone()
        };

        // 未型付け収集の空引数 Fail プレースホルダを一旦除去し、自動捕捉または具体 `Fail<E>` に正規化する
        body_effs.retain(|e| !(e.trait_id == BUILTIN_FAIL_TRAIT.0 && e.type_args.is_empty()));
        if let Some(caught_err) = auto_caught_fail_error_ty(&final_ret_ty, self.g.hir)
            && recorded_fails
                .iter()
                .all(|rf| rf.unrefine() == caught_err.unrefine())
        {
            body_blk =
                wrap_auto_fail_handler(self.g, body_blk, &final_ret_ty, &final_ret_rep, span)?;
            let caught_rep = self.g.physical_rep_of_ty(&caught_err, &self.facts)?;
            let caught_key = MonoTypeKey::from_ty_and_rep(&caught_err, &caught_rep);
            body_effs.retain(|e| {
                !(e.trait_id == BUILTIN_FAIL_TRAIT.0 && e.type_args == [caught_key.clone()])
            });
        } else {
            for rf in &recorded_fails {
                let err_rep = self.g.physical_rep_of_ty(rf, &self.facts)?;
                body_effs.insert(EffectInst {
                    trait_id: BUILTIN_FAIL_TRAIT.0,
                    type_args: vec![MonoTypeKey::from_ty_and_rep(rf, &err_rep)],
                });
            }
        }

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
        HirExprKind::TryBlock(body) => {
            if target_tid == BUILTIN_FAIL_TRAIT {
                None
            } else {
                find_effect_call_arg_in_block(body, target_tid)
            }
        }
        HirExprKind::Propagate { expr: x, err_map } => {
            find_effect_call_arg_expr_in_expr(x, target_tid).or_else(|| {
                err_map
                    .as_ref()
                    .and_then(|m| find_effect_call_arg_in_block(&m.body, target_tid))
            })
        }
        HirExprKind::Unary { expr: x, .. }
        | HirExprKind::Field { base: x, .. }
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

pub(crate) fn collect_called_fns_in_block(b: &HirBlock, out: &mut Vec<HirFnId>) {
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
        HirExprKind::Propagate { expr: x, err_map } => {
            collect_called_fns_in_expr(x, out);
            if let Some(m) = err_map {
                collect_called_fns_in_block(&m.body, out);
            }
        }
        HirExprKind::TryBlock(b) => collect_called_fns_in_block(b, out),
        HirExprKind::Unary { expr: x, .. }
        | HirExprKind::Field { base: x, .. }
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
                for arm in &p.arms {
                    collect_called_fns_in_block(&arm.body, out);
                }
            }
            collect_called_fns_in_block(body, out);
        }
        _ => {}
    }
}
