//! `verify` / `.spec.hb` 向けの `std::json` 記号意味論（往復保存・細分化条件検証・反例生成）。

use super::engine::{SymEngine, SymOutcome, SymState};
use super::sym_val::{StrSym, SymVal, make_symbolic_input};
use crate::smt::SymTerm;
use crate::ty::{SubstEnv, Ty};
use hibana_core::CmpOp;
use hibana_hir::{HirExpr, HirFn, HirType};
use hibana_span::{R, Span};
use std::rc::Rc;

impl<'g, 'a> SymEngine<'g, 'a> {
    pub(crate) fn eval_json_to_value_builtin(
        &mut self,
        target_hty: &HirType,
        arg: &HirExpr,
        st: SymState,
        span: Span,
    ) -> R<Vec<SymOutcome>> {
        let target_ty = self.resolve_state_type(target_hty, &st)?;
        self.g.validate_json_serializable_ty(&target_ty, span)?;
        let jv_hir =
            self.g.hir.json_value_enum.ok_or_else(|| {
                hibana_span::Error::new("std::json が読み込まれていません").at(span)
            })?;
        let jv_ty = Ty::Enum(jv_hir, Vec::new());
        let evals = self.eval_expr(arg, st, Some(&target_ty))?;
        let mut out = Vec::new();
        for eo in evals {
            let SymOutcome::Value(mut pst, aty, aval) = eo else {
                out.push(eo);
                continue;
            };
            self.check_refinement_subtype(&mut pst, &aty, &aval, &target_ty, arg.span)?;
            let tok = SymTerm::App("$json_jv".into(), vec![self.canonical_arg_term(&aval)]);
            pst.json_encoded
                .insert(tok.clone(), (target_ty.clone(), aval));
            out.push(SymOutcome::Value(
                pst,
                jv_ty.clone(),
                SymVal::Opaque(jv_ty.clone(), tok),
            ));
        }
        Ok(out)
    }

    pub(crate) fn eval_json_from_value_builtin(
        &mut self,
        target_hty: &HirType,
        arg: &HirExpr,
        st: SymState,
        span: Span,
    ) -> R<Vec<SymOutcome>> {
        let target_ty = self.resolve_state_type(target_hty, &st)?;
        self.g.validate_json_serializable_ty(&target_ty, span)?;
        let evals = self.eval_expr(arg, st, None)?;
        let mut out = Vec::new();
        for eo in evals {
            let SymOutcome::Value(pst, _, aval) = eo else {
                out.push(eo);
                continue;
            };
            let tok = self.canonical_arg_term(&aval);
            self.decode_symbolic_token(pst, &tok, &target_ty, &mut out)?;
        }
        Ok(out)
    }

    pub(crate) fn eval_json_schema_builtin(
        &mut self,
        target_hty: &HirType,
        st: SymState,
        span: Span,
    ) -> R<Vec<SymOutcome>> {
        let target_ty = self.resolve_state_type(target_hty, &st)?;
        let s = self.g.derive_json_schema_string(&target_ty, span)?;
        let jv_hir =
            self.g.hir.json_value_enum.ok_or_else(|| {
                hibana_span::Error::new("std::json が読み込まれていません").at(span)
            })?;
        let jv_ty = Ty::Enum(jv_hir, Vec::new());
        let tok = SymTerm::App("$json_schema".into(), vec![SymTerm::Str(s.into())]);
        Ok(vec![SymOutcome::Value(
            st,
            jv_ty.clone(),
            SymVal::Opaque(jv_ty, tok),
        )])
    }

