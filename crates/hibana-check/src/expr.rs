//! 式の型検査ディスパッチ、リテラル、配列、構造体・列挙体構築式、フィールド・添字参照。

use crate::mono::{CheckedExpr, FnChecker};
use crate::refine::cast_expr_rep;
use crate::smt::SymTerm;
use crate::ty::{CanonTy, EffectInst, SubstEnv, Ty, collect_type_facts, join_int_rep};
use hibana_core::{Block, CmpOp, Expr, ExprKind, IntRep, Lit, Param, PhysicalRep};
use hibana_hir::{
    BUILTIN_FAIL_TRAIT, HirEnumId, HirExpr, HirExprKind, HirStructId, HirType, TraitId, UnaryOp,
};
use hibana_span::{Error, R, Span};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

impl<'g, 'a> FnChecker<'g, 'a> {
    pub fn check_expr(&mut self, expr: &HirExpr, expected: Option<&Ty>) -> R<CheckedExpr> {
        let span = expr.span;
        match &expr.kind {
            HirExprKind::Unit => Ok(CheckedExpr {
                core: Expr::new(ExprKind::Lit(Lit::Unit), PhysicalRep::Unit, span),
                ty: Ty::Unit,
                sym: SymTerm::Int(0),
            }),
            HirExprKind::Bool(b) => Ok(CheckedExpr {
                core: Expr::new(ExprKind::Lit(Lit::Bool(*b)), PhysicalRep::Bool, span),
                ty: Ty::Bool,
                sym: SymTerm::Bool(*b),
            }),
            HirExprKind::Int(n) => {
                let sym = SymTerm::Int(i128::from(*n));
                let target_rep = match expected {
                    Some(exp) if *exp.unrefine() == Ty::Int => {
                        match self.g.physical_rep_of_ty(exp, &self.facts)? {
                            PhysicalRep::Int(r) if r.contains(*n) => r,
                            _ => IntRep::from_bounds(*n, *n),
                        }
                    }
                    _ => IntRep::from_bounds(*n, *n),
                };
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::Lit(Lit::Int(*n)),
                        PhysicalRep::Int(target_rep),
                        span,
                    ),
                    ty: Ty::Int,
                    sym,
                })
            }
            HirExprKind::Float(x) => Ok(CheckedExpr {
                core: Expr::new(ExprKind::Lit(Lit::Float(*x)), PhysicalRep::Float64, span),
                ty: Ty::Float,
                sym: SymTerm::float(*x),
            }),
            HirExprKind::Str(s) => {
                let char_len = s.chars().count() as i128;
                let sym = SymTerm::Str(s.as_str().into());
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(sym.clone())),
                    SymTerm::Int(char_len),
                ));
                Ok(CheckedExpr {
                    core: Expr::new(ExprKind::Lit(Lit::Str(s.clone())), PhysicalRep::Str, span),
                    ty: Ty::Str,
                    sym,
                })
            }
            HirExprKind::Local(id) => {
                let entry = self
                    .locals
                    .get(id)
                    .cloned()
                    .ok_or_else(|| Error::new("未定義の局所変数").at(span))?;
                Ok(CheckedExpr {
                    core: Expr::new(ExprKind::Local(entry.core_id), entry.rep, span),
                    ty: entry.ty,
                    sym: entry.sym,
                })
            }
            HirExprKind::FnRef(fn_id) => {
                let sig = self.g.ensure_mono_fn(*fn_id, &[], &[], span)?;
                let hfn = self.g.fns_hir[fn_id];
                let mut params = Vec::with_capacity(sig.param_tys.len());
                let mut call_args = Vec::with_capacity(sig.param_tys.len());
                for (hp, prep) in hfn.params.iter().zip(&sig.param_reps) {
                    let cid = self.g.fresh_core_local();
                    params.push(Param {
                        id: cid,
                        name: hp.name.clone(),
                        rep: prep.clone(),
                    });
                    call_args.push(Expr::new(ExprKind::Local(cid), prep.clone(), span));
                }
                let takes_ctx = !sig.effects.is_empty();
                let fn_rep = PhysicalRep::Fn {
                    params: sig.param_reps,
                    ret: Box::new(sig.ret_rep.clone()),
                    takes_ctx,
                };
                let call = Expr::new(
                    ExprKind::CallDirect {
                        callee: sig.core_id,
                        args: call_args,
                    },
                    sig.ret_rep.clone(),
                    span,
                );
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::Closure {
                            captures: Vec::new(),
                            params,
                            ret: sig.ret_rep.clone(),
                            takes_ctx,
                            body: Block {
                                stmts: Vec::new(),
                                tail: Some(Box::new(call)),
                                rep: sig.ret_rep,
                            },
                        },
                        fn_rep,
                        span,
                    ),
                    ty: Ty::Fn {
                        params: sig.param_tys,
                        ret: Box::new(sig.ret_ty),
                        effects: sig.effects,
                        effect_params: BTreeSet::new(),
                    },
                    sym: self.g.fresh_opaque(),
                })
            }
            HirExprKind::Unary { op, expr: inner } => {
                let c = self.check_expr(inner, None)?;
                match op {
                    UnaryOp::Not => {
                        let b_sym = c.sym.clone();
                        let core_in =
                            self.coerce_to(c, &Ty::Bool, &PhysicalRep::Bool, inner.span)?;
                        Ok(CheckedExpr {
                            core: Expr::new(
                                ExprKind::Not(Box::new(core_in)),
                                PhysicalRep::Bool,
                                span,
                            ),
                            ty: Ty::Bool,
                            sym: SymTerm::not(b_sym),
                        })
                    }
                    UnaryOp::Neg => match c.ty.unrefine() {
                        Ty::Int => {
                            let res_sym = SymTerm::neg(c.sym.clone());
                            let (rep, mode) = self.g.select_int_rep_and_mode(&self.facts, &res_sym);
                            let in_cast = cast_expr_rep(c.core, &PhysicalRep::Int(rep), inner.span);
                            Ok(CheckedExpr {
                                core: Expr::new(
                                    ExprKind::IntNeg {
                                        expr: Box::new(in_cast),
                                        mode,
                                    },
                                    PhysicalRep::Int(rep),
                                    span,
                                ),
                                ty: Ty::Int,
                                sym: res_sym,
                            })
                        }
                        Ty::Float => {
                            let res_sym = SymTerm::neg(c.sym.clone());
                            let in_core =
                                self.coerce_to(c, &Ty::Float, &PhysicalRep::Float64, inner.span)?;
                            Ok(CheckedExpr {
                                core: Expr::new(
                                    ExprKind::FloatNeg(Box::new(in_core)),
                                    PhysicalRep::Float64,
                                    span,
                                ),
                                ty: Ty::Float,
                                sym: res_sym,
                            })
                        }
                        _ => self
                            .g
                            .err("単項 '-' は int または float にのみ使えます", span),
                    },
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => self.check_binary(*op, lhs, rhs, span),
            HirExprKind::Propagate {
                expr: inner,
                err_map,
            } => self.check_propagate(inner, err_map.as_ref(), span),
            HirExprKind::TryBlock(b) => self.check_try_block(b, expected, span),
            HirExprKind::Array(elems) => self.check_array_expr(elems, expected, span),
            HirExprKind::Index { base, index } => {
                let c_vec = self.check_expr(base, None)?;
                let Ty::Vec(elem_ty) = c_vec.ty.unrefine().clone() else {
                    return self.g.err("添字アクセスは Vec<T> にのみ使えます", span);
                };
                let PhysicalRep::Vec(elem_rep) = c_vec.core.rep.clone() else {
                    return self.g.err("内部エラー: Vec の物理表現が不正", span);
                };
                let c_idx = self.check_expr(index, None)?;
                if *c_idx.ty.unrefine() != Ty::Int {
                    return self.g.err("配列の添字には int が必要です", index.span);
                }
                let bounds_goal = SymTerm::and(
                    SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), c_idx.sym.clone()),
                    SymTerm::cmp(
                        CmpOp::Lt,
                        c_idx.sym.clone(),
                        SymTerm::Len(Rc::new(c_vec.sym.clone())),
                    ),
                );
                if !self.g.prover.prove(&self.facts, &bounds_goal) {
                    return self
                        .g
                        .err("配列の添字が範囲内であることを証明できません", span);
                }
                let res_sym = self.g.fresh_opaque();
                collect_type_facts(&elem_ty, &res_sym, &mut self.facts);
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::VecGet {
                            vec: Box::new(c_vec.core),
                            index: Box::new(c_idx.core),
                        },
                        *elem_rep,
                        span,
                    ),
                    ty: *elem_ty,
                    sym: res_sym,
                })
            }
            HirExprKind::StructLit {
                struct_id,
                type_args,
                fields,
            } => self.check_struct_lit(*struct_id, type_args, fields, expected, span),
            HirExprKind::EnumLit {
                enum_id,
                variant_index,
                type_args,
                fields,
            } => self.check_enum_lit(*enum_id, *variant_index, type_args, fields, expected, span),
            HirExprKind::Field { base, field } => {
                let c_base = self.check_expr(base, None)?;
                let Ty::Struct(sid, targs) = c_base.ty.unrefine().clone() else {
                    return self.g.err("フィールド参照は構造体にのみ使えます", span);
                };
                let st = self.g.ensure_mono_struct(sid, &targs)?;
                let (field_index, (_, fty, frep)) = st
                    .fields
                    .iter()
                    .enumerate()
                    .find(|(_, (n, _, _))| n == field)
                    .ok_or_else(|| {
                        Error::new(format!("構造体にフィールド {field} はありません")).at(span)
                    })?;
                let fsym = SymTerm::Field(Rc::new(c_base.sym), field.clone());
                collect_type_facts(fty, &fsym, &mut self.facts);
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::FieldGet {
                            base: Box::new(c_base.core),
                            struct_id: st.core_id,
                            field_index,
                        },
                        frep.clone(),
                        span,
                    ),
                    ty: fty.clone(),
                    sym: fsym,
                })
            }
            HirExprKind::MethodCall {
                from_mod,
                receiver,
                method,
                type_args,
                args,
            } => {
                self.check_method_call(*from_mod, receiver, method, type_args, args, expected, span)
            }
            HirExprKind::CallFn {
                callee,
                type_args,
                args,
            } => self.check_call_fn(*callee, type_args, args, expected, span),
            HirExprKind::CallBuiltin { builtin, args } => {
                self.check_builtin(builtin, args, expected, span)
            }
            HirExprKind::CallEffect {
                trait_id,
                type_args,
                alias,
                method,
                args,
            } => self.check_call_effect(
                *trait_id,
                type_args,
                alias.as_deref(),
                method,
                args,
                expected,
                span,
            ),
            HirExprKind::Lambda { params, ret, body } => {
                self.check_lambda(params, ret.as_ref(), body, expected, span)
            }
            HirExprKind::CallIndirect { callee, args } => {
                self.check_call_indirect(callee, args, span)
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => self.check_if_expr(cond, then_branch, else_branch.as_deref(), expected, span),
            HirExprKind::Match { scrutinee, arms } => {
                self.check_match(scrutinee, arms, expected, span)
            }
            HirExprKind::Block(b) => {
                let exp_pair = match expected {
                    Some(t) => Some((t, self.g.physical_rep_of_ty(t, &self.facts)?)),
                    None => None,
                };
                let exp_ref = exp_pair.as_ref().map(|(t, r)| (*t, r));
                let (blk, ty, sym) = self.check_block(b, exp_ref, span)?;
                let rep = blk.rep.clone();
                Ok(CheckedExpr {
                    core: Expr::new(ExprKind::Block(blk), rep, span),
                    ty,
                    sym,
                })
            }
            HirExprKind::With { provisions, body } => {
                self.check_with(provisions, body, expected, span)
            }
            HirExprKind::Exit(val_expr) => {
                let Some((hid, exp_opt, _)) = self.exit_target.clone() else {
                    return self.g.err("exit は with ハンドラの中でだけ使えます", span);
                };
                let c_val = self.check_expr(val_expr, exp_opt.as_ref())?;
                let final_val = if let Some(et) = &exp_opt {
                    let erep = self.g.physical_rep_of_ty(et, &self.facts)?;
                    self.coerce_to(c_val, et, &erep, val_expr.span)?
                } else {
                    if let Some((_, _, ref mut list)) = self.exit_target {
                        list.push(c_val.ty.clone());
                    }
                    c_val.core
                };
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::Exit {
                            handler_id: hid,
                            value: Box::new(final_val),
                        },
                        PhysicalRep::Never,
                        span,
                    ),
                    ty: Ty::Never,
                    sym: SymTerm::Bool(false),
                })
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_call_effect(
        &mut self,
        trait_id: TraitId,
        explicit_targs: &[HirType],
        alias: Option<&str>,
        method: &str,
        args: &[HirExpr],
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let htr = self.g.traits_hir[&trait_id];
        let tr_m = htr
            .methods
            .iter()
            .find(|m| m.name == method)
            .ok_or_else(|| Error::new("未定義のケイパビリティ操作").at(span))?;
        if args.len() != tr_m.params.len() {
            return self.g.err("ケイパビリティ操作の引数数が一致しません", span);
        }

        let mut tr_subst = SubstEnv::default();
        if !explicit_targs.is_empty() {
            if explicit_targs.len() != htr.type_params.len() {
                return self.g.err(
                    format!("ケイパビリティ {} の型引数数が一致しません", htr.name),
                    span,
                );
            }
            for (tp, ta) in htr.type_params.iter().zip(explicit_targs) {
                let resolved = self.resolve_local_type(ta)?;
                tr_subst.types.insert(tp.id, resolved);
            }
        } else if let Some(exp) = expected {
            let _ = self
                .g
                .match_hir_type_pattern(&tr_m.ret, exp, &mut tr_subst)?;
        }

        // 環境に同じ capability の具体インスタンスが 1 個だけある場合、引数検査用のヒント subst を用意する
        let pre_cands: Vec<Vec<CanonTy>> = if !htr.type_params.is_empty() {
            self.allowed_effects
                .iter()
                .filter(|e| {
                    e.trait_id == trait_id.0
                        && e.type_args.len() == htr.type_params.len()
                        && htr.type_params.iter().zip(&e.type_args).all(|(tp, ct)| {
                            tr_subst
                                .types
                                .get(&tp.id)
                                .is_none_or(|bound| CanonTy::from_ty(bound) == *ct)
                        })
                })
                .map(|e| e.type_args.clone())
                .collect()
        } else {
            Vec::new()
        };
        let mut arg_hint_subst = tr_subst.clone();
        if pre_cands.len() == 1 {
            for (tp, ct) in htr.type_params.iter().zip(&pre_cands[0]) {
                arg_hint_subst
                    .types
                    .entry(tp.id)
                    .or_insert_with(|| ct.to_ty());
            }
        }

        let mut checked_args = Vec::with_capacity(args.len());
        for (a, (_, _, phty)) in args.iter().zip(&tr_m.params) {
            let exp_opt = if htr.type_params.is_empty() {
                Some(
                    self.g
                        .resolve_type(phty, &tr_subst, None, &HashMap::new())?,
                )
            } else {
                self.try_partially_resolve_param_hint(phty, &arg_hint_subst)?
            };
            let ca = self.check_expr(a, exp_opt.as_ref())?;
            let _ = self.g.match_hir_type_pattern(phty, &ca.ty, &mut tr_subst)?;
            checked_args.push((ca, a.span));
        }

        // まだ未束縛のジェネリック型パラメータがあれば、有効な `allowed_effects` インスタンスから一意補完する
        if !htr.type_params.is_empty()
            && htr
                .type_params
                .iter()
                .any(|tp| !tr_subst.types.contains_key(&tp.id))
        {
            let matching_insts: Vec<Vec<CanonTy>> = self
                .allowed_effects
                .iter()
                .filter(|e| {
                    e.trait_id == trait_id.0
                        && e.type_args.len() == htr.type_params.len()
                        && htr.type_params.iter().zip(&e.type_args).all(|(tp, ct)| {
                            tr_subst
                                .types
                                .get(&tp.id)
                                .is_none_or(|bound| CanonTy::from_ty(bound) == *ct)
                        })
                })
                .map(|e| e.type_args.clone())
                .collect();
            if matching_insts.len() == 1 {
                for (tp, ct) in htr.type_params.iter().zip(&matching_insts[0]) {
                    tr_subst.types.entry(tp.id).or_insert_with(|| ct.to_ty());
                }
            } else if matching_insts.len() > 1 {
                return self.g.err(
                    format!(
                        "ジェネリックケイパビリティ {}::{method} の型引数が一意に決まりません（候補が複数あります）。型注釈または {}::{method}<型>(...) で指定してください",
                        htr.name, htr.name
                    ),
                    span,
                );
            } else if !(trait_id == BUILTIN_FAIL_TRAIT && self.allow_any_fail) {
                let has_any_trait = self
                    .allowed_effects
                    .iter()
                    .any(|e| e.trait_id == trait_id.0);
                if has_any_trait {
                    return self.g.err(
                        format!(
                            "ジェネリックケイパビリティ {}::{method} の型引数を推論できません。{}::{method}<型>(...) で指定してください",
                            htr.name, htr.name
                        ),
                        span,
                    );
                }
                self.require_effect(trait_id, alias, span)?;
            }
        }

        let mut cap_targs = Vec::with_capacity(htr.type_params.len());
        let mut raw_tr_subst = SubstEnv::default();
        for tp in &htr.type_params {
            let resolved_ty = tr_subst.types.get(&tp.id).cloned().unwrap_or(Ty::Unit);
            raw_tr_subst
                .types
                .insert(tp.id, resolved_ty.deep_unrefine());
            cap_targs.push(resolved_ty);
        }

        if trait_id == BUILTIN_FAIL_TRAIT {
            if let Some(err_ty) = cap_targs.first() {
                self.require_fail_with_error_ty(err_ty, span)?;
            } else {
                self.require_effect(trait_id, alias, span)?;
            }
        } else {
            if alias.is_some() {
                self.require_effect(trait_id, alias, span)?;
            }
            let req_inst = EffectInst {
                trait_id: trait_id.0,
                type_args: cap_targs.iter().map(CanonTy::from_ty).collect(),
            };
            self.require_effect_inst(&req_inst, span)?;
        }

        let mut core_args = Vec::with_capacity(args.len());
        for ((ca, asp), (_, _, phty)) in checked_args.into_iter().zip(&tr_m.params) {
            let pty = self
                .g
                .resolve_type(phty, &tr_subst, None, &HashMap::new())?;
            let boundary_rep = if htr.type_params.is_empty() {
                self.g.physical_rep_of_ty(&pty, &self.facts)?
            } else {
                let raw_pty = self
                    .g
                    .resolve_type(phty, &raw_tr_subst, None, &HashMap::new())?;
                self.g.physical_rep_of_ty(&raw_pty, &[])?
            };
            core_args.push(self.coerce_to(ca, &pty, &boundary_rep, asp)?);
        }
        let ret_ty = self
            .g
            .resolve_type(&tr_m.ret, &tr_subst, None, &HashMap::new())?;
        let ret_rep = self.g.physical_rep_of_ty(&ret_ty, &self.facts)?;
        let boundary_ret_rep = if htr.type_params.is_empty() {
            ret_rep.clone()
        } else {
            let raw_rty = self
                .g
                .resolve_type(&tr_m.ret, &raw_tr_subst, None, &HashMap::new())?;
            self.g.physical_rep_of_ty(&raw_rty, &[])?
        };
        let ret_sym = self.g.fresh_opaque();
        collect_type_facts(&ret_ty, &ret_sym, &mut self.facts);
        let perf_expr = Expr::new(
            ExprKind::Perform {
                op: self.g.effect_op_id(trait_id, &cap_targs, method),
                args: core_args,
            },
            boundary_ret_rep,
            span,
        );
        let final_core = self.g.coerce_expr_rep(perf_expr, &ret_rep, span);
        Ok(CheckedExpr {
            core: final_core,
            ty: ret_ty,
            sym: ret_sym,
        })
    }

    fn check_call_indirect(
        &mut self,
        callee: &HirExpr,
        args: &[HirExpr],
        span: Span,
    ) -> R<CheckedExpr> {
        let c_fn = self.check_expr(callee, None)?;
        let Ty::Fn {
            params: p_tys,
            ret: r_ty,
            effects: fn_effs,
            ..
        } = c_fn.ty.unrefine().clone()
        else {
            return self.g.err("関数でない値は呼び出せません", callee.span);
        };
        if args.len() != p_tys.len() {
            return self.g.err("関数呼び出しの引数数が一致しません", span);
        }
        for eff in &fn_effs {
            self.require_effect_inst(eff, span)?;
        }
        let PhysicalRep::Fn {
            params: p_reps,
            ret: r_rep,
            ..
        } = c_fn.core.rep.clone()
        else {
            return self.g.err("内部エラー: 関数型の物理表現が不正", span);
        };
        let mut core_args = Vec::with_capacity(args.len());
        for ((a, pty), prep) in args.iter().zip(&p_tys).zip(&p_reps) {
            let ca = self.check_expr(a, Some(pty))?;
            core_args.push(self.coerce_to(ca, pty, prep, a.span)?);
        }
        let sym = self.g.fresh_opaque();
        collect_type_facts(&r_ty, &sym, &mut self.facts);
        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::CallIndirect {
                    callee: Box::new(c_fn.core),
                    args: core_args,
                },
                *r_rep,
                span,
            ),
            ty: *r_ty,
            sym,
        })
    }

    fn check_array_expr(
        &mut self,
        elems: &[HirExpr],
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let exp_elem_ty = match expected.map(Ty::unrefine) {
            Some(Ty::Vec(inner)) => Some(inner.as_ref()),
            _ => None,
        };
        if elems.is_empty() {
            let elem_ty = exp_elem_ty.cloned().ok_or_else(|| {
                Error::new("空配列 [] の要素型を推論できません。型注釈を付けてください").at(span)
            })?;
            let elem_rep = self.g.physical_rep_of_ty(&elem_ty, &self.facts)?;
            let arr_sym = self.g.fresh_opaque();
            self.facts.push(SymTerm::cmp(
                CmpOp::Eq,
                SymTerm::Len(Rc::new(arr_sym.clone())),
                SymTerm::Int(0),
            ));
            return Ok(CheckedExpr {
                core: Expr::new(
                    ExprKind::VecLit {
                        elem_rep: elem_rep.clone(),
                        elems: Vec::new(),
                    },
                    PhysicalRep::Vec(Box::new(elem_rep)),
                    span,
                ),
                ty: Ty::Vec(Box::new(elem_ty)),
                sym: arr_sym,
            });
        }
        let mut checked_elems = Vec::with_capacity(elems.len());
        for e in elems {
            checked_elems.push(self.check_expr(e, exp_elem_ty)?);
        }
        let elem_ty = if let Some(et) = exp_elem_ty {
            et.clone()
        } else {
            checked_elems[0].ty.unrefine().clone()
        };
        let elem_rep = if let Some(et) = exp_elem_ty {
            self.g.physical_rep_of_ty(et, &self.facts)?
        } else if *elem_ty.unrefine() == Ty::Int {
            let mut widest = IntRep::UInt8;
            for ce in &checked_elems {
                let r = ce.core.rep.as_int().unwrap_or(IntRep::Int64);
                widest = join_int_rep(widest, r);
            }
            PhysicalRep::Int(widest)
        } else {
            self.g.physical_rep_of_ty(&elem_ty, &self.facts)?
        };

        let count = checked_elems.len() as i128;
        let mut core_elems = Vec::with_capacity(checked_elems.len());
        for (ce, src_e) in checked_elems.into_iter().zip(elems) {
            core_elems.push(self.coerce_to(ce, &elem_ty, &elem_rep, src_e.span)?);
        }
        let arr_sym = self.g.fresh_opaque();
        self.facts.push(SymTerm::cmp(
            CmpOp::Eq,
            SymTerm::Len(Rc::new(arr_sym.clone())),
            SymTerm::Int(count),
        ));
        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::VecLit {
                    elem_rep: elem_rep.clone(),
                    elems: core_elems,
                },
                PhysicalRep::Vec(Box::new(elem_rep)),
                span,
            ),
            ty: Ty::Vec(Box::new(elem_ty)),
            sym: arr_sym,
        })
    }

    fn check_struct_lit(
        &mut self,
        struct_id: HirStructId,
        explicit_targs: &[HirType],
        fields: &[(String, HirExpr)],
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let hst = self.g.structs_hir[&struct_id];
        if fields.len() != hst.fields.len() {
            return self.g.err(
                format!("構造体 {} のフィールド数が一致しません", hst.name),
                span,
            );
        }
        let mut subst = SubstEnv::default();
        if !explicit_targs.is_empty() {
            if explicit_targs.len() != hst.type_params.len() {
                return self.g.err("構造体の型引数数が一致しません", span);
            }
            for (tp, ta) in hst.type_params.iter().zip(explicit_targs) {
                let r = self.resolve_local_type(ta)?;
                subst.types.insert(tp.id, r);
            }
        } else if let Some(Ty::Struct(esid, etargs)) = expected.map(Ty::unrefine)
            && *esid == struct_id
        {
            for (tp, ta) in hst.type_params.iter().zip(etargs) {
                subst.types.insert(tp.id, ta.clone());
            }
        }

        let mut evaluated: HashMap<String, (CheckedExpr, Span)> = HashMap::new();
        for (fname, fexpr) in fields {
            let Some((_, decl_hty)) = hst.fields.iter().find(|(n, _)| n == fname) else {
                return self.g.err(
                    format!("構造体 {} にフィールド {fname} はありません", hst.name),
                    fexpr.span,
                );
            };
            let exp_fty = if subst.types.len() == hst.type_params.len() {
                Some(
                    self.g
                        .resolve_type(decl_hty, &subst, None, &HashMap::new())?,
                )
            } else {
                None
            };
            let ce = self.check_expr(fexpr, exp_fty.as_ref())?;
            let _ = self
                .g
                .match_hir_type_pattern(decl_hty, &ce.ty, &mut subst)?;
            if evaluated.insert(fname.clone(), (ce, fexpr.span)).is_some() {
                return self
                    .g
                    .err(format!("フィールド {fname} が重複しています"), fexpr.span);
            }
        }

        let mut targs = Vec::with_capacity(hst.type_params.len());
        for tp in &hst.type_params {
            let Some(t) = subst.types.get(&tp.id).cloned() else {
                return self.g.err("構造体の型引数を推論できません", span);
            };
            targs.push(t);
        }
        let mono_st = self.g.ensure_mono_struct(struct_id, &targs)?;
        let st_sym = self.g.fresh_opaque();
        let mut ordered_core = Vec::with_capacity(mono_st.fields.len());
        for (decl_name, decl_ty, decl_rep) in &mono_st.fields {
            let (ce, fsp) = evaluated.remove(decl_name).unwrap();
            let fsym = ce.sym.clone();
            let coerced = self.coerce_to(ce, decl_ty, decl_rep, fsp)?;
            if matches!(decl_ty.unrefine(), Ty::Int | Ty::Bool) {
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Field(Rc::new(st_sym.clone()), decl_name.clone()),
                    fsym,
                ));
            }
            ordered_core.push(coerced);
        }
        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::StructLit {
                    struct_id: mono_st.core_id,
                    fields: ordered_core,
                },
                PhysicalRep::Struct(mono_st.core_id),
                span,
            ),
            ty: Ty::Struct(struct_id, targs),
            sym: st_sym,
        })
    }

    fn check_enum_lit(
        &mut self,
        enum_id: HirEnumId,
        variant_index: usize,
        explicit_targs: &[HirType],
        fields: &[HirExpr],
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let hen = self.g.enums_hir[&enum_id];
        let hvar = &hen.variants[variant_index];
        if fields.len() != hvar.fields.len() {
            return self.g.err("構築子の引数数が一致しません", span);
        }
        let mut subst = SubstEnv::default();
        if !explicit_targs.is_empty() {
            if explicit_targs.len() != hen.type_params.len() {
                return self.g.err("構築子の型引数数が一致しません", span);
            }
            for (tp, ta) in hen.type_params.iter().zip(explicit_targs) {
                let r = self.resolve_local_type(ta)?;
                subst.types.insert(tp.id, r);
            }
        } else if let Some(Ty::Enum(eeid, etargs)) = expected.map(Ty::unrefine)
            && *eeid == enum_id
        {
            for (tp, ta) in hen.type_params.iter().zip(etargs) {
                subst.types.insert(tp.id, ta.clone());
            }
        }

        let mut checked_fields = Vec::with_capacity(fields.len());
        for (fexpr, (_, fhty)) in fields.iter().zip(&hvar.fields) {
            let exp_fty = if subst.types.len() == hen.type_params.len() {
                Some(self.g.resolve_type(fhty, &subst, None, &HashMap::new())?)
            } else {
                None
            };
            let ce = self.check_expr(fexpr, exp_fty.as_ref())?;
            let _ = self.g.match_hir_type_pattern(fhty, &ce.ty, &mut subst)?;
            checked_fields.push((ce, fexpr.span));
        }

        let mut targs = Vec::with_capacity(hen.type_params.len());
        for tp in &hen.type_params {
            let t = subst.types.get(&tp.id).cloned().unwrap_or(Ty::Unit);
            targs.push(t);
        }
        let mono_en = self.g.ensure_mono_enum(enum_id, &targs)?;
        let mono_var = &mono_en.variants[variant_index];
        let mut core_fields = Vec::with_capacity(fields.len());
        for ((ce, fsp), (_, decl_ty, decl_rep)) in checked_fields.into_iter().zip(&mono_var.fields)
        {
            core_fields.push(self.coerce_to(ce, decl_ty, decl_rep, fsp)?);
        }
        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::EnumLit {
                    enum_id: mono_en.core_id,
                    variant_index,
                    fields: core_fields,
                },
                PhysicalRep::Enum(mono_en.core_id),
                span,
            ),
            ty: Ty::Enum(enum_id, targs),
            sym: self.g.fresh_opaque(),
        })
    }
}
