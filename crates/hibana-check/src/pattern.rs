//! `match` と `let` パターン分解の型検査・網羅性検査・Z3 分岐条件伝播・決定木コンパイル。

use crate::mono::{CheckedExpr, FnChecker, LocalEntry};
use crate::pattern_matrix::{
    MatrixRow, Occ, cast_tree_leaves, default_rows, expand_matrix_bool, expand_matrix_int_eq,
    expand_matrix_int_ne, expand_matrix_str_eq, expand_matrix_str_ne, expand_matrix_struct,
    expand_matrix_variant, join_leaf_types, join_rep, remove_vec_at, specialize_bool_rows,
    specialize_int_rows, specialize_str_rows, specialize_struct_rows, specialize_variant_rows,
    splice_vec,
};
use crate::refine::{cast_expr_rep, expr_to_block};
use crate::smt::SymTerm;
use crate::ty::{Ty, collect_type_facts, join_int_rep};
use hibana_core::{Block, CmpOp, Expr, ExprKind, IntRep, Lit, PhysicalRep, Stmt, TagArm};
use hibana_hir::{HirExpr, HirLocalId, HirMatchArm, HirPat, HirPatKind};
use hibana_span::{R, Span};
use std::rc::Rc;

impl<'g, 'a> FnChecker<'g, 'a> {
    /// `let Point { x, y } = init` の反駁不能パターン分解を `Stmt::Let` 列へ展開する。
    pub fn lower_let_pat(
        &mut self,
        pat: &HirPat,
        init_checked: CheckedExpr,
        span: Span,
        out: &mut Vec<Stmt>,
    ) -> R<()> {
        let tmp_id = self.g.fresh_core_local();
        let occ = Occ {
            local_id: tmp_id,
            ty: init_checked.ty,
            rep: init_checked.core.rep.clone(),
            sym: init_checked.sym,
        };
        out.push(Stmt::Let {
            id: tmp_id,
            name: "$pat_root".into(),
            mutable: false,
            rep: occ.rep.clone(),
            init: init_checked.core,
            span,
        });
        self.destructure_struct_pat(pat, &occ, out)
    }

    fn destructure_struct_pat(&mut self, pat: &HirPat, occ: &Occ, out: &mut Vec<Stmt>) -> R<()> {
        match &pat.kind {
            HirPatKind::Wildcard => Ok(()),
            HirPatKind::Bind(hid, name) => {
                let cid = self.g.fresh_core_local();
                let st = if matches!(occ.ty.unrefine(), Ty::Struct(..) | Ty::Enum(..)) {
                    collect_type_facts(&occ.ty, &occ.sym, &mut self.facts);
                    occ.sym.clone()
                } else {
                    let sv = self.g.fresh_sym_var();
                    let st = if *occ.ty.unrefine() == Ty::Float {
                        SymTerm::FloatVar(sv)
                    } else {
                        SymTerm::Var(sv)
                    };
                    collect_type_facts(&occ.ty, &st, &mut self.facts);
                    self.bind_value_equality_fact(&occ.ty, &st, &occ.sym);
                    st
                };
                self.locals.insert(
                    *hid,
                    LocalEntry {
                        core_id: cid,
                        name: name.clone(),
                        mutable: false,
                        ty: occ.ty.clone(),
                        rep: occ.rep.clone(),
                        sym: st,
                    },
                );
                out.push(Stmt::Let {
                    id: cid,
                    name: name.clone(),
                    mutable: false,
                    rep: occ.rep.clone(),
                    init: Expr::new(ExprKind::Local(occ.local_id), occ.rep.clone(), pat.span),
                    span: pat.span,
                });
                Ok(())
            }
            HirPatKind::Struct { struct_id, fields } => {
                let Ty::Struct(actual_sid, ref type_args) = occ.ty.unrefine().clone() else {
                    return self.g.err("構造体パターンには構造体型が必要です", pat.span);
                };
                if actual_sid != *struct_id {
                    return self.g.err("構造体パターンの型が一致しません", pat.span);
                }
                let mono_st = self.g.ensure_mono_struct(actual_sid, type_args)?;
                if fields.len() != mono_st.fields.len() {
                    return self
                        .g
                        .err("構造体パターンのフィールド数が一致しません", pat.span);
                }
                for (fidx, (sub_pat, (fname, fty, frep))) in
                    fields.iter().zip(&mono_st.fields).enumerate()
                {
                    if matches!(sub_pat.kind, HirPatKind::Wildcard) {
                        continue;
                    }
                    let f_local = self.g.fresh_core_local();
                    let fsym = SymTerm::Field(Rc::new(occ.sym.clone()), fname.clone());
                    collect_type_facts(fty, &fsym, &mut self.facts);
                    out.push(Stmt::Let {
                        id: f_local,
                        name: format!("$pf_{fname}"),
                        mutable: false,
                        rep: frep.clone(),
                        init: Expr::new(
                            ExprKind::FieldGet {
                                base: Box::new(Expr::new(
                                    ExprKind::Local(occ.local_id),
                                    occ.rep.clone(),
                                    sub_pat.span,
                                )),
                                struct_id: mono_st.core_id,
                                field_index: fidx,
                            },
                            frep.clone(),
                            sub_pat.span,
                        ),
                        span: sub_pat.span,
                    });
                    let sub_occ = Occ {
                        local_id: f_local,
                        ty: fty.clone(),
                        rep: frep.clone(),
                        sym: fsym,
                    };
                    self.destructure_struct_pat(sub_pat, &sub_occ, out)?;
                }
                Ok(())
            }
            _ => self
                .g
                .err("let 分解では反駁可能なパターンは使えません", pat.span),
        }
    }

