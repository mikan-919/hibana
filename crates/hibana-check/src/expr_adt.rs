//! 構造体・列挙型の構築式（`StructLit` / `EnumLit`）およびフロー細分化フィールド射影。

use crate::mono::{CheckedExpr, FnChecker};
use crate::refine::{cast_expr_rep, expr_to_block};
use crate::smt::SymTerm;
use crate::ty::{CanonTy, SubstEnv, Ty, collect_type_facts};
use hibana_core::{CmpOp, Expr, ExprKind, Lit, PhysicalRep, TagArm};
use hibana_hir::{HirEnumId, HirExpr, HirStructId, HirType};
use hibana_span::{Error, R, Span};
use std::collections::HashMap;
use std::rc::Rc;

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_field_access(
        &mut self,
        base: &HirExpr,
        field: &str,
        span: Span,
    ) -> R<CheckedExpr> {
        let c_base = self.check_expr(base, None)?;
        match c_base.ty.unrefine().clone() {
            Ty::Struct(sid, targs) => {
                let st = self.g.ensure_mono_struct(sid, &targs)?;
                let (field_index, (_, fty, frep)) = st
                    .fields
                    .iter()
                    .enumerate()
                    .find(|(_, (n, _, _))| n == field)
                    .ok_or_else(|| {
                        Error::new(format!("構造体にフィールド {field} はありません"))
                            .at(span)
                            .with_sources(&self.g.hir.sources)
                    })?;
                let fsym = SymTerm::Field(Rc::new(c_base.sym.clone()), field.to_string());
                if self.g.len_collection_backing_field(sid) == Some(field) {
                    self.facts.push(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::Len(Rc::new(c_base.sym)),
                        SymTerm::Len(Rc::new(fsym.clone())),
                    ));
                }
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
            Ty::Enum(eid, targs) => self.check_enum_field_access(c_base, eid, &targs, field, span),
            _ => self.g.err(
                "フィールド参照は構造体または細分化された列挙型にのみ使えます",
                span,
            ),
        }
    }

    fn check_enum_field_access(
        &mut self,
        c_base: CheckedExpr,
        eid: HirEnumId,
        targs: &[Ty],
        field: &str,
        span: Span,
    ) -> R<CheckedExpr> {
        let hen = self.g.enums_hir[&eid];
        if !hen
            .variants
            .iter()
            .any(|v| v.fields.iter().any(|(n, _)| n == field))
        {
            return self.g.err(
                format!("列挙型 {} にフィールド {field} はありません", hen.name),
                span,
            );
        }
        let mono_en = self.g.ensure_mono_enum(eid, targs)?;
        let mut base_facts = self.facts.clone();
        collect_type_facts(&c_base.ty, &c_base.sym, &mut base_facts);
        self.g
            .emit_enum_closed_world_fact(eid, targs, &c_base.sym, &mut base_facts);

        let tag_term = SymTerm::VariantTag(Rc::new(c_base.sym.clone()));
        let mut reachable_hits: Vec<(usize, usize, Ty, PhysicalRep)> = Vec::new();
        let mut all_hits: Vec<(usize, usize, Ty, PhysicalRep)> = Vec::new();

        for (v_idx, mv) in mono_en.variants.iter().enumerate() {
            let raw_vname = &self.g.enums_hir[&eid].variants[v_idx].name;
            let mut probe = base_facts.clone();
            probe.push(SymTerm::cmp(
                CmpOp::Eq,
                tag_term.clone(),
                SymTerm::Str(raw_vname.as_str().into()),
            ));
            for (fnm, fty, _) in &mv.fields {
                let f_proj = SymTerm::Field(Rc::new(c_base.sym.clone()), fnm.clone());
                collect_type_facts(fty, &f_proj, &mut probe);
            }
            let is_reachable = !self.g.prover.is_unsat(&probe);
            let hit = mv
                .fields
                .iter()
                .enumerate()
                .find(|(_, (n, _, _))| n == field);
            match (is_reachable, hit) {
                (true, None) => {
                    return self.g.err(
                        format!(
                            "列挙型 {} のフィールド '{field}' を参照できません（バリアント '{raw_vname}' の可能性が静的に排除されていません）",
                            hen.name
                        ),
                        span,
                    );
                }
                (true, Some((f_idx, (_, fty, frep)))) => {
                    reachable_hits.push((v_idx, f_idx, fty.clone(), frep.clone()));
                    all_hits.push((v_idx, f_idx, fty.clone(), frep.clone()));
                }
                (false, Some((f_idx, (_, fty, frep)))) => {
                    all_hits.push((v_idx, f_idx, fty.clone(), frep.clone()));
                }
                (false, None) => {}
            }
        }

        let active_hits = if reachable_hits.is_empty() {
            &all_hits
        } else {
            &reachable_hits
        };
        let first_ty = &active_hits[0].2;
        for (_, _, fty, _) in &active_hits[1..] {
            self.g
                .verify_base_compatible(fty.unrefine(), first_ty.unrefine(), span)?;
        }
        let all_same_ty = active_hits[1..]
            .iter()
            .all(|(_, _, fty, _)| CanonTy::from_ty(fty) == CanonTy::from_ty(first_ty));
        let out_ty = if active_hits.len() == 1 || all_same_ty {
            first_ty.clone()
        } else {
            first_ty.unrefine().clone()
        };
        let out_rep = self.g.physical_rep_of_ty(&out_ty, &self.facts)?;

        let mut arms = Vec::with_capacity(active_hits.len());
        for (v_idx, f_idx, _, frep) in active_hits {
            let bid = self.g.fresh_core_local();
            let bindings = mono_en.variants[*v_idx]
                .fields
                .iter()
                .enumerate()
                .map(|(i, (_, _, r))| (if i == *f_idx { Some(bid) } else { None }, r.clone()))
                .collect();
            let val = cast_expr_rep(
                Expr::new(ExprKind::Local(bid), frep.clone(), span),
                &out_rep,
                span,
            );
            arms.push(TagArm {
                variant_index: *v_idx,
                bindings,
                body: expr_to_block(val, out_rep.clone()),
            });
        }
        let default = if arms.len() == mono_en.variants.len() {
            None
        } else {
            let trap = Expr::new(
                ExprKind::Panic(Box::new(Expr::new(
                    ExprKind::Lit(Lit::Str("到達不能なバリアントフィールド参照".into())),
                    PhysicalRep::Str,
                    span,
                ))),
                PhysicalRep::Never,
                span,
            );
            Some(expr_to_block(trap, PhysicalRep::Never))
        };

        let fsym = SymTerm::Field(Rc::new(c_base.sym), field.to_string());
        collect_type_facts(&out_ty, &fsym, &mut self.facts);
        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::SwitchTag {
                    scrutinee: Box::new(c_base.core),
                    enum_id: mono_en.core_id,
                    arms,
                    default,
                },
                out_rep,
                span,
            ),
            ty: out_ty,
            sym: fsym,
        })
    }

    pub(crate) fn check_struct_lit(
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
            self.g
                .emit_struct_field_facts(&st_sym, decl_name, decl_ty, &fsym, &mut self.facts);
            ordered_core.push(coerced);
        }
        if let Some(bf) = self.g.len_collection_backing_field(struct_id) {
            let fsym = SymTerm::Field(Rc::new(st_sym.clone()), bf.to_string());
            self.facts.push(SymTerm::cmp(
                CmpOp::Eq,
                SymTerm::Len(Rc::new(st_sym.clone())),
                SymTerm::Len(Rc::new(fsym)),
            ));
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

    pub(crate) fn check_enum_lit(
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
        let en_sym = self.g.fresh_opaque();
        self.facts.push(SymTerm::cmp(
            CmpOp::Eq,
            SymTerm::VariantTag(Rc::new(en_sym.clone())),
            SymTerm::Str(hvar.name.as_str().into()),
        ));
        let mut core_fields = Vec::with_capacity(fields.len());
        for ((ce, fsp), (decl_name, decl_ty, decl_rep)) in
            checked_fields.into_iter().zip(&mono_var.fields)
        {
            let fsym = ce.sym.clone();
            let coerced = self.coerce_to(ce, decl_ty, decl_rep, fsp)?;
            self.g
                .emit_struct_field_facts(&en_sym, decl_name, decl_ty, &fsym, &mut self.facts);
            core_fields.push(coerced);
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
            sym: en_sym,
        })
    }
}