    pub(crate) fn try_eval_std_json_fn(
        &mut self,
        hfn: &HirFn,
        explicit_targs: &[HirType],
        args: &[HirExpr],
        st: SymState,
        expected: Option<&Ty>,
        span: Span,
    ) -> R<Option<Vec<SymOutcome>>> {
        if self.g.mod_prefixes.get(&hfn.module).map(String::as_str) != Some("json") {
            return Ok(None);
        }
        if matches!(hfn.name.as_str(), "schema" | "schema_str") && args.is_empty() {
            let Some(ta) = explicit_targs.first() else {
                return Ok(None);
            };
            let target_ty = self.resolve_state_type(ta, &st)?;
            let s = self.g.derive_json_schema_string(&target_ty, span)?;
            if hfn.name == "schema_str" {
                return Ok(Some(vec![SymOutcome::Value(
                    st,
                    Ty::Str,
                    SymVal::Str(StrSym::Lit(s)),
                )]));
            }
            let jv_hir = self.g.hir.json_value_enum.ok_or_else(|| {
                hibana_span::Error::new("std::json が読み込まれていません").at(span)
            })?;
            let jv_ty = Ty::Enum(jv_hir, Vec::new());
            let tok = SymTerm::App("$json_schema".into(), vec![SymTerm::Str(s.into())]);
            return Ok(Some(vec![SymOutcome::Value(
                st,
                jv_ty.clone(),
                SymVal::Opaque(jv_ty, tok),
            )]));
        }
        if args.len() != 1 {
            return Ok(None);
        }
        if !matches!(
            hfn.name.as_str(),
            "encode" | "decode" | "to_value" | "from_value"
        ) {
            return Ok(None);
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

        let evals = self.eval_expr(&args[0], st, None)?;
        let mut out = Vec::new();
        for eo in evals {
            let SymOutcome::Value(mut pst, aty, aval) = eo else {
                out.push(eo);
                continue;
            };
            let mut call_subst = base_subst.clone();
            if let Some(p0) = hfn.params.first() {
                let _ = self
                    .g
                    .match_hir_type_pattern(&p0.ty, &aty, &mut call_subst)?;
            }
            let Some(tp0) = hfn.type_params.first() else {
                return Ok(None);
            };
            let Some(target_ty) = call_subst.types.get(&tp0.id).cloned() else {
                return self.g.err("std::json の型引数 T を推論できません", span);
            };
            self.g.validate_json_serializable_ty(&target_ty, span)?;

            match hfn.name.as_str() {
                "encode" => {
                    self.check_refinement_subtype(&mut pst, &aty, &aval, &target_ty, args[0].span)?;
                    let tok =
                        SymTerm::App("$json_str".into(), vec![self.canonical_arg_term(&aval)]);
                    let len = SymTerm::Len(Rc::new(tok.clone()));
                    pst.facts
                        .push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), len.clone()));
                    pst.json_encoded.insert(tok.clone(), (target_ty, aval));
                    out.push(SymOutcome::Value(
                        pst,
                        Ty::Str,
                        SymVal::Str(StrSym::Sym { token: tok, len }),
                    ));
                }
                "to_value" => {
                    let jv_hir = self.g.hir.json_value_enum.ok_or_else(|| {
                        hibana_span::Error::new("std::json が読み込まれていません").at(span)
                    })?;
                    let jv_ty = Ty::Enum(jv_hir, Vec::new());
                    self.check_refinement_subtype(&mut pst, &aty, &aval, &target_ty, args[0].span)?;
                    let tok = SymTerm::App("$json_jv".into(), vec![self.canonical_arg_term(&aval)]);
                    pst.json_encoded.insert(tok.clone(), (target_ty, aval));
                    out.push(SymOutcome::Value(
                        pst,
                        jv_ty.clone(),
                        SymVal::Opaque(jv_ty, tok),
                    ));
                }
                "decode" => {
                    let tok = match &aval {
                        SymVal::Str(s) => s.token_term(),
                        other => self.canonical_arg_term(other),
                    };
                    self.decode_symbolic_token(pst, &tok, &target_ty, &mut out)?;
                }
                "from_value" => {
                    let tok = self.canonical_arg_term(&aval);
                    self.decode_symbolic_token(pst, &tok, &target_ty, &mut out)?;
                }
                _ => unreachable!(),
            }
        }
        Ok(Some(out))
    }

    fn decode_symbolic_token(
        &mut self,
        pst: SymState,
        tok: &SymTerm,
        target_ty: &Ty,
        out: &mut Vec<SymOutcome>,
    ) -> R<()> {
        let res_enum = self.g.hir.result_enum;
        let res_targs = vec![target_ty.clone(), Ty::Str];
        let res_ty = Ty::Enum(res_enum, res_targs.clone());

        if let Some((src_ty, src_val)) = pst.json_encoded.get(tok).cloned()
            && self
                .g
                .verify_base_compatible(src_ty.unrefine(), target_ty.unrefine(), Span::default())
                .is_ok()
        {
            let mut work_st = pst;
            let cond =
                self.collect_value_refinement_cond(&src_val, target_ty, &mut work_st.facts)?;

            let mut ok_st = work_st.clone();
            ok_st.facts.push(cond.clone());
            if !self.g.prover.is_unsat(&ok_st.facts) {
                out.push(SymOutcome::Value(
                    ok_st,
                    res_ty.clone(),
                    SymVal::EnumConcrete {
                        enum_id: res_enum,
                        type_args: res_targs.clone(),
                        variant_index: 0,
                        fields: vec![src_val],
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
                        enum_id: res_enum,
                        type_args: res_targs,
                        variant_index: 1,
                        fields: vec![SymVal::Str(StrSym::Lit("json refinement error".into()))],
                    },
                ));
            }
            return Ok(());
        }

        // 未信頼の外部 JSON 文字列 / JsonValue: Ok(T の全細分化条件を満たす記号値) | Err(msg) に分岐
        let mut ok_st = pst.clone();
        let mut dummy_vars = Vec::new();
        let valid_val =
            make_symbolic_input(self.g, target_ty, &mut ok_st.facts, &mut dummy_vars, 0)?;
        if !self.g.prover.is_unsat(&ok_st.facts) {
            out.push(SymOutcome::Value(
                ok_st,
                res_ty.clone(),
                SymVal::EnumConcrete {
                    enum_id: res_enum,
                    type_args: res_targs.clone(),
                    variant_index: 0,
                    fields: vec![valid_val],
                },
            ));
        }

        out.push(SymOutcome::Value(
            pst,
            res_ty,
            SymVal::EnumConcrete {
                enum_id: res_enum,
                type_args: res_targs,
                variant_index: 1,
                fields: vec![SymVal::Str(StrSym::Lit("json decode error".into()))],
            },
        ));
        Ok(())
    }

    fn collect_value_refinement_cond(
        &mut self,
        val: &SymVal,
        ty: &Ty,
        facts: &mut Vec<SymTerm>,
    ) -> R<SymTerm> {
        match ty {
            Ty::Refine { base, binder, pred } => {
                let base_cond = self.collect_value_refinement_cond(val, base, facts)?;
                let vterm = val.project_refinement_term(self.g, facts);
                Ok(SymTerm::and(base_cond, pred.subst(*binder, &vterm)))
            }
            Ty::Struct(sid, targs) => {
                let mono = self.g.ensure_mono_struct(*sid, targs)?;
                let mut acc = SymTerm::Bool(true);
                if let SymVal::Struct { fields, .. } = val {
                    for (fname, fty, _) in &mono.fields {
                        if let Some((_, fv)) = fields.iter().find(|(n, _)| n == fname) {
                            let sub = self.collect_value_refinement_cond(fv, fty, facts)?;
                            acc = SymTerm::and(acc, sub);
                        }
                    }
                }
                Ok(acc)
            }
            Ty::Enum(eid, targs) => {
                let mono = self.g.ensure_mono_enum(*eid, targs)?;
                match val {
                    SymVal::EnumConcrete {
                        variant_index,
                        fields,
                        ..
                    } => {
                        let mut acc = SymTerm::Bool(true);
                        if let Some(mv) = mono.variants.get(*variant_index) {
                            for (fv, (_, fty, _)) in fields.iter().zip(&mv.fields) {
                                let sub = self.collect_value_refinement_cond(fv, fty, facts)?;
                                acc = SymTerm::and(acc, sub);
                            }
                        }
                        Ok(acc)
                    }
                    SymVal::EnumSym {
                        tag_var, variants, ..
                    } => {
                        let mut disj = SymTerm::Bool(false);
                        for (v_idx, (vfields, mv)) in
                            variants.iter().zip(&mono.variants).enumerate()
                        {
                            let mut conj = SymTerm::cmp(
                                CmpOp::Eq,
                                SymTerm::Var(*tag_var),
                                SymTerm::Int(v_idx as i128),
                            );
                            for (fv, (_, fty, _)) in vfields.iter().zip(&mv.fields) {
                                let sub = self.collect_value_refinement_cond(fv, fty, facts)?;
                                conj = SymTerm::and(conj, sub);
                            }
                            disj = SymTerm::or(disj, conj);
                        }
                        Ok(disj)
                    }
                    _ => Ok(SymTerm::Bool(true)),
                }
            }
            _ => Ok(SymTerm::Bool(true)),
        }
    }
}