    /// `match scrutinee { arms... }` の網羅性検査・決定木コンパイル・Z3 分岐条件伝播。
    pub fn check_match(
        &mut self,
        scrutinee: &HirExpr,
        arms: &[HirMatchArm],
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        if arms.is_empty() {
            return self.g.err("match には少なくとも 1 つの腕が必要です", span);
        }
        let c_scrut = self.check_expr(scrutinee, None)?;

        for arm in arms {
            self.validate_pat_type(&arm.pat, &c_scrut.ty)?;
        }

        let saved_exh_facts = self.facts.len();
        collect_type_facts(&c_scrut.ty, &c_scrut.sym, &mut self.facts);
        let pat_rows: Vec<Vec<&HirPat>> = arms.iter().map(|a| vec![&a.pat]).collect();
        let root_syms = [Some(c_scrut.sym.clone())];
        let missing_res =
            self.find_missing_pattern(&pat_rows, std::slice::from_ref(&c_scrut.ty), &root_syms);
        self.facts.truncate(saved_exh_facts);
        if let Some(missing) = missing_res? {
            return self
                .g
                .err(format!("match が網羅していません（不足: {missing}）"), span);
        }

        let root_local = self.g.fresh_core_local();
        let root_occ = Occ {
            local_id: root_local,
            ty: c_scrut.ty.clone(),
            rep: c_scrut.core.rep.clone(),
            sym: c_scrut.sym.clone(),
        };

        let rows: Vec<MatrixRow<'_>> = arms
            .iter()
            .map(|a| MatrixRow {
                pats: vec![&a.pat],
                binds: Vec::new(),
                body: &a.body,
                arm_span: a.span,
            })
            .collect();

        let mut leaf_tys: Vec<(Ty, PhysicalRep)> = Vec::new();
        let tree_expr =
            self.compile_match_matrix(&[root_occ], &rows, expected, &mut leaf_tys, span)?;

        let (final_ty, final_rep) = if let Some(exp_ty) = expected {
            let er = self.g.physical_rep_of_ty(exp_ty, &self.facts)?;
            (exp_ty.clone(), er)
        } else {
            join_leaf_types(&leaf_tys)
        };

        let tree_casted = cast_tree_leaves(tree_expr, &final_rep, span);
        let blk = Block {
            stmts: vec![Stmt::Let {
                id: root_local,
                name: "$match_scrut".into(),
                mutable: false,
                rep: c_scrut.core.rep.clone(),
                init: c_scrut.core,
                span: scrutinee.span,
            }],
            tail: Some(Box::new(tree_casted)),
            rep: final_rep.clone(),
        };
        let res_sym = self.g.fresh_opaque();
        collect_type_facts(&final_ty, &res_sym, &mut self.facts);
        Ok(CheckedExpr {
            core: Expr::new(ExprKind::Block(blk), final_rep, span),
            ty: final_ty,
            sym: res_sym,
        })
    }

