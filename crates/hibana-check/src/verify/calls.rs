//! 組込プリミティブ・純粋関数呼び出し（境界深さ付きインライン展開・補題注入・未解釈関数合同性）・メソッド/UFCS 呼び出し。

use super::engine::{SymEngine, SymOutcome, SymState};
use super::sym_val::{StrSym, SymVal, VecBase, VecOp, VecSym};
use crate::smt::SymTerm;
use crate::ty::{SubstEnv, Ty, collect_type_facts};
use hibana_core::CmpOp;
use hibana_hir::{BuiltinCall, HirBitOp, HirExpr, HirExprKind, HirFnId, HirType, ModuleId};
use hibana_span::{R, Span};
use std::collections::HashMap;
use std::rc::Rc;

const MAX_INLINE_DEPTH: usize = 6;

impl<'g, 'a> SymEngine<'g, 'a> {
    pub(crate) fn eval_builtin(
        &mut self,
        builtin: &BuiltinCall,
        args: &[HirExpr],
        st: SymState,
        span: Span,
    ) -> R<Vec<SymOutcome>> {
        match builtin {
            BuiltinCall::VerifyAssume => {
                let evals = self.eval_expr(&args[0], st, Some(&Ty::Bool))?;
                let mut out = Vec::new();
                for eo in evals {
                    let SymOutcome::Value(mut nst, _, val) = eo else {
                        out.push(eo);
                        continue;
                    };
                    let cond = self.as_bool_term(&val);
                    nst.facts.push(cond);
                    if !self.g.prover.is_unsat(&nst.facts) {
                        out.push(SymOutcome::Value(nst, Ty::Unit, SymVal::Unit));
                    }
                }
                Ok(out)
            }
            BuiltinCall::VerifyAssert => {
                let evals = self.eval_expr(&args[0], st, Some(&Ty::Bool))?;
                let mut out = Vec::new();
                for eo in evals {
                    let SymOutcome::Value(nst, _, val) = eo else {
                        out.push(eo);
                        continue;
                    };
                    let goal = self.as_bool_term(&val);
                    let label = self.render_assert_label(span);
                    self.verify_goal_or_counterexample(&nst.facts, &goal, &label, span)?;
                    out.push(SymOutcome::Value(nst, Ty::Unit, SymVal::Unit));
                }
                Ok(out)
            }
            BuiltinCall::Len => {
                let evals = self.eval_expr(&args[0], st, None)?;
                let mut out = Vec::new();
                for eo in evals {
                    let SymOutcome::Value(mut nst, _, val) = eo else {
                        out.push(eo);
                        continue;
                    };
                    let len_t = match &val {
                        SymVal::Vec(vs) => vs.len_term(),
                        SymVal::Str(ss) => ss.len_term(),
                        SymVal::Struct {
                            struct_id, fields, ..
                        } if self.g.is_len_collection_struct(*struct_id) => {
                            match fields.first().map(|(_, v)| v) {
                                Some(SymVal::Vec(vs)) => vs.len_term(),
                                Some(SymVal::Opaque(_, t)) => SymTerm::Len(Rc::new(t.clone())),
                                _ => SymTerm::Int(0),
                            }
                        }
                        SymVal::Opaque(_, t) => SymTerm::Len(Rc::new(t.clone())),
                        _ => SymTerm::Int(0),
                    };
                    nst.facts
                        .push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), len_t.clone()));
                    out.push(SymOutcome::Value(nst, Ty::Int, SymVal::Int(len_t)));
                }
                Ok(out)
            }
            BuiltinCall::Push => {
                let (pairs, mut out) = self.eval_expr_list(args, st, &[None, None])?;
                for (mut pst, vals) in pairs {
                    let ((vty, vval), (ety, eval)) = (&vals[0], &vals[1]);
                    let Ty::Vec(elem_ty) = vty.unrefine().clone() else {
                        return self.g.err("push の第1引数は Vec<T> が必要です", span);
                    };
                    self.check_refinement_subtype(&mut pst, ety, eval, &elem_ty, args[1].span)?;
                    let next_vs = match vval {
                        SymVal::Vec(vs) => vs.push(eval.clone()),
                        _ => VecSym::from_elems(*elem_ty.clone(), vec![eval.clone()]),
                    };
                    out.push(SymOutcome::Value(
                        pst,
                        Ty::Vec(elem_ty),
                        SymVal::Vec(next_vs),
                    ));
                }
                Ok(out)
            }
            BuiltinCall::SetAt => {
                let (pairs, mut out) =
                    self.eval_expr_list(args, st, &[None, Some(Ty::Int), None])?;
                for (mut pst, vals) in pairs {
                    let ((vty, vval), (_, ival), (ety, eval)) = (&vals[0], &vals[1], &vals[2]);
                    let Ty::Vec(elem_ty) = vty.unrefine().clone() else {
                        return self.g.err("set_at の第1引数は Vec<T> が必要です", span);
                    };
                    let idx_t = self.as_int_term(ival);
                    let SymVal::Vec(vs) = vval else {
                        return self.g.err("set_at の対象が Vec ではありません", span);
                    };
                    let bounds = SymTerm::and(
                        SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), idx_t.clone()),
                        SymTerm::cmp(CmpOp::Lt, idx_t.clone(), vs.len_term()),
                    );
                    self.verify_goal_or_counterexample(
                        &pst.facts,
                        &bounds,
                        "set_at の添字が範囲内であること",
                        args[1].span,
                    )?;
                    self.check_refinement_subtype(&mut pst, ety, eval, &elem_ty, args[2].span)?;
                    let next_vs = vs.set_at(idx_t, eval.clone());
                    out.push(SymOutcome::Value(
                        pst,
                        Ty::Vec(elem_ty),
                        SymVal::Vec(next_vs),
                    ));
                }
                Ok(out)
            }
            BuiltinCall::IntU8Mask => {
                let evals = self.eval_expr(&args[0], st, Some(&Ty::Int))?;
                let mut out = Vec::new();
                for eo in evals {
                    let SymOutcome::Value(mut nst, _, val) = eo else {
                        out.push(eo);
                        continue;
                    };
                    let it = self.as_int_term(&val);
                    let res = match &it {
                        SymTerm::Int(n) => SymTerm::Int(n & 0xff),
                        _ => {
                            let app = SymTerm::App("u8_mask".into(), vec![it.clone()]);
                            nst.facts
                                .push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), app.clone()));
                            nst.facts
                                .push(SymTerm::cmp(CmpOp::Le, app.clone(), SymTerm::Int(255)));
                            if self.g.prover.prove_in_bounds(&nst.facts, &it, 0, 255) {
                                nst.facts.push(SymTerm::cmp(CmpOp::Eq, app.clone(), it));
                            }
                            app
                        }
                    };
                    out.push(SymOutcome::Value(nst, Ty::Int, SymVal::Int(res)));
                }
                Ok(out)
            }
            BuiltinCall::IntBitBin(bop) => {
                let (pairs, mut out) =
                    self.eval_expr_list(args, st, &[Some(Ty::Int), Some(Ty::Int)])?;
                for (mut pst, vals) in pairs {
                    let la = self.as_int_term(&vals[0].1);
                    let rb = self.as_int_term(&vals[1].1);
                    let res = match (bop, &la, &rb) {
                        (HirBitOp::And, SymTerm::Int(a), SymTerm::Int(b)) => {
                            SymTerm::Int(i128::from((*a as i64) & (*b as i64)))
                        }
                        (HirBitOp::Or, SymTerm::Int(a), SymTerm::Int(b)) => {
                            SymTerm::Int(i128::from((*a as i64) | (*b as i64)))
                        }
                        (HirBitOp::Xor, SymTerm::Int(a), SymTerm::Int(b)) => {
                            SymTerm::Int(i128::from((*a as i64) ^ (*b as i64)))
                        }
                        (HirBitOp::Xor, _, _) if la == rb => SymTerm::Int(0),
                        (HirBitOp::And, _, SymTerm::Int(m)) if *m >= 0 => {
                            let m_val = *m;
                            let app = SymTerm::App(format!("bit_{bop:?}"), vec![la, rb]);
                            pst.facts
                                .push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), app.clone()));
                            pst.facts.push(SymTerm::cmp(
                                CmpOp::Le,
                                app.clone(),
                                SymTerm::Int(m_val),
                            ));
                            app
                        }
                        _ => SymTerm::App(format!("bit_{bop:?}"), vec![la, rb]),
                    };
                    out.push(SymOutcome::Value(pst, Ty::Int, SymVal::Int(res)));
                }
                Ok(out)
            }
            BuiltinCall::IntBitNot => {
                let evals = self.eval_expr(&args[0], st, Some(&Ty::Int))?;
                let mut out = Vec::new();
                for eo in evals {
                    let SymOutcome::Value(nst, _, val) = eo else {
                        out.push(eo);
                        continue;
                    };
                    let it = self.as_int_term(&val);
                    let res = match &it {
                        SymTerm::Int(n) => SymTerm::Int(i128::from(!(*n as i64))),
                        _ => SymTerm::App("bit_not".into(), vec![it]),
                    };
                    out.push(SymOutcome::Value(nst, Ty::Int, SymVal::Int(res)));
                }
                Ok(out)
            }
            BuiltinCall::Refine(target_hty) => {
                let target_ty = self.resolve_state_type(target_hty, &st)?;
                let evals = self.eval_expr(&args[0], st, None)?;
                let mut out = Vec::new();
                for eo in evals {
                    let SymOutcome::Value(nst, _, val) = eo else {
                        out.push(eo);
                        continue;
                    };
                    let res_ty = Ty::Enum(self.g.hir.result_enum, vec![target_ty.clone(), Ty::Str]);
                    if let Ty::Refine { binder, pred, .. } = &target_ty {
                        let mut work_st = nst;
                        let vterm = val.project_refinement_term(self.g, &mut work_st.facts);
                        let cond = pred.subst(*binder, &vterm);
                        let mut ok_st = work_st.clone();
                        ok_st.facts.push(cond.clone());
                        if !self.g.prover.is_unsat(&ok_st.facts) {
                            out.push(SymOutcome::Value(
                                ok_st,
                                res_ty.clone(),
                                SymVal::EnumConcrete {
                                    enum_id: self.g.hir.result_enum,
                                    type_args: vec![target_ty.clone(), Ty::Str],
                                    variant_index: 0,
                                    fields: vec![val.clone()],
                                },
                            ));
                        }
                        let mut err_st = work_st;
                        err_st.facts.push(SymTerm::not(cond));
                        if !self.g.prover.is_unsat(&err_st.facts) {
                            out.push(SymOutcome::Value(
                                err_st,
                                res_ty,
                                SymVal::EnumConcrete {
                                    enum_id: self.g.hir.result_enum,
                                    type_args: vec![target_ty.clone(), Ty::Str],
                                    variant_index: 1,
                                    fields: vec![SymVal::Str(StrSym::Lit("refine error".into()))],
                                },
                            ));
                        }
                    } else {
                        out.push(SymOutcome::Value(
                            nst,
                            res_ty,
                            SymVal::EnumConcrete {
                                enum_id: self.g.hir.result_enum,
                                type_args: vec![target_ty.clone(), Ty::Str],
                                variant_index: 0,
                                fields: vec![val],
                            },
                        ));
                    }
                }
                Ok(out)
            }
            BuiltinCall::JsonToValue(target_hty) => {
                self.eval_json_to_value_builtin(target_hty, &args[0], st, span)
            }
            BuiltinCall::JsonFromValue(target_hty) => {
                self.eval_json_from_value_builtin(target_hty, &args[0], st, span)
            }
            BuiltinCall::JsonSchema(target_hty) => {
                self.eval_json_schema_builtin(target_hty, st, span)
            }
            BuiltinCall::Panic => {
                let evals = self.eval_expr(&args[0], st, Some(&Ty::Str))?;
                for eo in evals {
                    if let SymOutcome::Value(nst, _, _) = eo
                        && !self.g.prover.is_unsat(&nst.facts)
                        && self.assert_on_panic
                    {
                        return Err(self.counterexample_error(
                            &nst.facts,
                            &SymTerm::Bool(false),
                            "assert / panic 非到達",
                            span,
                        ));
                    }
                }
                Ok(Vec::new())
            }
            BuiltinCall::Extern(_) => self
                .g
                .err("verify ブロック内では extern 関数を呼び出せません", span),
            BuiltinCall::RefNew | BuiltinCall::RefRead | BuiltinCall::RefWrite => self.g.err(
                "verify ブロックおよび .spec.hb 仕様ファイル内では Ref は使用できません",
                span,
            ),
            BuiltinCall::AsyncSleep
            | BuiltinCall::AsyncYield
            | BuiltinCall::ParallelAll
            | BuiltinCall::ParallelJoin => self.g.err(
                "verify ブロック内では非同期・並行操作は使用できません",
                span,
            ),
            other => {
                let hints = vec![None; args.len()];
                let (pairs, mut out) = self.eval_expr_list(args, st, &hints)?;
                for (mut pst, vals) in pairs {
                    if vals.len() == 2
                        && let (SymVal::Str(StrSym::Lit(a)), SymVal::Str(StrSym::Lit(b))) =
                            (&vals[0].1, &vals[1].1)
                        && let Some(res_b) = match other {
                            BuiltinCall::StrStartsWith => Some(a.starts_with(b.as_str())),
                            BuiltinCall::StrEndsWith => Some(a.ends_with(b.as_str())),
                            BuiltinCall::StrContains => Some(a.contains(b.as_str())),
                            _ => None,
                        }
                    {
                        out.push(SymOutcome::Value(
                            pst,
                            Ty::Bool,
                            SymVal::Bool(SymTerm::Bool(res_b)),
                        ));
                        continue;
                    }
                    let arg_terms: Vec<SymTerm> = vals
                        .iter()
                        .map(|(_, v)| v.to_refinement_term(self.g))
                        .collect();
                    let ret_ty = match other {
                        BuiltinCall::ToString => Ty::Str,
                        BuiltinCall::StrStartsWith
                        | BuiltinCall::StrEndsWith
                        | BuiltinCall::StrContains => Ty::Bool,
                        BuiltinCall::StrCode
                        | BuiltinCall::FloatFloor
                        | BuiltinCall::FloatCeil
                        | BuiltinCall::FloatRound => Ty::Int,
                        BuiltinCall::IntToFloat
                        | BuiltinCall::FloatAbs
                        | BuiltinCall::FloatSqrt => Ty::Float,
                        BuiltinCall::StrToUtf8Bytes => Ty::Vec(Box::new(Ty::Int)),
                        _ => Ty::Str,
                    };
                    let val = self.make_uninterpreted_val(
                        &ret_ty,
                        &format!("$builtin_{other:?}"),
                        arg_terms,
                        &pst,
                    );
                    if let SymVal::Vec(ref vs) = val {
                        pst.facts
                            .push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), vs.len_term()));
                    }
                    out.push(SymOutcome::Value(pst, ret_ty, val));
                }
                Ok(out)
            }
        }
    }

    pub(crate) fn eval_call_fn(
        &mut self,
        callee: HirFnId,
        explicit_targs: &[HirType],
        args: &[HirExpr],
        st: SymState,
        expected: Option<&Ty>,
        span: Span,
    ) -> R<Vec<SymOutcome>> {
        let hfn = self.g.fns_hir[&callee];
        let fn_effs = match &hfn.effects {
            Some(reqs) => {
                self.g
                    .resolve_effect_reqs(reqs, &SubstEnv::default(), None, &HashMap::new())?
                    .0
            }
            None => self
                .g
                .non_generic_effects
                .get(&callee)
                .cloned()
                .unwrap_or_default(),
        };
        if !fn_effs.is_empty() {
            let eff_names: Vec<String> = fn_effs
                .iter()
                .map(|e| self.g.effect_inst_display(e))
                .collect();
            return self.g.err(
                format!(
                    "verify ブロック内では副作用を持つ関数 {}（with {}）を呼び出せません",
                    hfn.name,
                    eff_names.join(", ")
                ),
                span,
            );
        }
        if matches!(
            hfn.body.tail.as_deref().map(|e| &e.kind),
            Some(HirExprKind::CallBuiltin {
                builtin: BuiltinCall::Extern(_),
                ..
            })
        ) {
            return self.g.err(
                format!(
                    "verify ブロック内では extern 関数 {} を呼び出せません",
                    hfn.name
                ),
                span,
            );
        }

        if self.g.mod_prefixes.get(&hfn.module).map(String::as_str) == Some("std") {
            if hfn.name == "assert" && args.len() == 1 {
                return self.eval_builtin(&BuiltinCall::VerifyAssert, args, st, span);
            }
            if hfn.name == "assert_eq" && args.len() == 2 {
                let (pairs, mut out) = self.eval_expr_list(args, st, &[None, None])?;
                for (pst, vals) in pairs {
                    let goal = self.sym_vals_eq(&vals[0].1, &vals[1].1);
                    let label = self.render_assert_label(span);
                    self.verify_goal_or_counterexample(&pst.facts, &goal, &label, span)?;
                    out.push(SymOutcome::Value(pst, Ty::Unit, SymVal::Unit));
                }
                return Ok(out);
            }
        }

        if let Some(json_outs) =
            self.try_eval_std_json_fn(hfn, explicit_targs, args, st.clone(), expected, span)?
        {
            return Ok(json_outs);
        }

        let mut base_subst = SubstEnv::default();
        if !explicit_targs.is_empty() {
            for (tp, ta) in hfn.type_params.iter().zip(explicit_targs) {
                base_subst
                    .types
                    .insert(tp.id, self.resolve_state_type(ta, &st)?);
            }
        } else if let Some(exp) = expected {
            let _ = self
                .g
                .match_hir_type_pattern(&hfn.ret, exp, &mut base_subst)?;
        }

        let hints = vec![None; args.len()];
        let (pairs, mut out) = self.eval_expr_list(args, st, &hints)?;
        for (mut pst, vals) in pairs {
            let mut call_subst = base_subst.clone();
            for (p, (aty, _)) in hfn.params.iter().zip(&vals) {
                let _ = self.g.match_hir_type_pattern(&p.ty, aty, &mut call_subst)?;
            }

            let mut param_env_syms = HashMap::new();
            let mut resolved_param_tys = Vec::with_capacity(hfn.params.len());
            for ((p, (aty, aval)), aexpr) in hfn.params.iter().zip(&vals).zip(args) {
                let pty = self
                    .g
                    .resolve_type(&p.ty, &call_subst, None, &param_env_syms)?;
                self.check_refinement_subtype(&mut pst, aty, aval, &pty, aexpr.span)?;
                let pterm = aval.project_refinement_term(self.g, &mut pst.facts);
                param_env_syms.insert(p.id, pterm);
                resolved_param_tys.push(pty);
            }
            let ret_ty = self
                .g
                .resolve_type(&hfn.ret, &call_subst, None, &param_env_syms)?;

            let arg_terms: Vec<SymTerm> = vals
                .iter()
                .map(|(_, v)| self.canonical_arg_term(v))
                .collect();
            let uf_term = SymTerm::App(format!("fn#{}", callee.0), arg_terms.clone());

            let mut is_unit_proven_lemma = false;
            if let Some(lemma) = self.lemmas.get(&callee).cloned() {
                self.inject_lemma_facts(&mut pst.facts, &lemma, &arg_terms, &uf_term);
                is_unit_proven_lemma = *ret_ty.unrefine() == Ty::Unit;
            }

            if is_unit_proven_lemma
                || self.self_lemma_id == Some(callee)
                || self.inline_depth >= MAX_INLINE_DEPTH
            {
                collect_type_facts(&ret_ty, &uf_term, &mut pst.facts);
                let uval = self.wrap_term_as_val(&ret_ty, uf_term);
                out.push(SymOutcome::Value(pst, ret_ty, uval));
                continue;
            }

            let mut callee_locals = HashMap::with_capacity(hfn.params.len());
            for ((p, pty), (_, aval)) in hfn.params.iter().zip(&resolved_param_tys).zip(&vals) {
                callee_locals.insert(p.id, (pty.clone(), aval.clone()));
            }
            let callee_st = SymState {
                locals: callee_locals,
                facts: pst.facts.clone(),
                subst: call_subst,
                json_encoded: pst.json_encoded.clone(),
            };
            self.inline_depth += 1;
            let callee_outs = self.exec_block(&hfn.body, vec![callee_st]);
            self.inline_depth -= 1;
            let callee_outs = callee_outs?;

            for co in callee_outs {
                match co {
                    SymOutcome::Value(cst, _, rval) | SymOutcome::Return(cst, _, rval) => {
                        let mut caller_st = pst.clone();
                        caller_st.facts = cst.facts;
                        caller_st.json_encoded = cst.json_encoded;
                        if matches!(ret_ty, Ty::Refine { .. }) {
                            let rproj = rval.project_refinement_term(self.g, &mut caller_st.facts);
                            collect_type_facts(&ret_ty, &rproj, &mut caller_st.facts);
                        }
                        match &rval {
                            SymVal::Int(rt) => {
                                caller_st.facts.push(SymTerm::cmp(
                                    CmpOp::Eq,
                                    uf_term.clone(),
                                    rt.clone(),
                                ));
                            }
                            SymVal::Bool(rt) => {
                                let eq = self.sym_vals_eq(
                                    &SymVal::Bool(uf_term.clone()),
                                    &SymVal::Bool(rt.clone()),
                                );
                                caller_st.facts.push(eq);
                            }
                            _ => {}
                        }
                        out.push(SymOutcome::Value(caller_st, ret_ty.clone(), rval));
                    }
                    _ => {}
                }
            }
        }
        Ok(out)
    }

    pub(crate) fn canonical_arg_term(&mut self, val: &SymVal) -> SymTerm {
        match val {
            SymVal::Unit => SymTerm::Int(0),
            SymVal::Int(t) | SymVal::Float(t) | SymVal::Bool(t) | SymVal::Opaque(_, t) => t.clone(),
            SymVal::Str(s) => s.token_term(),
            SymVal::Struct {
                struct_id, fields, ..
            } => SymTerm::App(
                format!("$struct#{}", struct_id.0),
                fields
                    .iter()
                    .map(|(_, fv)| self.canonical_arg_term(fv))
                    .collect(),
            ),
            SymVal::EnumConcrete {
                enum_id,
                variant_index,
                fields,
                ..
            } => {
                let mut args = vec![SymTerm::Int(*variant_index as i128)];
                for fv in fields {
                    args.push(self.canonical_arg_term(fv));
                }
                SymTerm::App(format!("$enum#{}", enum_id.0), args)
            }
            SymVal::EnumSym {
                enum_id, tag_var, ..
            } => SymTerm::App(
                format!("$enum_sym#{}", enum_id.0),
                vec![SymTerm::Var(*tag_var)],
            ),
            SymVal::Vec(vs) => match (&vs.base, vs.ops.is_empty()) {
                (VecBase::Sym { token, .. }, true) => token.clone(),
                _ => {
                    let mut args = vec![vs.len_term()];
                    for op in &vs.ops {
                        match op {
                            VecOp::Push(v) => args.push(self.canonical_arg_term(v)),
                            VecOp::SetAt(i, v) => {
                                args.push(i.clone());
                                args.push(self.canonical_arg_term(v));
                            }
                        }
                    }
                    SymTerm::App("$vec".into(), args)
                }
            },
        }
    }

    fn inject_lemma_facts(
        &mut self,
        facts: &mut Vec<SymTerm>,
        lemma: &super::lemma::LemmaSummary,
        arg_terms: &[SymTerm],
        ret_term: &SymTerm,
    ) {
        if lemma.param_vars.len() != arg_terms.len() {
            return;
        }
        let subst_one = |mut t: SymTerm| -> SymTerm {
            for (pv, at) in lemma.param_vars.iter().zip(arg_terms) {
                t = t.subst(*pv, at);
            }
            t.subst(lemma.ret_var, ret_term)
        };
        let reqs_ok = lemma
            .requires
            .iter()
            .all(|r| self.g.prover.prove(facts, &subst_one(r.clone())));
        if reqs_ok {
            for ens in &lemma.ensures {
                facts.push(subst_one(ens.clone()));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_method_call(
        &mut self,
        from_mod: ModuleId,
        receiver: &HirExpr,
        method: &str,
        type_args: &[HirType],
        args: &[HirExpr],
        st: SymState,
        expected: Option<&Ty>,
        span: Span,
    ) -> R<Vec<SymOutcome>> {
        let r_outs = self.eval_expr(receiver, st, None)?;
        let mut out = Vec::new();
        for ro in r_outs {
            let SymOutcome::Value(rst, rty, rval) = ro else {
                out.push(ro);
                continue;
            };
            let base_r = rty.unrefine().clone();

            if type_args.is_empty() {
                let prim_builtin = match method {
                    "len"
                        if args.is_empty()
                            && (matches!(base_r, Ty::Vec(_) | Ty::Str)
                                || matches!(base_r, Ty::Struct(sid, _) if self.g.is_len_collection_struct(sid))) =>
                    {
                        Some(BuiltinCall::Len)
                    }
                    "push" if args.len() == 1 && matches!(base_r, Ty::Vec(_)) => {
                        Some(BuiltinCall::Push)
                    }
                    "set_at" if args.len() == 2 && matches!(base_r, Ty::Vec(_)) => {
                        Some(BuiltinCall::SetAt)
                    }
                    "u8_mask" if args.is_empty() && base_r == Ty::Int => {
                        Some(BuiltinCall::IntU8Mask)
                    }
                    "bit_not" if args.is_empty() && base_r == Ty::Int => {
                        Some(BuiltinCall::IntBitNot)
                    }
                    "bit_and" if args.len() == 1 && base_r == Ty::Int => {
                        Some(BuiltinCall::IntBitBin(HirBitOp::And))
                    }
                    "bit_or" if args.len() == 1 && base_r == Ty::Int => {
                        Some(BuiltinCall::IntBitBin(HirBitOp::Or))
                    }
                    "bit_xor" if args.len() == 1 && base_r == Ty::Int => {
                        Some(BuiltinCall::IntBitBin(HirBitOp::Xor))
                    }
                    "bit_shl" if args.len() == 1 && base_r == Ty::Int => {
                        Some(BuiltinCall::IntBitBin(HirBitOp::Shl))
                    }
                    "bit_shr" if args.len() == 1 && base_r == Ty::Int => {
                        Some(BuiltinCall::IntBitBin(HirBitOp::ShrU))
                    }
                    "bit_sar" if args.len() == 1 && base_r == Ty::Int => {
                        Some(BuiltinCall::IntBitBin(HirBitOp::Sar))
                    }
                    "wrapping_add" if args.len() == 1 && base_r == Ty::Int => {
                        Some(BuiltinCall::IntBitBin(HirBitOp::WrappingAdd))
                    }
                    "wrapping_sub" if args.len() == 1 && base_r == Ty::Int => {
                        Some(BuiltinCall::IntBitBin(HirBitOp::WrappingSub))
                    }
                    "wrapping_mul" if args.len() == 1 && base_r == Ty::Int => {
                        Some(BuiltinCall::IntBitBin(HirBitOp::WrappingMul))
                    }
                    "to_string" if args.is_empty() => Some(BuiltinCall::ToString),
                    "contains" if args.len() == 1 && base_r == Ty::Str => {
                        Some(BuiltinCall::StrContains)
                    }
                    "starts_with" if args.len() == 1 && base_r == Ty::Str => {
                        Some(BuiltinCall::StrStartsWith)
                    }
                    "ends_with" if args.len() == 1 && base_r == Ty::Str => {
                        Some(BuiltinCall::StrEndsWith)
                    }
                    "slice" if args.len() == 2 && base_r == Ty::Str => Some(BuiltinCall::StrSlice),
                    "split" if args.len() == 1 && base_r == Ty::Str => Some(BuiltinCall::StrSplit),
                    "to_utf8_bytes" if args.is_empty() && base_r == Ty::Str => {
                        Some(BuiltinCall::StrToUtf8Bytes)
                    }
                    _ => None,
                };
                if let Some(b) = prim_builtin {
                    let _ = rval;
                    let mut full = Vec::with_capacity(1 + args.len());
                    full.push(receiver.clone());
                    full.extend_from_slice(args);
                    out.extend(self.eval_builtin(&b, &full, rst, span)?);
                    continue;
                }
            }

            if type_args.is_empty()
                && let Ty::Enum(eid, _) = &base_r
                && self.g.find_assoc_fn_id(&base_r, method).is_none()
            {
                let hen = self.g.enums_hir[eid];
                if method == "tag" && args.is_empty() {
                    match &rval {
                        SymVal::EnumConcrete { variant_index, .. } => {
                            let vname = hen.variants[*variant_index].name.clone();
                            out.push(SymOutcome::Value(
                                rst,
                                Ty::Str,
                                SymVal::Str(StrSym::Lit(vname)),
                            ));
                        }
                        SymVal::EnumSym { tag_var, .. } => {
                            for (v_idx, hv) in hen.variants.iter().enumerate() {
                                let mut bst = rst.clone();
                                bst.facts.push(SymTerm::cmp(
                                    CmpOp::Eq,
                                    SymTerm::Var(*tag_var),
                                    SymTerm::Int(v_idx as i128),
                                ));
                                if !self.g.prover.is_unsat(&bst.facts) {
                                    out.push(SymOutcome::Value(
                                        bst,
                                        Ty::Str,
                                        SymVal::Str(StrSym::Lit(hv.name.clone())),
                                    ));
                                }
                            }
                        }
                        SymVal::Opaque(_, bt) => {
                            let tok = SymTerm::VariantTag(Rc::new(bt.clone()));
                            let len = SymTerm::Len(Rc::new(tok.clone()));
                            out.push(SymOutcome::Value(
                                rst,
                                Ty::Str,
                                SymVal::Str(StrSym::Sym { token: tok, len }),
                            ));
                        }
                        _ => {}
                    }
                    continue;
                }
                if method == "is"
                    && args.len() == 1
                    && let hibana_hir::HirExprKind::Str(ref target_vname) = args[0].kind
                {
                    let Some(v_idx) = hen.variants.iter().position(|v| v.name == *target_vname)
                    else {
                        return self.g.err(
                            format!(
                                "列挙型 {} にバリアント '{target_vname}' はありません",
                                hen.name
                            ),
                            args[0].span,
                        );
                    };
                    let bterm = match &rval {
                        SymVal::EnumConcrete { variant_index, .. } => {
                            SymTerm::Bool(*variant_index == v_idx)
                        }
                        SymVal::EnumSym { tag_var, .. } => SymTerm::cmp(
                            CmpOp::Eq,
                            SymTerm::Var(*tag_var),
                            SymTerm::Int(v_idx as i128),
                        ),
                        SymVal::Opaque(_, bt) => SymTerm::cmp(
                            CmpOp::Eq,
                            SymTerm::VariantTag(Rc::new(bt.clone())),
                            SymTerm::Str(target_vname.as_str().into()),
                        ),
                        _ => SymTerm::Bool(false),
                    };
                    out.push(SymOutcome::Value(rst, Ty::Bool, SymVal::Bool(bterm)));
                    continue;
                }
            }

            if let Some(fid) = self.g.find_assoc_fn_id(&base_r, method) {
                let mut full = vec![receiver.clone()];
                full.extend_from_slice(args);
                out.extend(self.eval_call_fn(fid, type_args, &full, rst, expected, span)?);
                continue;
            }

            if let Some((imp_idx, m_idx)) = self.find_matching_impl_method(&base_r, method)? {
                let imp = &self.g.hir.impls[imp_idx];
                let m = &imp.methods[m_idx];
                let mut imp_subst = SubstEnv::default();
                let _ = self
                    .g
                    .match_hir_type_pattern(&imp.target_ty, &base_r, &mut imp_subst)?;
                let hints = vec![None; args.len()];
                let (pairs, early) = self.eval_expr_list(args, rst, &hints)?;
                out.extend(early);
                for (pst, avals) in pairs {
                    let mut callee_locals = HashMap::new();
                    callee_locals.insert(m.self_local, (rty.clone(), rval.clone()));
                    for (p, (aty, aval)) in m.params.iter().zip(avals) {
                        callee_locals.insert(p.id, (aty, aval));
                    }
                    let ret_ty =
                        self.g
                            .resolve_type(&m.ret, &imp_subst, Some(&base_r), &HashMap::new())?;
                    let mst = SymState {
                        locals: callee_locals,
                        facts: pst.facts.clone(),
                        subst: imp_subst.clone(),
                        json_encoded: pst.json_encoded.clone(),
                    };
                    self.inline_depth += 1;
                    let mouts = self.exec_block(&m.body, vec![mst]);
                    self.inline_depth -= 1;
                    for mo in mouts? {
                        if let SymOutcome::Value(cst, _, mv) | SymOutcome::Return(cst, _, mv) = mo {
                            let mut caller_st = pst.clone();
                            caller_st.facts = cst.facts;
                            caller_st.json_encoded = cst.json_encoded;
                            out.push(SymOutcome::Value(caller_st, ret_ty.clone(), mv));
                        }
                    }
                }
                continue;
            }

            if let Some(cands) = self.g.visible_fns.get(&(from_mod, method.to_string()))
                && let Some(&fid) = cands.first()
            {
                let mut full = vec![receiver.clone()];
                full.extend_from_slice(args);
                out.extend(self.eval_call_fn(fid, type_args, &full, rst, expected, span)?);
                continue;
            }

            return self
                .g
                .err(format!("未定義のメソッドまたは UFCS 関数: {method}"), span);
        }
        Ok(out)
    }

    fn find_matching_impl_method(
        &mut self,
        recv_ty: &Ty,
        method: &str,
    ) -> R<Option<(usize, usize)>> {
        for (imp_idx, imp) in self.g.hir.impls.iter().enumerate() {
            if let Some(m_idx) = imp.methods.iter().position(|m| m.name == method) {
                let mut subst = SubstEnv::default();
                if self
                    .g
                    .match_hir_type_pattern(&imp.target_ty, recv_ty, &mut subst)?
                {
                    return Ok(Some((imp_idx, m_idx)));
                }
            }
        }
        Ok(None)
    }

    fn render_assert_label(&self, _span: Span) -> String {
        "assert(...)".to_string()
    }
}
