//! パス感度付きシンボリック実行エンジン（純粋関数の境界深さ付きインライン展開・SSA 局所状態・分岐分解・ADT/Vec 性質・反例診断）。

use super::lemma::LemmaSummary;
use super::sym_val::{
    ParamModelSpec, StrSym, SymVal, VecBase, VecOp, VecSym, render_counterexample_val,
};
use crate::decl::GlobalCtx;
use crate::smt::{SymTerm, SymVar};
use crate::ty::{SubstEnv, Ty};
use hibana_core::CmpOp;
use hibana_hir::{
    BuiltinCall, HirBlock, HirExpr, HirExprKind, HirFnId, HirLocalId, HirStmt, HirType, UnaryOp,
};
use hibana_span::{Error, R, Span};
use std::collections::HashMap;
use std::rc::Rc;

const MAX_SYM_PATHS: usize = 96;
const MAX_LOOP_UNROLL: usize = 8;

pub(crate) type EvalListResult = (Vec<(SymState, Vec<(Ty, SymVal)>)>, Vec<SymOutcome>);

/// 1 本の到達可能シンボリック実行パス状態。
#[derive(Clone)]
pub(crate) struct SymState {
    pub(crate) locals: HashMap<HirLocalId, (Ty, SymVal)>,
    pub(crate) facts: Vec<SymTerm>,
    pub(crate) subst: SubstEnv,
}

/// ブロック・関数本体のパス終了状態。
#[derive(Clone)]
pub(crate) enum SymOutcome {
    Value(SymState, Ty, SymVal),
    Return(SymState, Ty, SymVal),
    Break(SymState),
    Continue(SymState),
}

pub(crate) struct SymEngine<'g, 'a> {
    pub(crate) g: &'g mut GlobalCtx<'a>,
    pub(crate) verify_name: &'g str,
    pub(crate) root_params: &'g [ParamModelSpec],
    pub(crate) root_model_vars: &'g [SymVar],
    pub(crate) lemmas: &'g HashMap<HirFnId, LemmaSummary>,
    pub(crate) inline_depth: usize,
    /// 現在帰納法ステップ証明中の補題関数 ID（自己再帰呼び出しのみインライン展開を打ち切って帰納仮定を使う）。
    pub(crate) self_lemma_id: Option<HirFnId>,
    /// インライン展開中の `panic` を到達不能前提違反または証明失敗として扱うフラグ（`true`: `assert` 失敗として反例報告）。
    pub(crate) assert_on_panic: bool,
    /// トップレベル `verify` 本体内の `assume` が少なくとも 1 本の到達可能パスを残したかを追跡するためのフラグ。
    pub(crate) saw_top_assume: bool,
}

impl<'g, 'a> SymEngine<'g, 'a> {
    pub(crate) fn exec_block(
        &mut self,
        block: &HirBlock,
        init_states: Vec<SymState>,
    ) -> R<Vec<SymOutcome>> {
        let mut active = init_states;
        let mut finished = Vec::new();

        for stmt in &block.stmts {
            if active.is_empty() {
                break;
            }
            let outcomes = self.exec_stmt(stmt, active)?;
            active = Vec::new();
            for out in outcomes {
                match out {
                    SymOutcome::Value(st, _, _) => {
                        if !self.g.prover.is_unsat(&st.facts) {
                            active.push(st);
                        }
                    }
                    other => finished.push(other),
                }
            }
            if active.len() > MAX_SYM_PATHS {
                active.truncate(MAX_SYM_PATHS);
            }
        }

        if let Some(tail) = &block.tail {
            for st in active {
                if self.g.prover.is_unsat(&st.facts) {
                    continue;
                }
                let expr_outs = self.eval_expr(tail, st, None)?;
                finished.extend(expr_outs);
            }
        } else {
            for st in active {
                if !self.g.prover.is_unsat(&st.facts) {
                    finished.push(SymOutcome::Value(st, Ty::Unit, SymVal::Unit));
                }
            }
        }

        Ok(finished)
    }