    fn validate_pat_type(&mut self, pat: &HirPat, ty: &Ty) -> R<()> {
        match (&pat.kind, ty.unrefine()) {
            (HirPatKind::Wildcard | HirPatKind::Bind(..), _) => Ok(()),
            (HirPatKind::Int(_), Ty::Int) => Ok(()),
            (HirPatKind::Bool(_), Ty::Bool) => Ok(()),
            (HirPatKind::Str(_), Ty::Str) => Ok(()),
            (HirPatKind::Struct { struct_id, fields }, Ty::Struct(actual_sid, targs))
                if struct_id == actual_sid =>
            {
                let info = self.g.ensure_mono_struct(*actual_sid, targs)?;
                if fields.len() != info.fields.len() {
                    return self
                        .g
                        .err("構造体パターンのフィールド数が一致しません", pat.span);
                }
                for (fp, (_, fty, _)) in fields.iter().zip(&info.fields) {
                    self.validate_pat_type(fp, fty)?;
                }
                Ok(())
            }
            (
                HirPatKind::Variant {
                    enum_id,
                    variant_index,
                    fields,
                },
                Ty::Enum(actual_eid, targs),
            ) if enum_id == actual_eid => {
                let info = self.g.ensure_mono_enum(*actual_eid, targs)?;
                let Some(vinfo) = info.variants.get(*variant_index) else {
                    return self.g.err("不正な構築子番号です", pat.span);
                };
                if fields.len() != vinfo.fields.len() {
                    return self.g.err("構築子パターンの引数数が一致しません", pat.span);
                }
                for (fp, (_, fty, _)) in fields.iter().zip(&vinfo.fields) {
                    self.validate_pat_type(fp, fty)?;
                }
                Ok(())
            }
            _ => {
                let expected_name = ty.display_name(&self.g.struct_names, &self.g.enum_names);
                self.g.err(
                    format!("パターンの型が照合対象の型 {expected_name} と一致しません"),
                    pat.span,
                )
            }
        }
    }

