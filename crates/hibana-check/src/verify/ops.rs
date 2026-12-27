//! シンボリック実行エンジンの式評価（`match` パターン分解・二項演算・構造体/列挙型/配列生成・`Vec` read-over-write）。

use super::engine::{SymEngine, SymOutcome, SymState};
use super::sym_val::{StrSym, SymVal, VecBase, VecOp, VecSym};
use crate::smt::SymTerm;
use crate::ty::{SubstEnv, Ty, collect_type_facts};
use hibana_core::CmpOp;
use hibana_hir::{
    BinaryOp, HirEnumId, HirExpr, HirMatchArm, HirPat, HirPatKind, HirStructId, HirType,
};
use hibana_span::{R, Span};
use std::collections::HashMap;
use std::rc::Rc;

impl<'g, 'a> SymEngine<'g, 'a> {
    pub(crate) fn bind_pattern(
        &mut self,
        pat: &HirPat,
        scrut_ty: &Ty,
        scrut_val: &SymVal,
        st: SymState,
    ) -> R<Vec<SymState>> {
        if self.g.prover.is_unsat(&st.facts) {
            return Ok(Vec::new());
        }
        match &pat.kind {
            HirPatKind::Wildcard => Ok(vec![st]),
            HirPatKind::Bind(id, _) => {
                let mut nst = st;
                nst.locals
                    .insert(*id, (scrut_ty.clone(), scrut_val.clone()));
                Ok(vec![nst])
            }
            HirPatKind::Int(n) => {
                let mut nst = st;
                let vt = self.as_int_term(scrut_val);
                nst.facts
                    .push(SymTerm::cmp(CmpOp::Eq, vt, SymTerm::Int(i128::from(*n))));
                if self.g.prover.is_unsat(&nst.facts) {
                    Ok(Vec::new())
                } else {
                    Ok(vec![nst])
                }
            }
            HirPatKind::Bool(b) => {
                let mut nst = st;
                let vt = self.as_bool_term(scrut_val);
                nst.facts.push(if *b { vt } else { SymTerm::not(vt) });
                if self.g.prover.is_unsat(&nst.facts) {
                    Ok(Vec::new())
                } else {
                    Ok(vec![nst])
                }
            }
            HirPatKind::Str(lit) => {
                let mut nst = st;
                let eq = self.sym_vals_eq(scrut_val, &SymVal::Str(StrSym::Lit(lit.clone())));
                nst.facts.push(eq);
                if self.g.prover.is_unsat(&nst.facts) {
                    Ok(Vec::new())
                } else {
                    Ok(vec![nst])
                }
            }
            HirPatKind::Struct { struct_id, fields } => {
                let Ty::Struct(_, targs) = scrut_ty.unrefine().clone() else {
                    return Ok(Vec::new());
                };
                let mono = self.g.ensure_mono_struct(*struct_id, &targs)?;
                let mut active = vec![st];
                for ((fpat, (fname, fty, _)), idx) in fields.iter().zip(&mono.fields).zip(0usize..)
                {
                    let fval = match scrut_val {
                        SymVal::Struct { fields: sfs, .. } => {
                            sfs.get(idx).map(|(_, v)| v.clone()).unwrap_or(SymVal::Unit)
                        }
                        SymVal::Opaque(_, bt) => {
                            let ft = SymTerm::Field(Rc::new(bt.clone()), fname.clone());
                            match fty.unrefine() {
                                Ty::Int => SymVal::Int(ft),
                                Ty::Bool => SymVal::Bool(ft),
                                _ => SymVal::Opaque(fty.clone(), ft),
                            }
                        }
                        _ => SymVal::Unit,
                    };
                    let mut next = Vec::new();
                    for ast in active {
                        next.extend(self.bind_pattern(fpat, fty, &fval, ast)?);
                    }
                    active = next;
                }
                Ok(active)
            }
            HirPatKind::Variant {
                enum_id,
                variant_index,
                fields,
            } => {
                let Ty::Enum(_, targs) = scrut_ty.unrefine().clone() else {
                    return Ok(Vec::new());
                };
                let mono = self.g.ensure_mono_enum(*enum_id, &targs)?;
                let Some(vinfo) = mono.variants.get(*variant_index) else {
                    return Ok(Vec::new());
                };
                match scrut_val {
                    SymVal::EnumConcrete {
                        variant_index: actual_idx,
                        fields: actual_fields,
                        ..
                    } => {
                        if *actual_idx != *variant_index {
                            return Ok(Vec::new());
                        }
                        let mut active = vec![st];
                        for ((fpat, (_, fty, _)), fval) in
                            fields.iter().zip(&vinfo.fields).zip(actual_fields)
                        {
                            let mut next = Vec::new();
                            for ast in active {
                                next.extend(self.bind_pattern(fpat, fty, fval, ast)?);
                            }
                            active = next;
                        }
                        Ok(active)
                    }
                    SymVal::EnumSym {
                        tag_var, variants, ..
                    } => {
                        let mut nst = st;
                        nst.facts.push(SymTerm::cmp(
                            CmpOp::Eq,
                            SymTerm::Var(*tag_var),
                            SymTerm::Int(*variant_index as i128),
                        ));
                        if self.g.prover.is_unsat(&nst.facts) {
                            return Ok(Vec::new());
                        }
                        let mut active = vec![nst];
                        for ((fpat, (_, fty, _)), fval) in fields
                            .iter()
                            .zip(&vinfo.fields)
                            .zip(&variants[*variant_index])
                        {
                            let mut next = Vec::new();
                            for ast in active {
                                next.extend(self.bind_pattern(fpat, fty, fval, ast)?);
                            }
                            active = next;
                        }
                        Ok(active)
                    }
                    _ => {
                        // 再帰上限等で `Opaque` に丸められた ADT に対する新規フィールド生成
                        let mut nst = st;
                        let mut active_vals = Vec::with_capacity(vinfo.fields.len());
                        let mut dummy = Vec::new();
                        for (_, fty, _) in &vinfo.fields {
                            active_vals.push(super::sym_val::make_symbolic_input(
                                self.g,
                                fty,
                                &mut nst.facts,
                                &mut dummy,
                                2,
                            )?);
                        }
                        let mut active = vec![nst];
                        for ((fpat, (_, fty, _)), fval) in
                            fields.iter().zip(&vinfo.fields).zip(&active_vals)
                        {
                            let mut next = Vec::new();
                            for ast in active {
                                next.extend(self.bind_pattern(fpat, fty, fval, ast)?);
                            }
                            active = next;
                        }
                        Ok(active)
                    }
                }
            }
        }
    }