    fn exec_stmt(&mut self, stmt: &HirStmt, states: Vec<SymState>) -> R<Vec<SymOutcome>> {
        let mut out = Vec::new();
        for st in states {
            if self.g.prover.is_unsat(&st.facts) {
                continue;
            }
            match stmt {
                HirStmt::Let {
                    id, ty, init, span, ..
                } => {
                    let ann_ty = match ty {
                        Some(hty) => Some(self.resolve_state_type(hty, &st)?),
                        None => None,
                    };
                    let evals = self.eval_expr(init, st, ann_ty.as_ref())?;
                    for eo in evals {
                        match eo {
                            SymOutcome::Value(mut next_st, got_ty, val) => {
                                let final_ty = if let Some(ref et) = ann_ty {
                                    self.check_refinement_subtype(
                                        &mut next_st,
                                        &got_ty,
                                        &val,
                                        et,
                                        *span,
                                    )?;
                                    et.clone()
                                } else {
                                    got_ty
                                };
                                next_st.locals.insert(*id, (final_ty, val));
                                out.push(SymOutcome::Value(next_st, Ty::Unit, SymVal::Unit));
                            }
                            other => out.push(other),
                        }
                    }
                }
                HirStmt::LetPat { pat, init, .. } => {
                    let evals = self.eval_expr(init, st, None)?;
                    for eo in evals {
                        match eo {
                            SymOutcome::Value(next_st, got_ty, val) => {
                                let matched = self.bind_pattern(pat, &got_ty, &val, next_st)?;
                                for mst in matched {
                                    out.push(SymOutcome::Value(mst, Ty::Unit, SymVal::Unit));
                                }
                            }
                            other => out.push(other),
                        }
                    }
                }
                HirStmt::Assign {
                    target,
                    value,
                    span,
                    ..
                } => {
                    let var_ty = st
                        .locals
                        .get(target)
                        .map(|(t, _)| t.clone())
                        .unwrap_or(Ty::Unit);
                    let evals = self.eval_expr(value, st, Some(&var_ty))?;
                    for eo in evals {
                        match eo {
                            SymOutcome::Value(mut next_st, got_ty, val) => {
                                self.check_refinement_subtype(
                                    &mut next_st,
                                    &got_ty,
                                    &val,
                                    &var_ty,
                                    *span,
                                )?;
                                next_st.locals.insert(*target, (var_ty.clone(), val));
                                out.push(SymOutcome::Value(next_st, Ty::Unit, SymVal::Unit));
                            }
                            other => out.push(other),
                        }
                    }
                }
                HirStmt::Return { value, .. } => match value {
                    Some(v) => {
                        let evals = self.eval_expr(v, st, None)?;
                        for eo in evals {
                            match eo {
                                SymOutcome::Value(nst, ty, val) => {
                                    out.push(SymOutcome::Return(nst, ty, val));
                                }
                                other => out.push(other),
                            }
                        }
                    }
                    None => out.push(SymOutcome::Return(st, Ty::Unit, SymVal::Unit)),
                },
                HirStmt::Break { .. } => out.push(SymOutcome::Break(st)),
                HirStmt::Continue { .. } => out.push(SymOutcome::Continue(st)),
                HirStmt::While { cond, body, .. } => {
                    let loop_outs = self.exec_while(cond, body, st)?;
                    out.extend(loop_outs);
                }
                HirStmt::Expr(e) => {
                    if self.inline_depth == 0
                        && matches!(
                            e.kind,
                            HirExprKind::CallBuiltin {
                                builtin: BuiltinCall::VerifyAssume,
                                ..
                            }
                        )
                    {
                        self.saw_top_assume = true;
                    }
                    let evals = self.eval_expr(e, st, None)?;
                    for eo in evals {
                        match eo {
                            SymOutcome::Value(nst, _, _) => {
                                out.push(SymOutcome::Value(nst, Ty::Unit, SymVal::Unit));
                            }
                            other => out.push(other),
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    fn exec_while(
        &mut self,
        cond: &HirExpr,
        body: &HirBlock,
        init_st: SymState,
    ) -> R<Vec<SymOutcome>> {
        let mut active = vec![init_st];
        let mut exited = Vec::new();
        let mutated = crate::effects::collect_mutated_locals_block(body);

        for _step in 0..MAX_LOOP_UNROLL {
            if active.is_empty() {
                break;
            }
            let mut next_iter = Vec::new();
            for st in active {
                let cond_outs = self.eval_expr(cond, st, Some(&Ty::Bool))?;
                for co in cond_outs {
                    let SymOutcome::Value(cst, _, cval) = co else {
                        exited.push(co);
                        continue;
                    };
                    let cterm = self.as_bool_term(&cval);
                    // false 分岐（ループ脱出）
                    let mut exit_st = cst.clone();
                    exit_st.facts.push(SymTerm::not(cterm.clone()));
                    if !self.g.prover.is_unsat(&exit_st.facts) {
                        exited.push(SymOutcome::Value(exit_st, Ty::Unit, SymVal::Unit));
                    }
                    // true 分岐（本体実行）
                    let mut body_st = cst;
                    body_st.facts.push(cterm);
                    if self.g.prover.is_unsat(&body_st.facts) {
                        continue;
                    }
                    let body_outs = self.exec_block(body, vec![body_st])?;
                    for bo in body_outs {
                        match bo {
                            SymOutcome::Value(bst, _, _) | SymOutcome::Continue(bst) => {
                                next_iter.push(bst);
                            }
                            SymOutcome::Break(bst) => {
                                exited.push(SymOutcome::Value(bst, Ty::Unit, SymVal::Unit));
                            }
                            SymOutcome::Return(..) => exited.push(bo),
                        }
                    }
                }
            }
            active = next_iter;
            if active.len() > MAX_SYM_PATHS {
                active.truncate(MAX_SYM_PATHS);
            }
        }

        // 有界展開上限を超えて残ったパスは、書き換え局所変数を抽象化（Havoc）して後続へ合流させる
        for mut st in active {
            for mid in &mutated {
                if let Some((mty, _)) = st.locals.get(mid).cloned() {
                    let mut dummy_vars = Vec::new();
                    let fresh = super::sym_val::make_symbolic_input(
                        self.g,
                        &mty,
                        &mut st.facts,
                        &mut dummy_vars,
                        1,
                    )?;
                    st.locals.insert(*mid, (mty, fresh));
                }
            }
            exited.push(SymOutcome::Value(st, Ty::Unit, SymVal::Unit));
        }

        Ok(exited)
    }

    pub(crate) fn eval_expr(
        &mut self,
        expr: &HirExpr,
        st: SymState,
        expected: Option<&Ty>,
    ) -> R<Vec<SymOutcome>> {
        if self.g.prover.is_unsat(&st.facts) {
            return Ok(Vec::new());
        }
        let span = expr.span;
        match &expr.kind {
            HirExprKind::Unit => Ok(vec![SymOutcome::Value(st, Ty::Unit, SymVal::Unit)]),
            HirExprKind::Int(n) => Ok(vec![SymOutcome::Value(
                st,
                Ty::Int,
                SymVal::Int(SymTerm::Int(i128::from(*n))),
            )]),
            HirExprKind::Float(x) => Ok(vec![SymOutcome::Value(
                st,
                Ty::Float,
                SymVal::Float(SymTerm::float(*x)),
            )]),
            HirExprKind::Bool(b) => Ok(vec![SymOutcome::Value(
                st,
                Ty::Bool,
                SymVal::Bool(SymTerm::Bool(*b)),
            )]),
            HirExprKind::Str(s) => Ok(vec![SymOutcome::Value(
                st,
                Ty::Str,
                SymVal::Str(StrSym::Lit(s.clone())),
            )]),
            HirExprKind::Local(id) => {
                let Some((ty, val)) = st.locals.get(id).cloned() else {
                    return self.g.err("未定義の局所変数です", span);
                };
                Ok(vec![SymOutcome::Value(st, ty, val)])
            }
            HirExprKind::Unary { op, expr: inner } => {
                let evals = self.eval_expr(inner, st, None)?;
                let mut out = Vec::new();
                for eo in evals {
                    let SymOutcome::Value(nst, ity, ival) = eo else {
                        out.push(eo);
                        continue;
                    };
                    match op {
                        UnaryOp::Not => {
                            let bt = self.as_bool_term(&ival);
                            out.push(SymOutcome::Value(
                                nst,
                                Ty::Bool,
                                SymVal::Bool(SymTerm::not(bt)),
                            ));
                        }
                        UnaryOp::Neg => match ity.unrefine() {
                            Ty::Int => {
                                let it = self.as_int_term(&ival);
                                out.push(SymOutcome::Value(
                                    nst,
                                    Ty::Int,
                                    SymVal::Int(SymTerm::neg(it)),
                                ));
                            }
                            Ty::Float => {
                                let ft = self.as_float_term(&ival);
                                out.push(SymOutcome::Value(
                                    nst,
                                    Ty::Float,
                                    SymVal::Float(SymTerm::neg(ft)),
                                ));
                            }
                            _ => {
                                return self
                                    .g
                                    .err("単項 '-' は int または float にのみ使えます", span);
                            }
                        },
                    }
                }
                Ok(out)
            }
            HirExprKind::Binary { op, lhs, rhs } => self.eval_binary(*op, lhs, rhs, st, span),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c_outs = self.eval_expr(cond, st, Some(&Ty::Bool))?;
                let mut out = Vec::new();
                for co in c_outs {
                    let SymOutcome::Value(cst, _, cval) = co else {
                        out.push(co);
                        continue;
                    };
                    let cterm = self.as_bool_term(&cval);

                    let mut then_st = cst.clone();
                    then_st.facts.push(cterm.clone());
                    if !self.g.prover.is_unsat(&then_st.facts) {
                        out.extend(self.exec_block(then_branch, vec![then_st])?);
                    }

                    let mut else_st = cst;
                    else_st.facts.push(SymTerm::not(cterm));
                    if !self.g.prover.is_unsat(&else_st.facts) {
                        if let Some(eb) = else_branch {
                            out.extend(self.eval_expr(eb, else_st, expected)?);
                        } else {
                            out.push(SymOutcome::Value(else_st, Ty::Unit, SymVal::Unit));
                        }
                    }
                }
                Ok(out)
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.eval_match(scrutinee, arms, st, expected)
            }
            HirExprKind::Block(b) => self.exec_block(b, vec![st]),
            HirExprKind::StructLit {
                struct_id,
                type_args,
                fields,
            } => self.eval_struct_lit(*struct_id, type_args, fields, st, expected, span),
            HirExprKind::Field { base, field } => {
                let b_outs = self.eval_expr(base, st, None)?;
                let mut out = Vec::new();
                for bo in b_outs {
                    let SymOutcome::Value(bst, bty, bval) = bo else {
                        out.push(bo);
                        continue;
                    };
                    let Ty::Struct(sid, targs) = bty.unrefine().clone() else {
                        return self.g.err("フィールド参照は構造体にのみ使えます", span);
                    };
                    let mono = self.g.ensure_mono_struct(sid, &targs)?;
                    let Some((_, fty, _)) = mono.fields.iter().find(|(n, _, _)| n == field) else {
                        return self
                            .g
                            .err(format!("構造体にフィールド {field} はありません"), span);
                    };
                    let fval = match &bval {
                        SymVal::Struct { fields: sfs, .. } => sfs
                            .iter()
                            .find(|(n, _)| n == field)
                            .map(|(_, v)| v.clone())
                            .unwrap_or(SymVal::Unit),
                        SymVal::Opaque(_, bt) => {
                            let ft = SymTerm::Field(Rc::new(bt.clone()), field.clone());
                            match fty.unrefine() {
                                Ty::Int => SymVal::Int(ft),
                                Ty::Bool => SymVal::Bool(ft),
                                _ => SymVal::Opaque(fty.clone(), ft),
                            }
                        }
                        _ => SymVal::Unit,
                    };
                    out.push(SymOutcome::Value(bst, fty.clone(), fval));
                }
                Ok(out)
            }
            HirExprKind::EnumLit {
                enum_id,
                variant_index,
                type_args,
                fields,
            } => self.eval_enum_lit(
                *enum_id,
                *variant_index,
                type_args,
                fields,
                st,
                expected,
                span,
            ),
            HirExprKind::Array(elems) => self.eval_array(elems, st, expected, span),
            HirExprKind::Index { base, index } => self.eval_index(base, index, st, span),
            HirExprKind::CallBuiltin { builtin, args } => {
                self.eval_builtin(builtin, args, st, span)
            }
            HirExprKind::CallFn {
                callee,
                type_args,
                args,
            } => self.eval_call_fn(*callee, type_args, args, st, expected, span),
            HirExprKind::MethodCall {
                from_mod,
                receiver,
                method,
                type_args,
                args,
            } => self.eval_method_call(
                *from_mod, receiver, method, type_args, args, st, expected, span,
            ),
            HirExprKind::CallEffect { trait_id, .. } => {
                let tname = self.g.trait_name(*trait_id);
                self.g.err(
                    format!(
                        "verify ブロック内では副作用ケイパビリティ {tname} を呼び出せません（純粋計算 with {{}} のみ許可されます）"
                    ),
                    span,
                )
            }
            HirExprKind::Propagate { expr: inner, .. } => {
                // `Result` / `Option` の `?` 伝播: Ok/Some は中身を取り出し、Err/None は早期 Return する
                let evals = self.eval_expr(inner, st, None)?;
                let mut out = Vec::new();
                for eo in evals {
                    let SymOutcome::Value(nst, ity, ival) = eo else {
                        out.push(eo);
                        continue;
                    };
                    let Ty::Enum(eid, targs) = ity.unrefine().clone() else {
                        return self
                            .g
                            .err("'?' は Result または Option にのみ使えます", span);
                    };
                    let is_opt = eid == self.g.hir.option_enum;
                    let ok_idx = usize::from(is_opt); // Result::Ok=0, Option::Some=1
                    let err_idx = 1 - ok_idx;
                    match ival {
                        SymVal::EnumConcrete {
                            variant_index,
                            mut fields,
                            ..
                        } => {
                            if variant_index == ok_idx {
                                let inner_ty = targs.first().cloned().unwrap_or(Ty::Unit);
                                let v = fields.pop().unwrap_or(SymVal::Unit);
                                out.push(SymOutcome::Value(nst, inner_ty, v));
                            } else {
                                out.push(SymOutcome::Return(
                                    nst,
                                    ity.clone(),
                                    SymVal::EnumConcrete {
                                        enum_id: eid,
                                        type_args: targs,
                                        variant_index,
                                        fields,
                                    },
                                ));
                            }
                        }
                        SymVal::EnumSym {
                            tag_var, variants, ..
                        } => {
                            let mut ok_st = nst.clone();
                            ok_st.facts.push(SymTerm::cmp(
                                CmpOp::Eq,
                                SymTerm::Var(tag_var),
                                SymTerm::Int(ok_idx as i128),
                            ));
                            if !self.g.prover.is_unsat(&ok_st.facts) {
                                let inner_ty = targs.first().cloned().unwrap_or(Ty::Unit);
                                let v = variants[ok_idx].first().cloned().unwrap_or(SymVal::Unit);
                                out.push(SymOutcome::Value(ok_st, inner_ty, v));
                            }
                            let mut err_st = nst;
                            err_st.facts.push(SymTerm::cmp(
                                CmpOp::Eq,
                                SymTerm::Var(tag_var),
                                SymTerm::Int(err_idx as i128),
                            ));
                            if !self.g.prover.is_unsat(&err_st.facts) {
                                out.push(SymOutcome::Return(
                                    err_st,
                                    ity,
                                    SymVal::EnumConcrete {
                                        enum_id: eid,
                                        type_args: targs,
                                        variant_index: err_idx,
                                        fields: variants[err_idx].clone(),
                                    },
                                ));
                            }
                        }
                        other => out.push(SymOutcome::Value(nst, ity, other)),
                    }
                }
                Ok(out)
            }
            HirExprKind::TryBlock(b) => self.exec_block(b, vec![st]),
            _ => self
                .g
                .err("verify ブロック内で未対応の式が含まれています", span),
        }
    }

    pub(crate) fn eval_expr_list(
        &mut self,
        exprs: &[HirExpr],
        init_st: SymState,
        hints: &[Option<Ty>],
    ) -> R<EvalListResult> {
        let mut partial: Vec<(SymState, Vec<(Ty, SymVal)>)> = vec![(init_st, Vec::new())];
        let mut early = Vec::new();
        for (idx, e) in exprs.iter().enumerate() {
            let hint = hints.get(idx).and_then(|h| h.as_ref());
            let mut next_partial = Vec::new();
            for (st, acc) in partial {
                let outs = self.eval_expr(e, st, hint)?;
                for o in outs {
                    match o {
                        SymOutcome::Value(nst, ty, val) => {
                            let mut nacc = acc.clone();
                            nacc.push((ty, val));
                            next_partial.push((nst, nacc));
                        }
                        other => early.push(other),
                    }
                }
            }
            partial = next_partial;
        }
        Ok((partial, early))
    }

    pub(crate) fn resolve_state_type(&mut self, hty: &HirType, st: &SymState) -> R<Ty> {
        let mut env_syms = HashMap::new();
        for (lid, (_, val)) in &st.locals {
            env_syms.insert(*lid, val.to_refinement_term(self.g));
        }
        self.g.resolve_type(hty, &st.subst, None, &env_syms)
    }

    pub(crate) fn check_refinement_subtype(
        &mut self,
        st: &mut SymState,
        _got_ty: &Ty,
        val: &SymVal,
        expected: &Ty,
        span: Span,
    ) -> R<()> {
        if let Ty::Refine { base, binder, pred } = expected {
            self.check_refinement_subtype(st, _got_ty, val, base, span)?;
            let vterm = match val {
                SymVal::Vec(vs) => {
                    let proxy = SymTerm::Var(self.g.fresh_sym_var());
                    st.facts.push(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::Len(Rc::new(proxy.clone())),
                        vs.len_term(),
                    ));
                    proxy
                }
                SymVal::Str(ss) => {
                    let proxy = SymTerm::Var(self.g.fresh_sym_var());
                    st.facts.push(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::Len(Rc::new(proxy.clone())),
                        ss.len_term(),
                    ));
                    proxy
                }
                other => other.to_refinement_term(self.g),
            };
            let goal = pred.subst(*binder, &vterm);
            if !self.g.prover.prove(&st.facts, &goal) {
                return Err(self.counterexample_error(
                    &st.facts,
                    &goal,
                    "細分化型の事前条件を満たすことを証明できません",
                    span,
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn verify_goal_or_counterexample(
        &mut self,
        facts: &[SymTerm],
        goal: &SymTerm,
        goal_desc: &str,
        span: Span,
    ) -> R<()> {
        if self.g.prover.prove(facts, goal) {
            return Ok(());
        }
        Err(self.counterexample_error(facts, goal, goal_desc, span))
    }

    pub(crate) fn counterexample_error(
        &mut self,
        facts: &[SymTerm],
        goal: &SymTerm,
        goal_desc: &str,
        span: Span,
    ) -> Error {
        let model = self
            .g
            .prover
            .find_counterexample_model(facts, goal, self.root_model_vars);
        let line = span.start.line;
        let msg = if self.root_params.is_empty() {
            format!(
                "証明失敗 ['{}']: 行 {} の {} が偽になります",
                self.verify_name, line, goal_desc
            )
        } else {
            let bindings: Vec<String> = self
                .root_params
                .iter()
                .map(|p| {
                    format!(
                        "{} = {}",
                        p.name,
                        render_counterexample_val(self.g, &p.val, &model, facts)
                    )
                })
                .collect();
            format!(
                "証明失敗 ['{}']: 反例 {} のとき行 {} の {} が偽になります",
                self.verify_name,
                bindings.join(", "),
                line,
                goal_desc
            )
        };
        Error::new(msg).at(span).with_sources(&self.g.hir.sources)
    }

    pub(crate) fn as_int_term(&mut self, v: &SymVal) -> SymTerm {
        match v {
            SymVal::Int(t) | SymVal::Opaque(_, t) => t.clone(),
            _ => self.g.fresh_opaque(),
        }
    }

    pub(crate) fn as_float_term(&mut self, v: &SymVal) -> SymTerm {
        match v {
            SymVal::Float(t) | SymVal::Opaque(_, t) => t.clone(),
            _ => self.g.fresh_opaque(),
        }
    }

    pub(crate) fn as_bool_term(&mut self, v: &SymVal) -> SymTerm {
        match v {
            SymVal::Bool(t) => match t {
                SymTerm::Var(sv) => SymTerm::cmp(CmpOp::Ne, SymTerm::Var(*sv), SymTerm::Int(0)),
                other => other.clone(),
            },
            SymVal::Opaque(_, t) => t.clone(),
            _ => SymTerm::Bool(false),
        }
    }

    /// 構造的等値（`int`, `bool`, `String`, `Struct`, `Enum`, `Vec`, `Opaque`）を記号論理式 `SymTerm` へ変換する。
    pub(crate) fn sym_vals_eq(&mut self, a: &SymVal, b: &SymVal) -> SymTerm {
        match (a, b) {
            (SymVal::Unit, SymVal::Unit) => SymTerm::Bool(true),
            (SymVal::Int(x), SymVal::Int(y)) | (SymVal::Float(x), SymVal::Float(y)) => {
                SymTerm::cmp(CmpOp::Eq, x.clone(), y.clone())
            }
            (SymVal::Bool(x), SymVal::Bool(y)) => {
                let bx = self.as_bool_term(&SymVal::Bool(x.clone()));
                let by = self.as_bool_term(&SymVal::Bool(y.clone()));
                SymTerm::or(
                    SymTerm::and(bx.clone(), by.clone()),
                    SymTerm::and(SymTerm::not(bx), SymTerm::not(by)),
                )
            }
            (SymVal::Str(sa), SymVal::Str(sb)) => match (sa, sb) {
                (StrSym::Lit(x), StrSym::Lit(y)) => SymTerm::Bool(x == y),
                _ => SymTerm::and(
                    SymTerm::cmp(CmpOp::Eq, sa.len_term(), sb.len_term()),
                    SymTerm::cmp(CmpOp::Eq, sa.token_term(), sb.token_term()),
                ),
            },
            (SymVal::Struct { fields: fa, .. }, SymVal::Struct { fields: fb, .. }) => {
                let mut acc = SymTerm::Bool(true);
                for ((_, va), (_, vb)) in fa.iter().zip(fb) {
                    acc = SymTerm::and(acc, self.sym_vals_eq(va, vb));
                }
                acc
            }
            (
                SymVal::EnumConcrete {
                    variant_index: va,
                    fields: fa,
                    ..
                },
                SymVal::EnumConcrete {
                    variant_index: vb,
                    fields: fb,
                    ..
                },
            ) => {
                if va != vb {
                    return SymTerm::Bool(false);
                }
                let mut acc = SymTerm::Bool(true);
                for (xa, xb) in fa.iter().zip(fb) {
                    acc = SymTerm::and(acc, self.sym_vals_eq(xa, xb));
                }
                acc
            }
            (
                SymVal::EnumSym {
                    tag_var, variants, ..
                },
                SymVal::EnumConcrete {
                    variant_index,
                    fields,
                    ..
                },
            )
            | (
                SymVal::EnumConcrete {
                    variant_index,
                    fields,
                    ..
                },
                SymVal::EnumSym {
                    tag_var, variants, ..
                },
            ) => {
                let mut acc = SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Var(*tag_var),
                    SymTerm::Int(*variant_index as i128),
                );
                if let Some(vfields) = variants.get(*variant_index) {
                    for (xa, xb) in vfields.iter().zip(fields) {
                        acc = SymTerm::and(acc, self.sym_vals_eq(xa, xb));
                    }
                }
                acc
            }
            (
                SymVal::EnumSym {
                    tag_var: ta,
                    variants: va,
                    ..
                },
                SymVal::EnumSym {
                    tag_var: tb,
                    variants: vb,
                    ..
                },
            ) => {
                let mut disj = SymTerm::Bool(false);
                for (idx, (fa, fb)) in va.iter().zip(vb).enumerate() {
                    let mut conj = SymTerm::and(
                        SymTerm::cmp(CmpOp::Eq, SymTerm::Var(*ta), SymTerm::Int(idx as i128)),
                        SymTerm::cmp(CmpOp::Eq, SymTerm::Var(*tb), SymTerm::Int(idx as i128)),
                    );
                    for (xa, xb) in fa.iter().zip(fb) {
                        conj = SymTerm::and(conj, self.sym_vals_eq(xa, xb));
                    }
                    disj = SymTerm::or(disj, conj);
                }
                disj
            }
            (SymVal::Vec(va), SymVal::Vec(vb)) => self.vec_syms_eq(va, vb),
            (SymVal::Opaque(_, ta), SymVal::Opaque(_, tb)) => {
                SymTerm::cmp(CmpOp::Eq, ta.clone(), tb.clone())
            }
            _ => SymTerm::Bool(false),
        }
    }

    fn vec_syms_eq(&mut self, a: &VecSym, b: &VecSym) -> SymTerm {
        if a == b {
            return SymTerm::Bool(true);
        }
        if matches!(a.base, VecBase::Empty)
            && matches!(b.base, VecBase::Empty)
            && a.ops.iter().all(|o| matches!(o, VecOp::Push(_)))
            && b.ops.iter().all(|o| matches!(o, VecOp::Push(_)))
        {
            if a.ops.len() != b.ops.len() {
                return SymTerm::Bool(false);
            }
            let mut acc = SymTerm::Bool(true);
            for (oa, ob) in a.ops.iter().zip(&b.ops) {
                if let (VecOp::Push(ea), VecOp::Push(eb)) = (oa, ob) {
                    acc = SymTerm::and(acc, self.sym_vals_eq(ea, eb));
                }
            }
            return acc;
        }
        let len_eq = SymTerm::cmp(CmpOp::Eq, a.len_term(), b.len_term());
        match (&a.base, a.ops.is_empty(), &b.base, b.ops.is_empty()) {
            (VecBase::Sym { token: ta, .. }, true, VecBase::Sym { token: tb, .. }, true) => {
                SymTerm::and(len_eq, SymTerm::cmp(CmpOp::Eq, ta.clone(), tb.clone()))
            }
            _ => SymTerm::Bool(false),
        }
    }
}