    /// Maranget のパターン行列網羅性アルゴリズム（細分化型・分岐事実による到達不能バリアント刈り込み付き）。
    fn find_missing_pattern(
        &mut self,
        rows: &[Vec<&HirPat>],
        tys: &[Ty],
        syms: &[Option<SymTerm>],
    ) -> R<Option<String>> {
        if tys.is_empty() {
            return Ok(if rows.is_empty() {
                Some("_".into())
            } else {
                None
            });
        }
        let head_full_ty = &tys[0];
        let head_ty = head_full_ty.unrefine().clone();
        let rest_tys = &tys[1..];
        let head_sym_opt = syms.first().and_then(|s| s.clone());
        let rest_syms: &[Option<SymTerm>] = if syms.is_empty() { &[] } else { &syms[1..] };

        if rows.is_empty() && !matches!(head_ty, Ty::Enum(..)) {
            return Ok(Some(vec!["_"; tys.len()].join(", ")));
        }

        if !rows.is_empty()
            && rows
                .iter()
                .all(|r| matches!(r[0].kind, HirPatKind::Wildcard | HirPatKind::Bind(..)))
        {
            let next_rows: Vec<Vec<&HirPat>> = rows.iter().map(|r| r[1..].to_vec()).collect();
            return Ok(self
                .find_missing_pattern(&next_rows, rest_tys, rest_syms)?
                .map(|m| {
                    if rest_tys.is_empty() {
                        "_".into()
                    } else {
                        format!("_, {m}")
                    }
                }));
        }

        match head_ty {
            Ty::Struct(sid, targs) => {
                let info = self.g.ensure_mono_struct(sid, &targs)?;
                let arity = info.fields.len();
                let piv_sym = head_sym_opt.unwrap_or_else(|| SymTerm::Var(self.g.fresh_sym_var()));
                let saved = self.facts.len();
                collect_type_facts(head_full_ty, &piv_sym, &mut self.facts);
                let mut sub_tys: Vec<Ty> = Vec::with_capacity(arity + rest_tys.len());
                let mut sub_syms: Vec<Option<SymTerm>> =
                    Vec::with_capacity(arity + rest_syms.len());
                for (fname, fty, _) in &info.fields {
                    let fsym = SymTerm::Field(Rc::new(piv_sym.clone()), fname.clone());
                    collect_type_facts(fty, &fsym, &mut self.facts);
                    sub_tys.push(fty.clone());
                    sub_syms.push(Some(fsym));
                }
                if self.g.prover.is_unsat(&self.facts) {
                    self.facts.truncate(saved);
                    return Ok(None);
                }
                sub_tys.extend_from_slice(rest_tys);
                sub_syms.extend_from_slice(rest_syms);
                let spec_rows = specialize_struct_rows(rows, arity);
                let res = self.find_missing_pattern(&spec_rows, &sub_tys, &sub_syms)?;
                self.facts.truncate(saved);
                if let Some(m) = res {
                    let sname = &self.g.struct_names[&sid];
                    return Ok(Some(format!("{sname}({m})")));
                }
                Ok(None)
            }
            Ty::Enum(eid, targs) => {
                let info = self.g.ensure_mono_enum(eid, &targs)?;
                let piv_sym = head_sym_opt.unwrap_or_else(|| SymTerm::Var(self.g.fresh_sym_var()));
                for (v_idx, vinfo) in info.variants.iter().enumerate() {
                    let raw_vname = self.g.enums_hir[&eid].variants[v_idx].name.clone();
                    let is_record = self.g.enums_hir[&eid].variants[v_idx].is_record;
                    let saved = self.facts.len();
                    collect_type_facts(head_full_ty, &piv_sym, &mut self.facts);
                    self.facts.push(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::VariantTag(Rc::new(piv_sym.clone())),
                        SymTerm::Str(raw_vname.as_str().into()),
                    ));
                    let arity = vinfo.fields.len();
                    let mut sub_tys: Vec<Ty> = Vec::with_capacity(arity + rest_tys.len());
                    let mut sub_syms: Vec<Option<SymTerm>> =
                        Vec::with_capacity(arity + rest_syms.len());
                    for (fname, fty, _) in &vinfo.fields {
                        let fsym = SymTerm::Field(Rc::new(piv_sym.clone()), fname.clone());
                        collect_type_facts(fty, &fsym, &mut self.facts);
                        sub_tys.push(fty.clone());
                        sub_syms.push(Some(fsym));
                    }
                    if self.g.prover.is_unsat(&self.facts) {
                        self.facts.truncate(saved);
                        continue;
                    }
                    sub_tys.extend_from_slice(rest_tys);
                    sub_syms.extend_from_slice(rest_syms);
                    let spec_rows = specialize_variant_rows(rows, v_idx, arity);
                    let res = self.find_missing_pattern(&spec_rows, &sub_tys, &sub_syms)?;
                    self.facts.truncate(saved);
                    if let Some(m) = res {
                        let vname = &vinfo.name;
                        let witness = if arity == 0 {
                            vname.clone()
                        } else if is_record {
                            let subs: Vec<&str> = m.split(", ").take(arity).collect();
                            let pairs: Vec<String> = vinfo
                                .fields
                                .iter()
                                .zip(subs)
                                .map(|((fnm, _, _), sv)| format!("{fnm}: {sv}"))
                                .collect();
                            format!("{vname} {{ {} }}", pairs.join(", "))
                        } else {
                            let subs: Vec<&str> = m.split(", ").take(arity).collect();
                            format!("{vname}({})", subs.join(", "))
                        };
                        return Ok(Some(witness));
                    }
                }
                Ok(None)
            }
            Ty::Bool => {
                for b in [true, false] {
                    let saved = self.facts.len();
                    if let Some(ref ps) = head_sym_opt {
                        self.facts
                            .push(SymTerm::cmp(CmpOp::Eq, ps.clone(), SymTerm::Bool(b)));
                        if self.g.prover.is_unsat(&self.facts) {
                            self.facts.truncate(saved);
                            continue;
                        }
                    }
                    let spec = specialize_bool_rows(rows, b);
                    let res = self.find_missing_pattern(&spec, rest_tys, rest_syms)?;
                    self.facts.truncate(saved);
                    if let Some(m) = res {
                        let head = b.to_string();
                        return Ok(Some(if rest_tys.is_empty() {
                            head
                        } else {
                            format!("{head}, {m}")
                        }));
                    }
                }
                Ok(None)
            }
            Ty::Int | Ty::Str => {
                let mut seen_ints = Vec::new();
                let mut seen_strs = Vec::new();
                for r in rows {
                    match &r[0].kind {
                        HirPatKind::Int(n) if !seen_ints.contains(n) => seen_ints.push(*n),
                        HirPatKind::Str(s) if !seen_strs.contains(s) => seen_strs.push(s.clone()),
                        _ => {}
                    }
                }
                for n in seen_ints {
                    let spec = specialize_int_rows(rows, n);
                    if let Some(m) = self.find_missing_pattern(&spec, rest_tys, rest_syms)? {
                        return Ok(Some(format!("{n}, {m}")));
                    }
                }
                for s in seen_strs {
                    let spec = specialize_str_rows(rows, &s);
                    if let Some(m) = self.find_missing_pattern(&spec, rest_tys, rest_syms)? {
                        return Ok(Some(format!("'{s}', {m}")));
                    }
                }
                let def_rows = default_rows(rows);
                if let Some(m) = self.find_missing_pattern(&def_rows, rest_tys, rest_syms)? {
                    return Ok(Some(if rest_tys.is_empty() {
                        "_".into()
                    } else {
                        format!("_, {m}")
                    }));
                }
                Ok(None)
            }
            _ => {
                let def_rows = default_rows(rows);
                self.find_missing_pattern(&def_rows, rest_tys, rest_syms)
            }
        }
    }

    fn compile_match_matrix<'p>(
        &mut self,
        occs: &[Occ],
        rows: &[MatrixRow<'p>],
        expected: Option<&Ty>,
        leaf_tys: &mut Vec<(Ty, PhysicalRep)>,
        span: Span,
    ) -> R<Expr> {
        let Some(first_row) = rows.first() else {
            return Ok(Expr::new(
                ExprKind::Panic(Box::new(Expr::new(
                    ExprKind::Lit(Lit::Str("一致する match の腕がありません".into())),
                    PhysicalRep::Str,
                    span,
                ))),
                PhysicalRep::Never,
                span,
            ));
        };

        if first_row
            .pats
            .iter()
            .all(|p| matches!(p.kind, HirPatKind::Wildcard | HirPatKind::Bind(..)))
        {
            let mut all_binds = first_row.binds.clone();
            for (pat, occ) in first_row.pats.iter().zip(occs) {
                if let HirPatKind::Bind(hid, bname) = &pat.kind {
                    all_binds.push((*hid, bname.clone(), occ.clone()));
                }
            }
            return self.compile_match_leaf(
                &all_binds,
                first_row.body,
                expected,
                leaf_tys,
                first_row.arm_span,
            );
        }

        let col = first_row
            .pats
            .iter()
            .position(|p| !matches!(p.kind, HirPatKind::Wildcard | HirPatKind::Bind(..)))
            .unwrap_or(0);

        let piv = occs[col].clone();
        match piv.ty.unrefine().clone() {
            Ty::Struct(sid, targs) => {
                let info = self.g.ensure_mono_struct(sid, &targs)?;
                let mut proj_stmts = Vec::with_capacity(info.fields.len());
                let mut field_occs = Vec::with_capacity(info.fields.len());
                let saved_facts = self.facts.len();
                for (fidx, (fname, fty, frep)) in info.fields.iter().enumerate() {
                    let flocal = self.g.fresh_core_local();
                    let fsym = SymTerm::Field(Rc::new(piv.sym.clone()), fname.clone());
                    collect_type_facts(fty, &fsym, &mut self.facts);
                    proj_stmts.push(Stmt::Let {
                        id: flocal,
                        name: format!("$mf_{fname}"),
                        mutable: false,
                        rep: frep.clone(),
                        init: Expr::new(
                            ExprKind::FieldGet {
                                base: Box::new(Expr::new(
                                    ExprKind::Local(piv.local_id),
                                    piv.rep.clone(),
                                    span,
                                )),
                                struct_id: info.core_id,
                                field_index: fidx,
                            },
                            frep.clone(),
                            span,
                        ),
                        span,
                    });
                    field_occs.push(Occ {
                        local_id: flocal,
                        ty: fty.clone(),
                        rep: frep.clone(),
                        sym: fsym,
                    });
                }
                let new_occs = splice_vec(occs, col, &field_occs);
                let new_rows = expand_matrix_struct(rows, col, &piv, info.fields.len());
                let inner =
                    self.compile_match_matrix(&new_occs, &new_rows, expected, leaf_tys, span)?;
                self.facts.truncate(saved_facts);
                let rep = inner.rep.clone();
                Ok(Expr::new(
                    ExprKind::Block(Block {
                        stmts: proj_stmts,
                        tail: Some(Box::new(inner)),
                        rep: rep.clone(),
                    }),
                    rep,
                    span,
                ))
            }
            Ty::Enum(eid, targs) => {
                let info = self.g.ensure_mono_enum(eid, &targs)?;
                let mut tag_arms = Vec::with_capacity(info.variants.len());
                let mut arm_rep = PhysicalRep::Never;
                for (v_idx, vinfo) in info.variants.iter().enumerate() {
                    let saved_facts = self.facts.len();
                    let raw_vname = self.g.enums_hir[&eid].variants[v_idx].name.clone();
                    collect_type_facts(&piv.ty, &piv.sym, &mut self.facts);
                    self.facts.push(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::VariantTag(Rc::new(piv.sym.clone())),
                        SymTerm::Str(raw_vname.as_str().into()),
                    ));
                    let mut bindings = Vec::with_capacity(vinfo.fields.len());
                    let mut field_occs = Vec::with_capacity(vinfo.fields.len());
                    for (fname, fty, frep) in &vinfo.fields {
                        let flocal = self.g.fresh_core_local();
                        let fsv = self.g.fresh_sym_var();
                        let fsym = if *fty.unrefine() == Ty::Float {
                            SymTerm::FloatVar(fsv)
                        } else {
                            SymTerm::Var(fsv)
                        };
                        collect_type_facts(fty, &fsym, &mut self.facts);
                        self.g.emit_struct_field_facts(
                            &piv.sym,
                            fname,
                            fty,
                            &fsym,
                            &mut self.facts,
                        );
                        bindings.push((Some(flocal), frep.clone()));
                        field_occs.push(Occ {
                            local_id: flocal,
                            ty: fty.clone(),
                            rep: frep.clone(),
                            sym: fsym,
                        });
                    }
                    let new_occs = splice_vec(occs, col, &field_occs);
                    let spec_rows =
                        expand_matrix_variant(rows, col, &piv, v_idx, vinfo.fields.len());
                    let branch_expr =
                        self.compile_match_matrix(&new_occs, &spec_rows, expected, leaf_tys, span)?;
                    self.facts.truncate(saved_facts);
                    if arm_rep == PhysicalRep::Never {
                        arm_rep = branch_expr.rep.clone();
                    } else if let (PhysicalRep::Int(a), PhysicalRep::Int(b)) =
                        (&arm_rep, &branch_expr.rep)
                    {
                        arm_rep = PhysicalRep::Int(join_int_rep(*a, *b));
                    }
                    let br_rep = branch_expr.rep.clone();
                    tag_arms.push(TagArm {
                        variant_index: v_idx,
                        bindings,
                        body: expr_to_block(branch_expr, br_rep),
                    });
                }
                Ok(Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(Expr::new(
                            ExprKind::Local(piv.local_id),
                            piv.rep.clone(),
                            span,
                        )),
                        enum_id: info.core_id,
                        arms: tag_arms,
                        default: None,
                    },
                    arm_rep,
                    span,
                ))
            }
            Ty::Int => {
                let HirPatKind::Int(lit_n) = first_row.pats[col].kind else {
                    unreachable!()
                };
                let lit_rep = IntRep::from_bounds(lit_n, lit_n);
                let piv_int_rep = piv.rep.as_int().unwrap_or(IntRep::Int64);
                let common = join_int_rep(piv_int_rep, lit_rep);
                let lhs = cast_expr_rep(
                    Expr::new(ExprKind::Local(piv.local_id), piv.rep.clone(), span),
                    &PhysicalRep::Int(common),
                    span,
                );
                let rhs = Expr::new(
                    ExprKind::Lit(Lit::Int(lit_n)),
                    PhysicalRep::Int(common),
                    span,
                );
                let cond = Expr::new(
                    ExprKind::IntCmp {
                        op: CmpOp::Eq,
                        lhs: Box::new(lhs),
                        rhs: Box::new(rhs),
                        operand_rep: common,
                    },
                    PhysicalRep::Bool,
                    span,
                );

                let rest_occs = remove_vec_at(occs, col);
                let then_rows = expand_matrix_int_eq(rows, col, &piv, lit_n);
                let else_rows = expand_matrix_int_ne(rows, col, lit_n);

                let saved_facts = self.facts.len();
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    piv.sym.clone(),
                    SymTerm::Int(i128::from(lit_n)),
                ));
                let then_expr =
                    self.compile_match_matrix(&rest_occs, &then_rows, expected, leaf_tys, span)?;
                self.facts.truncate(saved_facts);

                self.facts.push(SymTerm::cmp(
                    CmpOp::Ne,
                    piv.sym.clone(),
                    SymTerm::Int(i128::from(lit_n)),
                ));
                let else_expr =
                    self.compile_match_matrix(occs, &else_rows, expected, leaf_tys, span)?;
                self.facts.truncate(saved_facts);

                let rep = join_rep(&then_expr.rep, &else_expr.rep);
                let then_r = then_expr.rep.clone();
                let else_r = else_expr.rep.clone();
                Ok(Expr::new(
                    ExprKind::If {
                        cond: Box::new(cond),
                        then_branch: expr_to_block(then_expr, then_r),
                        else_branch: Some(expr_to_block(else_expr, else_r)),
                    },
                    rep,
                    span,
                ))
            }
            Ty::Bool => {
                let HirPatKind::Bool(lit_b) = first_row.pats[col].kind else {
                    unreachable!()
                };
                let scrut = Expr::new(ExprKind::Local(piv.local_id), PhysicalRep::Bool, span);
                let cond = if lit_b {
                    scrut
                } else {
                    Expr::new(ExprKind::Not(Box::new(scrut)), PhysicalRep::Bool, span)
                };
                let rest_occs = remove_vec_at(occs, col);
                let then_rows = expand_matrix_bool(rows, col, &piv, lit_b);
                let else_rows = expand_matrix_bool(rows, col, &piv, !lit_b);

                let saved_facts = self.facts.len();
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    piv.sym.clone(),
                    SymTerm::Bool(lit_b),
                ));
                let then_expr =
                    self.compile_match_matrix(&rest_occs, &then_rows, expected, leaf_tys, span)?;
                self.facts.truncate(saved_facts);

                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    piv.sym.clone(),
                    SymTerm::Bool(!lit_b),
                ));
                let else_expr =
                    self.compile_match_matrix(&rest_occs, &else_rows, expected, leaf_tys, span)?;
                self.facts.truncate(saved_facts);

                let rep = join_rep(&then_expr.rep, &else_expr.rep);
                let tr = then_expr.rep.clone();
                let er = else_expr.rep.clone();
                Ok(Expr::new(
                    ExprKind::If {
                        cond: Box::new(cond),
                        then_branch: expr_to_block(then_expr, tr),
                        else_branch: Some(expr_to_block(else_expr, er)),
                    },
                    rep,
                    span,
                ))
            }
            Ty::Str => {
                let HirPatKind::Str(ref lit_s) = first_row.pats[col].kind else {
                    unreachable!()
                };
                let lit_s_clone = lit_s.clone();
                let cond = Expr::new(
                    ExprKind::StrCmp {
                        op: CmpOp::Eq,
                        lhs: Box::new(Expr::new(
                            ExprKind::Local(piv.local_id),
                            PhysicalRep::Str,
                            span,
                        )),
                        rhs: Box::new(Expr::new(
                            ExprKind::Lit(Lit::Str(lit_s_clone.clone())),
                            PhysicalRep::Str,
                            span,
                        )),
                    },
                    PhysicalRep::Bool,
                    span,
                );
                let rest_occs = remove_vec_at(occs, col);
                let then_rows = expand_matrix_str_eq(rows, col, &piv, &lit_s_clone);
                let else_rows = expand_matrix_str_ne(rows, col, &lit_s_clone);

                let saved_facts = self.facts.len();
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(piv.sym.clone())),
                    SymTerm::Int(lit_s_clone.chars().count() as i128),
                ));
                let then_expr =
                    self.compile_match_matrix(&rest_occs, &then_rows, expected, leaf_tys, span)?;
                self.facts.truncate(saved_facts);

                let else_expr =
                    self.compile_match_matrix(occs, &else_rows, expected, leaf_tys, span)?;
                let rep = join_rep(&then_expr.rep, &else_expr.rep);
                let tr = then_expr.rep.clone();
                let er = else_expr.rep.clone();
                Ok(Expr::new(
                    ExprKind::If {
                        cond: Box::new(cond),
                        then_branch: expr_to_block(then_expr, tr),
                        else_branch: Some(expr_to_block(else_expr, er)),
                    },
                    rep,
                    span,
                ))
            }
            _ => self
                .g
                .err("この型に対するパターン照合には対応していません", span),
        }
    }

    fn compile_match_leaf(
        &mut self,
        binds: &[(HirLocalId, String, Occ)],
        body: &HirExpr,
        expected: Option<&Ty>,
        leaf_tys: &mut Vec<(Ty, PhysicalRep)>,
        arm_span: Span,
    ) -> R<Expr> {
        let saved_facts = self.facts.len();
        let mut stmts = Vec::with_capacity(binds.len());
        let mut added_ids = Vec::with_capacity(binds.len());
        for (hid, name, occ) in binds {
            let cid = self.g.fresh_core_local();
            let st = if matches!(occ.ty.unrefine(), Ty::Struct(..) | Ty::Enum(..)) {
                collect_type_facts(&occ.ty, &occ.sym, &mut self.facts);
                occ.sym.clone()
            } else {
                let sv = self.g.fresh_sym_var();
                let st = if *occ.ty.unrefine() == Ty::Float {
                    SymTerm::FloatVar(sv)
                } else {
                    SymTerm::Var(sv)
                };
                collect_type_facts(&occ.ty, &st, &mut self.facts);
                self.bind_value_equality_fact(&occ.ty, &st, &occ.sym);
                st
            };
            self.locals.insert(
                *hid,
                LocalEntry {
                    core_id: cid,
                    name: name.clone(),
                    mutable: false,
                    ty: occ.ty.clone(),
                    rep: occ.rep.clone(),
                    sym: st,
                },
            );
            added_ids.push(*hid);
            stmts.push(Stmt::Let {
                id: cid,
                name: name.clone(),
                mutable: false,
                rep: occ.rep.clone(),
                init: Expr::new(ExprKind::Local(occ.local_id), occ.rep.clone(), arm_span),
                span: arm_span,
            });
        }

        let checked = self.check_expr(body, expected)?;
        let body_core = if let Some(exp_ty) = expected {
            let erep = self.g.physical_rep_of_ty(exp_ty, &self.facts)?;
            leaf_tys.push((exp_ty.clone(), erep.clone()));
            self.coerce_to(checked, exp_ty, &erep, body.span)?
        } else {
            if !leaf_tys.is_empty() && checked.ty != Ty::Never {
                let first_non_never = leaf_tys.iter().find(|(t, _)| *t != Ty::Never);
                if let Some((ft, _)) = first_non_never {
                    self.g.verify_base_compatible(
                        checked.ty.unrefine(),
                        ft.unrefine(),
                        body.span,
                    )?;
                }
            }
            leaf_tys.push((checked.ty.clone(), checked.core.rep.clone()));
            checked.core
        };

        for hid in added_ids {
            self.locals.remove(&hid);
        }
        self.facts.truncate(saved_facts);

        if stmts.is_empty() {
            Ok(body_core)
        } else {
            let rep = body_core.rep.clone();
            Ok(Expr::new(
                ExprKind::Block(Block {
                    stmts,
                    tail: Some(Box::new(body_core)),
                    rep: rep.clone(),
                }),
                rep,
                arm_span,
            ))
        }
    }
}