    /// `pat` に一致しない残余パス条件を `st` に追加して返す。
    fn exclude_pattern(&mut self, pat: &HirPat, scrut_val: &SymVal, st: SymState) -> Vec<SymState> {
        let Some(cond) = self.pattern_match_cond(pat, scrut_val) else {
            return Vec::new();
        };
        let mut nst = st;
        nst.facts.push(SymTerm::not(cond));
        if self.g.prover.is_unsat(&nst.facts) {
            Vec::new()
        } else {
            vec![nst]
        }
    }

    fn pattern_match_cond(&mut self, pat: &HirPat, val: &SymVal) -> Option<SymTerm> {
        match &pat.kind {
            HirPatKind::Wildcard | HirPatKind::Bind(..) => Some(SymTerm::Bool(true)),
            HirPatKind::Int(n) => {
                let vt = self.as_int_term(val);
                Some(SymTerm::cmp(CmpOp::Eq, vt, SymTerm::Int(i128::from(*n))))
            }
            HirPatKind::Bool(b) => {
                let vt = self.as_bool_term(val);
                Some(if *b { vt } else { SymTerm::not(vt) })
            }
            HirPatKind::Str(s) => Some(self.sym_vals_eq(val, &SymVal::Str(StrSym::Lit(s.clone())))),
            HirPatKind::Struct { fields, .. } => {
                let SymVal::Struct { fields: sfs, .. } = val else {
                    return Some(SymTerm::Bool(true));
                };
                let mut acc = SymTerm::Bool(true);
                for (fp, (_, fv)) in fields.iter().zip(sfs) {
                    acc = SymTerm::and(acc, self.pattern_match_cond(fp, fv)?);
                }
                Some(acc)
            }
            HirPatKind::Variant {
                variant_index,
                fields,
                ..
            } => match val {
                SymVal::EnumConcrete {
                    variant_index: actual_idx,
                    fields: actual_fields,
                    ..
                } => {
                    if *actual_idx != *variant_index {
                        return Some(SymTerm::Bool(false));
                    }
                    let mut acc = SymTerm::Bool(true);
                    for (fp, fv) in fields.iter().zip(actual_fields) {
                        acc = SymTerm::and(acc, self.pattern_match_cond(fp, fv)?);
                    }
                    Some(acc)
                }
                SymVal::EnumSym {
                    tag_var, variants, ..
                } => {
                    let mut acc = SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::Var(*tag_var),
                        SymTerm::Int(*variant_index as i128),
                    );
                    if let Some(vfs) = variants.get(*variant_index) {
                        for (fp, fv) in fields.iter().zip(vfs) {
                            acc = SymTerm::and(acc, self.pattern_match_cond(fp, fv)?);
                        }
                    }
                    Some(acc)
                }
                _ => None,
            },
        }
    }

    pub(crate) fn eval_match(
        &mut self,
        scrutinee: &HirExpr,
        arms: &[HirMatchArm],
        st: SymState,
        expected: Option<&Ty>,
    ) -> R<Vec<SymOutcome>> {
        let s_outs = self.eval_expr(scrutinee, st, None)?;
        let mut out = Vec::new();
        for so in s_outs {
            let SymOutcome::Value(sst, sty, sval) = so else {
                out.push(so);
                continue;
            };
            let mut remaining = vec![sst];
            for arm in arms {
                if remaining.is_empty() {
                    break;
                }
                let mut next_remaining = Vec::new();
                for rst in remaining {
                    let matched = self.bind_pattern(&arm.pat, &sty, &sval, rst.clone())?;
                    for mst in matched {
                        out.extend(self.eval_expr(&arm.body, mst, expected)?);
                    }
                    next_remaining.extend(self.exclude_pattern(&arm.pat, &sval, rst));
                }
                remaining = next_remaining;
            }
        }
        Ok(out)
    }

    pub(crate) fn eval_binary(
        &mut self,
        op: BinaryOp,
        lhs: &HirExpr,
        rhs: &HirExpr,
        st: SymState,
        span: Span,
    ) -> R<Vec<SymOutcome>> {
        // 短絡 `&&` / `||`
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            let l_outs = self.eval_expr(lhs, st, Some(&Ty::Bool))?;
            let mut out = Vec::new();
            for lo in l_outs {
                let SymOutcome::Value(lst, _, lval) = lo else {
                    out.push(lo);
                    continue;
                };
                let lt = self.as_bool_term(&lval);
                if op == BinaryOp::And {
                    let mut fst = lst.clone();
                    fst.facts.push(SymTerm::not(lt.clone()));
                    if !self.g.prover.is_unsat(&fst.facts) {
                        out.push(SymOutcome::Value(
                            fst,
                            Ty::Bool,
                            SymVal::Bool(SymTerm::Bool(false)),
                        ));
                    }
                    let mut tst = lst;
                    tst.facts.push(lt);
                    if !self.g.prover.is_unsat(&tst.facts) {
                        out.extend(self.eval_expr(rhs, tst, Some(&Ty::Bool))?);
                    }
                } else {
                    let mut tst = lst.clone();
                    tst.facts.push(lt.clone());
                    if !self.g.prover.is_unsat(&tst.facts) {
                        out.push(SymOutcome::Value(
                            tst,
                            Ty::Bool,
                            SymVal::Bool(SymTerm::Bool(true)),
                        ));
                    }
                    let mut fst = lst;
                    fst.facts.push(SymTerm::not(lt));
                    if !self.g.prover.is_unsat(&fst.facts) {
                        out.extend(self.eval_expr(rhs, fst, Some(&Ty::Bool))?);
                    }
                }
            }
            return Ok(out);
        }

        let (pairs, mut out) =
            self.eval_expr_list(&[lhs.clone(), rhs.clone()], st, &[None, None])?;
        for (mut pst, vals) in pairs {
            let ((lty, lval), (rty, rval)) = (&vals[0], &vals[1]);
            let base_l = lty.unrefine();
            let base_r = rty.unrefine();

            if op == BinaryOp::Add && *base_l == Ty::Str && *base_r == Ty::Str {
                let sval = match (&lval, &rval) {
                    (SymVal::Str(StrSym::Lit(a)), SymVal::Str(StrSym::Lit(b))) => {
                        SymVal::Str(StrSym::Lit(format!("{a}{b}")))
                    }
                    (SymVal::Str(sa), SymVal::Str(sb)) => {
                        let len = SymTerm::add(sa.len_term(), sb.len_term());
                        let tok =
                            SymTerm::App("$str_cat".into(), vec![sa.token_term(), sb.token_term()]);
                        SymVal::Str(StrSym::Sym { token: tok, len })
                    }
                    _ => SymVal::Str(StrSym::Lit(String::new())),
                };
                out.push(SymOutcome::Value(pst, Ty::Str, sval));
                continue;
            }

            if let Some(cmp) = match op {
                BinaryOp::Eq => Some(CmpOp::Eq),
                BinaryOp::Ne => Some(CmpOp::Ne),
                BinaryOp::Lt => Some(CmpOp::Lt),
                BinaryOp::Le => Some(CmpOp::Le),
                BinaryOp::Gt => Some(CmpOp::Gt),
                BinaryOp::Ge => Some(CmpOp::Ge),
                _ => None,
            } {
                let bterm = match (base_l, base_r) {
                    (Ty::Int, Ty::Int) => {
                        let la = self.as_int_term(lval);
                        let rb = self.as_int_term(rval);
                        SymTerm::cmp(cmp, la, rb)
                    }
                    (Ty::Float, Ty::Float) => {
                        let la = self.as_float_term(lval);
                        let rb = self.as_float_term(rval);
                        SymTerm::cmp(cmp, la, rb)
                    }
                    _ if matches!(cmp, CmpOp::Eq | CmpOp::Ne) => {
                        let eq_t = self.sym_vals_eq(lval, rval);
                        if cmp == CmpOp::Eq {
                            eq_t
                        } else {
                            SymTerm::not(eq_t)
                        }
                    }
                    (Ty::Str, Ty::Str) => match (lval, rval) {
                        (SymVal::Str(StrSym::Lit(a)), SymVal::Str(StrSym::Lit(b))) => {
                            let r = match cmp {
                                CmpOp::Lt => a < b,
                                CmpOp::Le => a <= b,
                                CmpOp::Gt => a > b,
                                CmpOp::Ge => a >= b,
                                CmpOp::Eq => a == b,
                                CmpOp::Ne => a != b,
                            };
                            SymTerm::Bool(r)
                        }
                        _ => self.g.fresh_opaque(),
                    },
                    _ => self.g.fresh_opaque(),
                };
                out.push(SymOutcome::Value(pst, Ty::Bool, SymVal::Bool(bterm)));
                continue;
            }

            if *base_l == Ty::Int && *base_r == Ty::Int {
                let la = self.as_int_term(lval);
                let rb = self.as_int_term(rval);
                if matches!(op, BinaryOp::Div | BinaryOp::Rem) {
                    let nz = SymTerm::cmp(CmpOp::Ne, rb.clone(), SymTerm::Int(0));
                    self.verify_goal_or_counterexample(&pst.facts, &nz, "0 で割らないこと", span)?;
                }
                let res = match op {
                    BinaryOp::Add => SymTerm::add(la, rb),
                    BinaryOp::Sub => SymTerm::sub(la, rb),
                    BinaryOp::Mul => self.symbolic_int_mul(&mut pst.facts, la, rb),
                    BinaryOp::Div => self.symbolic_int_div(&mut pst.facts, la, rb),
                    BinaryOp::Rem => self.symbolic_int_rem(&mut pst.facts, la, rb),
                    BinaryOp::Pow => match (&la, &rb) {
                        (SymTerm::Int(x), SymTerm::Int(y)) if *y >= 0 => {
                            if let Ok(e) = u32::try_from(*y)
                                && let Some(p) = x.checked_pow(e)
                            {
                                SymTerm::Int(p)
                            } else {
                                SymTerm::App("$pow".into(), vec![la, rb])
                            }
                        }
                        _ => SymTerm::App("$pow".into(), vec![la, rb]),
                    },
                    _ => unreachable!(),
                };
                out.push(SymOutcome::Value(pst, Ty::Int, SymVal::Int(res)));
            } else {
                let res = self.g.fresh_opaque();
                out.push(SymOutcome::Value(pst, Ty::Float, SymVal::Float(res)));
            }
        }
        Ok(out)
    }

    /// 定数除数 `k != 0` の商・剰余分解 `a == q * k + r` を事実集合に注入して厳密線形算術で扱えるようにする。
    fn symbolic_int_div(&mut self, facts: &mut Vec<SymTerm>, a: SymTerm, b: SymTerm) -> SymTerm {
        match (&a, &b) {
            (SymTerm::Int(x), SymTerm::Int(y)) if *y != 0 => return SymTerm::Int(x / y),
            (_, SymTerm::Int(1)) => return a,
            (_, SymTerm::Int(-1)) => return SymTerm::neg(a),
            (_, SymTerm::Int(k)) if *k > 1 => {
                let q = SymTerm::Var(self.g.fresh_sym_var());
                let r = SymTerm::Var(self.g.fresh_sym_var());
                facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    a.clone(),
                    SymTerm::add(SymTerm::mul(SymTerm::Int(*k), q.clone()), r.clone()),
                ));
                if self
                    .g
                    .prover
                    .prove(facts, &SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), a.clone()))
                {
                    facts.push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), r.clone()));
                    facts.push(SymTerm::cmp(CmpOp::Lt, r, SymTerm::Int(*k)));
                } else {
                    facts.push(SymTerm::cmp(CmpOp::Gt, r.clone(), SymTerm::Int(-*k)));
                    facts.push(SymTerm::cmp(CmpOp::Lt, r.clone(), SymTerm::Int(*k)));
                    facts.push(SymTerm::or(
                        SymTerm::and(
                            SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), a.clone()),
                            SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), r.clone()),
                        ),
                        SymTerm::and(
                            SymTerm::cmp(CmpOp::Le, a, SymTerm::Int(0)),
                            SymTerm::cmp(CmpOp::Le, r, SymTerm::Int(0)),
                        ),
                    ));
                }
                return q;
            }
            _ => {}
        }
        SymTerm::App("$div".into(), vec![a, b])
    }

    fn symbolic_int_rem(&mut self, facts: &mut Vec<SymTerm>, a: SymTerm, b: SymTerm) -> SymTerm {
        match (&a, &b) {
            (SymTerm::Int(x), SymTerm::Int(y)) if *y != 0 => return SymTerm::Int(x % y),
            (_, SymTerm::Int(1 | -1)) => return SymTerm::Int(0),
            (_, SymTerm::Int(k)) if *k > 1 => {
                let q = SymTerm::Var(self.g.fresh_sym_var());
                let r = SymTerm::Var(self.g.fresh_sym_var());
                facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    a.clone(),
                    SymTerm::add(SymTerm::mul(SymTerm::Int(*k), q), r.clone()),
                ));
                if self
                    .g
                    .prover
                    .prove(facts, &SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), a.clone()))
                {
                    facts.push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), r.clone()));
                    facts.push(SymTerm::cmp(CmpOp::Lt, r.clone(), SymTerm::Int(*k)));
                } else {
                    facts.push(SymTerm::cmp(CmpOp::Gt, r.clone(), SymTerm::Int(-*k)));
                    facts.push(SymTerm::cmp(CmpOp::Lt, r.clone(), SymTerm::Int(*k)));
                    facts.push(SymTerm::or(
                        SymTerm::and(
                            SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), a.clone()),
                            SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), r.clone()),
                        ),
                        SymTerm::and(
                            SymTerm::cmp(CmpOp::Le, a, SymTerm::Int(0)),
                            SymTerm::cmp(CmpOp::Le, r.clone(), SymTerm::Int(0)),
                        ),
                    ));
                }
                return r;
            }
            _ => {}
        }
        SymTerm::App("$rem".into(), vec![a, b])
    }

    pub(crate) fn eval_struct_lit(
        &mut self,
        struct_id: HirStructId,
        explicit_targs: &[HirType],
        fields: &[(String, HirExpr)],
        st: SymState,
        expected: Option<&Ty>,
        _span: Span,
    ) -> R<Vec<SymOutcome>> {
        let hst = self.g.structs_hir[&struct_id];
        let mut subst = SubstEnv::default();
        if !explicit_targs.is_empty() {
            for (tp, ta) in hst.type_params.iter().zip(explicit_targs) {
                subst.types.insert(tp.id, self.resolve_state_type(ta, &st)?);
            }
        } else if let Some(Ty::Struct(esid, etargs)) = expected.map(Ty::unrefine)
            && *esid == struct_id
        {
            for (tp, ta) in hst.type_params.iter().zip(etargs) {
                subst.types.insert(tp.id, ta.clone());
            }
        }
        let exprs: Vec<HirExpr> = fields.iter().map(|(_, e)| e.clone()).collect();
        let hints = vec![None; exprs.len()];
        let (pairs, mut out) = self.eval_expr_list(&exprs, st, &hints)?;
        for (mut pst, vals) in pairs {
            let mut local_subst = subst.clone();
            let mut map: HashMap<String, (Ty, SymVal, Span)> = HashMap::new();
            for ((fname, fexpr), (fty, fval)) in fields.iter().zip(vals) {
                if let Some((_, decl_hty)) = hst.fields.iter().find(|(n, _)| n == fname) {
                    let _ = self
                        .g
                        .match_hir_type_pattern(decl_hty, &fty, &mut local_subst)?;
                }
                map.insert(fname.clone(), (fty, fval, fexpr.span));
            }
            let targs: Vec<Ty> = hst
                .type_params
                .iter()
                .map(|tp| local_subst.types.get(&tp.id).cloned().unwrap_or(Ty::Unit))
                .collect();
            let mono = self.g.ensure_mono_struct(struct_id, &targs)?;
            let mut ordered = Vec::with_capacity(mono.fields.len());
            for (decl_name, decl_ty, _) in &mono.fields {
                if let Some((gty, gval, fsp)) = map.remove(decl_name) {
                    self.check_refinement_subtype(&mut pst, &gty, &gval, decl_ty, fsp)?;
                    ordered.push((decl_name.clone(), gval));
                }
            }
            out.push(SymOutcome::Value(
                pst,
                Ty::Struct(struct_id, targs.clone()),
                SymVal::Struct {
                    struct_id,
                    type_args: targs,
                    fields: ordered,
                },
            ));
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_enum_lit(
        &mut self,
        enum_id: HirEnumId,
        variant_index: usize,
        explicit_targs: &[HirType],
        fields: &[HirExpr],
        st: SymState,
        expected: Option<&Ty>,
        _span: Span,
    ) -> R<Vec<SymOutcome>> {
        let hen = self.g.enums_hir[&enum_id];
        let hvar = &hen.variants[variant_index];
        let mut subst = SubstEnv::default();
        if !explicit_targs.is_empty() {
            for (tp, ta) in hen.type_params.iter().zip(explicit_targs) {
                subst.types.insert(tp.id, self.resolve_state_type(ta, &st)?);
            }
        } else if let Some(Ty::Enum(eeid, etargs)) = expected.map(Ty::unrefine)
            && *eeid == enum_id
        {
            for (tp, ta) in hen.type_params.iter().zip(etargs) {
                subst.types.insert(tp.id, ta.clone());
            }
        }
        let hints = vec![None; fields.len()];
        let (pairs, mut out) = self.eval_expr_list(fields, st, &hints)?;
        for (mut pst, vals) in pairs {
            let mut local_subst = subst.clone();
            for ((_, fhty), (fty, _)) in hvar.fields.iter().zip(&vals) {
                let _ = self.g.match_hir_type_pattern(fhty, fty, &mut local_subst)?;
            }
            let targs: Vec<Ty> = hen
                .type_params
                .iter()
                .map(|tp| local_subst.types.get(&tp.id).cloned().unwrap_or(Ty::Unit))
                .collect();
            let mono = self.g.ensure_mono_enum(enum_id, &targs)?;
            let mvar = &mono.variants[variant_index];
            let mut fvals = Vec::with_capacity(vals.len());
            for (((fty, fval), (_, decl_ty, _)), fexpr) in
                vals.into_iter().zip(&mvar.fields).zip(fields)
            {
                self.check_refinement_subtype(&mut pst, &fty, &fval, decl_ty, fexpr.span)?;
                fvals.push(fval);
            }
            out.push(SymOutcome::Value(
                pst,
                Ty::Enum(enum_id, targs.clone()),
                SymVal::EnumConcrete {
                    enum_id,
                    type_args: targs,
                    variant_index,
                    fields: fvals,
                },
            ));
        }
        Ok(out)
    }

    pub(crate) fn eval_array(
        &mut self,
        elems: &[HirExpr],
        st: SymState,
        expected: Option<&Ty>,
        _span: Span,
    ) -> R<Vec<SymOutcome>> {
        let exp_elem = match expected.map(Ty::unrefine) {
            Some(Ty::Vec(inner)) => Some((**inner).clone()),
            _ => None,
        };
        if elems.is_empty() {
            let ety = exp_elem.unwrap_or(Ty::Unit);
            return Ok(vec![SymOutcome::Value(
                st,
                Ty::Vec(Box::new(ety.clone())),
                SymVal::Vec(VecSym::empty(ety)),
            )]);
        }
        let hints = vec![exp_elem.clone(); elems.len()];
        let (pairs, mut out) = self.eval_expr_list(elems, st, &hints)?;
        for (mut pst, vals) in pairs {
            let ety = exp_elem
                .clone()
                .unwrap_or_else(|| vals[0].0.unrefine().clone());
            let mut evals = Vec::with_capacity(vals.len());
            for ((fty, fval), e) in vals.into_iter().zip(elems) {
                self.check_refinement_subtype(&mut pst, &fty, &fval, &ety, e.span)?;
                evals.push(fval);
            }
            out.push(SymOutcome::Value(
                pst,
                Ty::Vec(Box::new(ety.clone())),
                SymVal::Vec(VecSym::from_elems(ety, evals)),
            ));
        }
        Ok(out)
    }

    /// `xs[idx]` の範囲証明と `Vec` の Read-over-Write（`set_at` / `push` / リテラル）完全分解。
    pub(crate) fn eval_index(
        &mut self,
        base: &HirExpr,
        index: &HirExpr,
        st: SymState,
        span: Span,
    ) -> R<Vec<SymOutcome>> {
        let (pairs, mut out) =
            self.eval_expr_list(&[base.clone(), index.clone()], st, &[None, Some(Ty::Int)])?;
        for (pst, vals) in pairs {
            let ((vty, vval), (_, ival)) = (&vals[0], &vals[1]);
            let Ty::Vec(elem_ty) = vty.unrefine().clone() else {
                return self.g.err("添字アクセスは Vec<T> にのみ使えます", span);
            };
            let idx_term = self.as_int_term(ival);
            let SymVal::Vec(vs) = vval else {
                let fresh = self.make_uninterpreted_val(&elem_ty, "$vec_get", vec![idx_term], &pst);
                let mut nst = pst;
                if let SymVal::Int(ref t) = fresh {
                    collect_type_facts(&elem_ty, t, &mut nst.facts);
                }
                out.push(SymOutcome::Value(nst, *elem_ty, fresh));
                continue;
            };
            let bounds = SymTerm::and(
                SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), idx_term.clone()),
                SymTerm::cmp(CmpOp::Lt, idx_term.clone(), vs.len_term()),
            );
            self.verify_goal_or_counterexample(
                &pst.facts,
                &bounds,
                "配列の添字が範囲内であること",
                span,
            )?;
            let read_outs = self.read_vec_at(vs, vs.ops.len(), &idx_term, pst, &elem_ty);
            out.extend(read_outs);
        }
        Ok(out)
    }

    fn read_vec_at(
        &mut self,
        vs: &VecSym,
        op_count: usize,
        idx: &SymTerm,
        st: SymState,
        elem_ty: &Ty,
    ) -> Vec<SymOutcome> {
        if op_count == 0 {
            let mut nst = st;
            let val = match &vs.base {
                VecBase::Empty => SymVal::Unit,
                VecBase::Sym { token, .. } => {
                    let app = SymTerm::App("$vec_at".into(), vec![token.clone(), idx.clone()]);
                    collect_type_facts(elem_ty, &app, &mut nst.facts);
                    self.wrap_term_as_val(elem_ty, app)
                }
            };
            return vec![SymOutcome::Value(nst, elem_ty.clone(), val)];
        }

        match &vs.ops[op_count - 1] {
            VecOp::SetAt(set_idx, set_val) => {
                let eq_cond = SymTerm::cmp(CmpOp::Eq, idx.clone(), set_idx.clone());
                if self.g.prover.prove(&st.facts, &eq_cond) {
                    return vec![SymOutcome::Value(st, elem_ty.clone(), set_val.clone())];
                }
                let ne_cond = SymTerm::cmp(CmpOp::Ne, idx.clone(), set_idx.clone());
                if self.g.prover.prove(&st.facts, &ne_cond) {
                    return self.read_vec_at(vs, op_count - 1, idx, st, elem_ty);
                }
                let mut outs = Vec::new();
                let mut hit_st = st.clone();
                hit_st.facts.push(eq_cond);
                if !self.g.prover.is_unsat(&hit_st.facts) {
                    outs.push(SymOutcome::Value(hit_st, elem_ty.clone(), set_val.clone()));
                }
                let mut miss_st = st;
                miss_st.facts.push(ne_cond);
                if !self.g.prover.is_unsat(&miss_st.facts) {
                    outs.extend(self.read_vec_at(vs, op_count - 1, idx, miss_st, elem_ty));
                }
                outs
            }
            VecOp::Push(pushed_val) => {
                let prev_len = self.vec_prefix_len(vs, op_count - 1);
                let at_end = SymTerm::cmp(CmpOp::Eq, idx.clone(), prev_len.clone());
                if self.g.prover.prove(&st.facts, &at_end) {
                    return vec![SymOutcome::Value(st, elem_ty.clone(), pushed_val.clone())];
                }
                let before_end = SymTerm::cmp(CmpOp::Lt, idx.clone(), prev_len);
                if self.g.prover.prove(&st.facts, &before_end) {
                    return self.read_vec_at(vs, op_count - 1, idx, st, elem_ty);
                }
                let mut outs = Vec::new();
                let mut hit_st = st.clone();
                hit_st.facts.push(at_end);
                if !self.g.prover.is_unsat(&hit_st.facts) {
                    outs.push(SymOutcome::Value(
                        hit_st,
                        elem_ty.clone(),
                        pushed_val.clone(),
                    ));
                }
                let mut miss_st = st;
                miss_st.facts.push(before_end);
                if !self.g.prover.is_unsat(&miss_st.facts) {
                    outs.extend(self.read_vec_at(vs, op_count - 1, idx, miss_st, elem_ty));
                }
                outs
            }
        }
    }

    fn vec_prefix_len(&self, vs: &VecSym, op_count: usize) -> SymTerm {
        let mut cur = match &vs.base {
            VecBase::Empty => SymTerm::Int(0),
            VecBase::Sym { len, .. } => len.clone(),
        };
        for op in &vs.ops[..op_count] {
            if matches!(op, VecOp::Push(_)) {
                cur = SymTerm::add(cur, SymTerm::Int(1));
            }
        }
        cur
    }

    pub(crate) fn wrap_term_as_val(&self, ty: &Ty, term: SymTerm) -> SymVal {
        match ty.unrefine() {
            Ty::Unit => SymVal::Unit,
            Ty::Int => SymVal::Int(term),
            Ty::Float => SymVal::Float(term),
            Ty::Bool => SymVal::Bool(term),
            Ty::Str => {
                let len = SymTerm::Len(Rc::new(term.clone()));
                SymVal::Str(StrSym::Sym { token: term, len })
            }
            Ty::Vec(et) => {
                let len = SymTerm::Len(Rc::new(term.clone()));
                SymVal::Vec(VecSym {
                    elem_ty: (**et).clone(),
                    base: VecBase::Sym { token: term, len },
                    ops: Vec::new(),
                })
            }
            _ => SymVal::Opaque(ty.clone(), term),
        }
    }

    pub(crate) fn make_uninterpreted_val(
        &mut self,
        ty: &Ty,
        name: &str,
        args: Vec<SymTerm>,
        _st: &SymState,
    ) -> SymVal {
        let app = SymTerm::App(name.to_string(), args);
        self.wrap_term_as_val(ty, app)
    }
}
