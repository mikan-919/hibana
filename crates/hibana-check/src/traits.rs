//! トレイト制約判定・関連関数およびトレイトメソッド解決・単一化パターン照合・重複 `impl` 検査。

use crate::decl::{GlobalCtx, MonoFnSig, MonoJob};
use crate::ty::{CanonTy, MonoTypeKey, SubstEnv, Ty};
use hibana_hir::{AssocOwner, HirProgram, HirType, HirTypeKind, TraitId};
use hibana_span::{Error, R, Span};
use std::collections::{BTreeSet, HashMap, HashSet};

type TraitVisitKey = (CanonTy, TraitId, Vec<CanonTy>);

impl<'a> GlobalCtx<'a> {
    /// 型 `target` がトレイト制約 `trait_id<trait_args>`（および親トレイト制約）を満たすか判定する。
    pub fn satisfies_trait_bound(
        &mut self,
        target: &Ty,
        trait_id: TraitId,
        trait_args: &[Ty],
    ) -> R<bool> {
        let mut visiting = HashSet::new();
        self.satisfies_trait_bound_inner(target, trait_id, trait_args, &mut visiting)
    }

    fn satisfies_trait_bound_inner(
        &mut self,
        target: &Ty,
        trait_id: TraitId,
        trait_args: &[Ty],
        visiting: &mut HashSet<TraitVisitKey>,
    ) -> R<bool> {
        let key = (
            CanonTy::from_ty(target.unrefine()),
            trait_id,
            trait_args
                .iter()
                .map(|t| CanonTy::from_ty(t.unrefine()))
                .collect(),
        );
        if !visiting.insert(key.clone()) {
            return Ok(true);
        }
        let res = self.satisfies_trait_bound_uncached(target, trait_id, trait_args, visiting);
        visiting.remove(&key);
        res
    }

    fn satisfies_trait_bound_uncached(
        &mut self,
        target: &Ty,
        trait_id: TraitId,
        trait_args: &[Ty],
        visiting: &mut HashSet<TraitVisitKey>,
    ) -> R<bool> {
        let htr = self.traits_hir[&trait_id];
        for imp in &self.hir.impls {
            if imp.trait_id != trait_id || imp.trait_args.len() != trait_args.len() {
                continue;
            }
            let mut subst = SubstEnv::default();
            if !self.match_hir_type_pattern(&imp.target_ty, target.unrefine(), &mut subst)? {
                continue;
            }
            let mut args_ok = true;
            for (imp_ta, want_ta) in imp.trait_args.iter().zip(trait_args) {
                if !self.match_hir_type_pattern(imp_ta, want_ta.unrefine(), &mut subst)? {
                    args_ok = false;
                    break;
                }
            }
            if !args_ok {
                continue;
            }
            let mut bounds_ok = true;
            for tp in &imp.type_params {
                let Some(bound_ty) = subst.types.get(&tp.id).cloned() else {
                    bounds_ok = false;
                    break;
                };
                for b in &tp.bounds {
                    let mut bargs = Vec::with_capacity(b.type_args.len());
                    for ba in &b.type_args {
                        bargs.push(self.resolve_type(ba, &subst, None, &HashMap::new())?);
                    }
                    if !self.satisfies_trait_bound_inner(&bound_ty, b.trait_id, &bargs, visiting)? {
                        bounds_ok = false;
                        break;
                    }
                }
                if !bounds_ok {
                    break;
                }
            }
            if !bounds_ok {
                continue;
            }
            let mut super_subst = SubstEnv::default();
            for (tp, ta) in htr.type_params.iter().zip(trait_args) {
                super_subst.types.insert(tp.id, ta.clone());
            }
            let mut supers_ok = true;
            for sb in &htr.super_traits {
                let mut sb_args = Vec::with_capacity(sb.type_args.len());
                for sba in &sb.type_args {
                    sb_args.push(self.resolve_type(
                        sba,
                        &super_subst,
                        Some(target),
                        &HashMap::new(),
                    )?);
                }
                if !self.satisfies_trait_bound_inner(target, sb.trait_id, &sb_args, visiting)? {
                    supers_ok = false;
                    break;
                }
            }
            if supers_ok {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `receiver_ty.method_name` が型所有の関連関数 `Owner::method_name` に一致すればその `HirFnId` を返す。
    pub fn find_assoc_fn_id(
        &self,
        receiver_ty: &Ty,
        method_name: &str,
    ) -> Option<hibana_hir::HirFnId> {
        for f in &self.hir.functions {
            let Some(owner) = &f.owner else { continue };
            if f.name != method_name {
                continue;
            }
            let matches_owner = match (owner, receiver_ty.unrefine()) {
                (AssocOwner::Int, Ty::Int)
                | (AssocOwner::Float, Ty::Float)
                | (AssocOwner::Bool, Ty::Bool)
                | (AssocOwner::Str, Ty::Str)
                | (AssocOwner::Vec, Ty::Vec(_))
                | (AssocOwner::Ref, Ty::Ref(_)) => true,
                (AssocOwner::Struct(s1), Ty::Struct(s2, _)) => s1 == s2,
                (AssocOwner::Enum(e1), Ty::Enum(e2, _)) => e1 == e2,
                _ => false,
            };
            if matches_owner {
                return Some(f.id);
            }
        }
        None
    }

    /// `receiver_ty.method_name(...)` に対応する関連関数またはトレイト実装（既定実装を含む）を検索・単相化する。
    pub fn resolve_method_call(
        &mut self,
        receiver_ty: &Ty,
        method_name: &str,
        expected_ret: Option<&Ty>,
        span: Span,
    ) -> R<Option<MonoFnSig>> {
        // 1. 型に属する関連関数 `T::method`（例: `Option::unwrap`）を優先探索
        let mut assoc_hit = None;
        for f in &self.hir.functions {
            let Some(owner) = &f.owner else { continue };
            if f.name != method_name {
                continue;
            }
            let matches_owner = match (owner, receiver_ty.unrefine()) {
                (AssocOwner::Int, Ty::Int)
                | (AssocOwner::Float, Ty::Float)
                | (AssocOwner::Bool, Ty::Bool)
                | (AssocOwner::Str, Ty::Str)
                | (AssocOwner::Vec, Ty::Vec(_))
                | (AssocOwner::Ref, Ty::Ref(_)) => true,
                (AssocOwner::Struct(s1), Ty::Struct(s2, _)) => s1 == s2,
                (AssocOwner::Enum(e1), Ty::Enum(e2, _)) => e1 == e2,
                _ => false,
            };
            if matches_owner {
                assoc_hit = Some(f.id);
                break;
            }
        }
        if let Some(fid) = assoc_hit {
            let hfn = self.fns_hir[&fid];
            let mut subst = SubstEnv::default();
            if let Some(first_p) = hfn.params.first() {
                let _ = self.match_hir_type_pattern(&first_p.ty, receiver_ty, &mut subst)?;
            }
            let mut targs = Vec::with_capacity(hfn.type_params.len());
            for tp in &hfn.type_params {
                let Some(ty) = subst.types.get(&tp.id).cloned() else {
                    return self.err("関連関数の型引数を推論できません", span);
                };
                targs.push(ty);
            }
            let sig = self.ensure_mono_fn(fid, &targs, &[], span)?;
            return Ok(Some(sig));
        }

        self.resolve_trait_method_call(receiver_ty, method_name, expected_ret, span)
    }

    /// `impl Trait for ReceiverType`（条件付き実装・既定実装を含む）のみを検索・単相化する。
    pub fn resolve_trait_method_call(
        &mut self,
        receiver_ty: &Ty,
        method_name: &str,
        expected_ret: Option<&Ty>,
        span: Span,
    ) -> R<Option<MonoFnSig>> {
        let mut matches = Vec::new();
        for (imp_idx, imp) in self.hir.impls.iter().enumerate() {
            let htr = self.traits_hir[&imp.trait_id];
            let Some(tr_m) = htr.methods.iter().find(|m| m.name == method_name) else {
                continue;
            };
            let mut subst = SubstEnv::default();
            if !self.match_hir_type_pattern(&imp.target_ty, receiver_ty.unrefine(), &mut subst)? {
                continue;
            }
            let mut bounds_ok = true;
            for tp in &imp.type_params {
                let Some(bound_ty) = subst.types.get(&tp.id).cloned() else {
                    bounds_ok = false;
                    break;
                };
                for b in &tp.bounds {
                    let mut bargs = Vec::with_capacity(b.type_args.len());
                    for ba in &b.type_args {
                        bargs.push(self.resolve_type(ba, &subst, None, &HashMap::new())?);
                    }
                    if !self.satisfies_trait_bound(&bound_ty, b.trait_id, &bargs)? {
                        bounds_ok = false;
                        break;
                    }
                }
                if !bounds_ok {
                    break;
                }
            }
            if !bounds_ok {
                continue;
            }

            let mut trait_subst = SubstEnv::default();
            for (tp, ta_hir) in htr.type_params.iter().zip(&imp.trait_args) {
                let resolved_ta =
                    self.resolve_type(ta_hir, &subst, Some(receiver_ty), &HashMap::new())?;
                trait_subst.types.insert(tp.id, resolved_ta);
            }
            let cand_ret =
                self.resolve_type(&tr_m.ret, &trait_subst, Some(receiver_ty), &HashMap::new())?;
            if let Some(exp_r) = expected_ret
                && cand_ret.unrefine() != exp_r.unrefine()
                && *exp_r.unrefine() != Ty::Never
            {
                continue;
            }
            matches.push((imp_idx, subst, trait_subst));
        }

        if matches.len() > 1 {
            return self.err(
                format!("メソッド {method_name} の適用可能なトレイト実装が複数あり曖昧です"),
                span,
            );
        }
        let Some((imp_idx, imp_subst, trait_subst)) = matches.pop() else {
            return Ok(None);
        };
        let sig = self.ensure_mono_impl_method(
            imp_idx,
            method_name,
            receiver_ty,
            &imp_subst,
            &trait_subst,
            span,
        )?;
        Ok(Some(sig))
    }

    pub fn ensure_mono_impl_method(
        &mut self,
        imp_idx: usize,
        method_name: &str,
        receiver_ty: &Ty,
        imp_subst: &SubstEnv,
        trait_subst: &SubstEnv,
        span: Span,
    ) -> R<MonoFnSig> {
        let imp = &self.hir.impls[imp_idx];
        let self_rep = self.physical_rep_of_ty(receiver_ty, &[])?;
        let self_key = MonoTypeKey::from_ty_and_rep(receiver_ty, &self_rep);
        let mut type_keys = Vec::with_capacity(imp.type_params.len());
        for tp in &imp.type_params {
            let t = &imp_subst.types[&tp.id];
            let r = self.physical_rep_of_ty(t, &[])?;
            type_keys.push(MonoTypeKey::from_ty_and_rep(t, &r));
        }

        if let Some(imp_m) = imp.methods.iter().find(|m| m.name == method_name) {
            let cache_key = (imp_idx, method_name.to_string(), type_keys, self_key);
            if let Some(sig) = self.mono_impl_methods.get(&cache_key) {
                return Ok(sig.clone());
            }
            let mut param_tys = Vec::with_capacity(1 + imp_m.params.len());
            let mut param_syms = Vec::with_capacity(1 + imp_m.params.len());
            let mut param_reps = Vec::with_capacity(1 + imp_m.params.len());
            param_tys.push(receiver_ty.clone());
            param_syms.push(self.fresh_sym_var());
            param_reps.push(self_rep.clone());

            let mut only_args_tys = Vec::with_capacity(imp_m.params.len());
            let mut only_args_reps = Vec::with_capacity(imp_m.params.len());
            for p in &imp_m.params {
                let pty =
                    self.resolve_type(&p.ty, imp_subst, Some(receiver_ty), &HashMap::new())?;
                let prep = self.physical_rep_of_ty(&pty, &[])?;
                param_tys.push(pty.clone());
                param_syms.push(self.fresh_sym_var());
                param_reps.push(prep.clone());
                only_args_tys.push(pty);
                only_args_reps.push(prep);
            }
            let ret_ty =
                self.resolve_type(&imp_m.ret, imp_subst, Some(receiver_ty), &HashMap::new())?;
            let ret_rep = self.physical_rep_of_ty(&ret_ty, &[])?;
            let effects = match &imp_m.effects {
                Some(reqs) => {
                    self.resolve_effect_reqs(reqs, imp_subst, Some(receiver_ty), &HashMap::new())?
                        .0
                }
                None => BTreeSet::new(),
            };
            let core_fn_id = self.fresh_fn_id();
            let sig = MonoFnSig {
                core_id: core_fn_id,
                param_tys,
                param_syms,
                param_reps,
                ret_ty: ret_ty.clone(),
                ret_rep: ret_rep.clone(),
                effects: effects.clone(),
            };
            self.mono_impl_methods.insert(cache_key, sig.clone());
            self.worklist.push(MonoJob::ImplMethod {
                impl_idx: imp_idx,
                method_name: method_name.to_string(),
                core_fn_id,
                subst: imp_subst.clone(),
                self_ty: receiver_ty.clone(),
                self_rep,
                param_tys: only_args_tys,
                param_reps: only_args_reps,
                ret_ty,
                ret_rep,
                effects,
            });
            return Ok(sig);
        }

        // トレイトの既定実装（例: `fn shout(self) -> String { self.describe() + '!' }`）を使う
        let htr = self.traits_hir[&imp.trait_id];
        let tr_m = htr
            .methods
            .iter()
            .find(|m| m.name == method_name && m.default_body.is_some())
            .ok_or_else(|| {
                Error::new(format!(
                    "トレイト {} のメソッド {method_name} が実装されていません",
                    htr.name
                ))
                .at(span)
            })?;
        let mut tr_keys = Vec::with_capacity(htr.type_params.len());
        for tp in &htr.type_params {
            let t = &trait_subst.types[&tp.id];
            let r = self.physical_rep_of_ty(t, &[])?;
            tr_keys.push(MonoTypeKey::from_ty_and_rep(t, &r));
        }
        let dkey = (imp.trait_id, method_name.to_string(), tr_keys, self_key);
        if let Some(sig) = self.mono_default_methods.get(&dkey) {
            return Ok(sig.clone());
        }
        let mut param_tys = Vec::with_capacity(1 + tr_m.params.len());
        let mut param_syms = Vec::with_capacity(1 + tr_m.params.len());
        let mut param_reps = Vec::with_capacity(1 + tr_m.params.len());
        param_tys.push(receiver_ty.clone());
        param_syms.push(self.fresh_sym_var());
        param_reps.push(self_rep.clone());

        let mut only_args_tys = Vec::with_capacity(tr_m.params.len());
        let mut only_args_reps = Vec::with_capacity(tr_m.params.len());
        for (_, _, phty) in &tr_m.params {
            let pty = self.resolve_type(phty, trait_subst, Some(receiver_ty), &HashMap::new())?;
            let prep = self.physical_rep_of_ty(&pty, &[])?;
            param_tys.push(pty.clone());
            param_syms.push(self.fresh_sym_var());
            param_reps.push(prep.clone());
            only_args_tys.push(pty);
            only_args_reps.push(prep);
        }
        let ret_ty =
            self.resolve_type(&tr_m.ret, trait_subst, Some(receiver_ty), &HashMap::new())?;
        let ret_rep = self.physical_rep_of_ty(&ret_ty, &[])?;
        let effects = match &tr_m.effects {
            Some(reqs) => {
                self.resolve_effect_reqs(reqs, trait_subst, Some(receiver_ty), &HashMap::new())?
                    .0
            }
            None => BTreeSet::new(),
        };
        let core_fn_id = self.fresh_fn_id();
        let sig = MonoFnSig {
            core_id: core_fn_id,
            param_tys,
            param_syms,
            param_reps,
            ret_ty: ret_ty.clone(),
            ret_rep: ret_rep.clone(),
            effects: effects.clone(),
        };
        self.mono_default_methods.insert(dkey, sig.clone());
        self.worklist.push(MonoJob::DefaultTraitMethod {
            trait_id: imp.trait_id,
            method_name: method_name.to_string(),
            core_fn_id,
            subst: trait_subst.clone(),
            self_ty: receiver_ty.clone(),
            self_rep,
            param_tys: only_args_tys,
            param_reps: only_args_reps,
            ret_ty,
            ret_rep,
            effects,
        });
        Ok(sig)
    }

    /// パターン型 `pat`（型パラメータを含みうる `HirType`）と具体型 `concrete` を単一化して `subst` に記録する。
    pub fn match_hir_type_pattern(
        &mut self,
        pat: &HirType,
        concrete: &Ty,
        subst: &mut SubstEnv,
    ) -> R<bool> {
        match &pat.kind {
            HirTypeKind::Param(tp) => {
                if let Some(prev) = subst.types.get(tp).cloned() {
                    if prev.unrefine() != concrete.unrefine() {
                        return Ok(false);
                    }
                    if &prev != concrete {
                        subst.types.insert(*tp, prev.unrefine().clone());
                    }
                    Ok(true)
                } else {
                    subst.types.insert(*tp, concrete.clone());
                    Ok(true)
                }
            }
            HirTypeKind::Alias(aid, args) => {
                let alias = self.aliases[aid];
                if args.is_empty() {
                    return self.match_hir_type_pattern(&alias.ty, concrete, subst);
                }
                let mut alias_subst = SubstEnv::default();
                if !self.match_hir_type_pattern(&alias.ty, concrete, &mut alias_subst)? {
                    return Ok(false);
                }
                for (tp, caller_pat) in alias.type_params.iter().zip(args) {
                    if let Some(bound_conc) = alias_subst.types.get(&tp.id)
                        && !self.match_hir_type_pattern(caller_pat, bound_conc, subst)?
                    {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            HirTypeKind::Refine { base, .. } => self.match_hir_type_pattern(base, concrete, subst),
            HirTypeKind::Unit => Ok(*concrete.unrefine() == Ty::Unit),
            HirTypeKind::Bool => Ok(*concrete.unrefine() == Ty::Bool),
            HirTypeKind::Int => Ok(*concrete.unrefine() == Ty::Int),
            HirTypeKind::Float => Ok(*concrete.unrefine() == Ty::Float),
            HirTypeKind::Str => Ok(*concrete.unrefine() == Ty::Str),
            HirTypeKind::Never => Ok(*concrete.unrefine() == Ty::Never),
            HirTypeKind::Vec(inner_pat) => {
                let Ty::Vec(inner_conc) = concrete.unrefine() else {
                    return Ok(false);
                };
                self.match_hir_type_pattern(inner_pat, inner_conc, subst)
            }
            HirTypeKind::Ref(inner_pat) => {
                let Ty::Ref(inner_conc) = concrete.unrefine() else {
                    return Ok(false);
                };
                self.match_hir_type_pattern(inner_pat, inner_conc, subst)
            }
            HirTypeKind::Struct(s1, pat_args) => {
                let Ty::Struct(s2, conc_args) = concrete.unrefine() else {
                    return Ok(false);
                };
                if s1 != s2 || pat_args.len() != conc_args.len() {
                    return Ok(false);
                }
                for (pa, ca) in pat_args.iter().zip(conc_args) {
                    if !self.match_hir_type_pattern(pa, ca, subst)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            HirTypeKind::Enum(e1, pat_args) => {
                let Ty::Enum(e2, conc_args) = concrete.unrefine() else {
                    return Ok(false);
                };
                if e1 != e2 || pat_args.len() != conc_args.len() {
                    return Ok(false);
                }
                for (pa, ca) in pat_args.iter().zip(conc_args) {
                    if !self.match_hir_type_pattern(pa, ca, subst)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            HirTypeKind::Fn {
                params: p_pats,
                ret: r_pat,
                ..
            } => {
                let Ty::Fn {
                    params: p_concs,
                    ret: r_conc,
                    ..
                } = concrete.unrefine()
                else {
                    return Ok(false);
                };
                if p_pats.len() != p_concs.len() {
                    return Ok(false);
                }
                for (pp, pc) in p_pats.iter().zip(p_concs) {
                    if !self.match_hir_type_pattern(pp, pc, subst)? {
                        return Ok(false);
                    }
                }
                self.match_hir_type_pattern(r_pat, r_conc, subst)
            }
            HirTypeKind::SelfTy => Ok(false),
        }
    }
}

/// トレイトの重複 `impl` 宣言検査（v0.1 spec §3.7）。
pub fn check_overlapping_impls(hir: &HirProgram) -> R<()> {
    for (i, a) in hir.impls.iter().enumerate() {
        for b in &hir.impls[(i + 1)..] {
            if a.trait_id != b.trait_id || a.trait_args.len() != b.trait_args.len() {
                continue;
            }
            let a_unconstrained = a.type_params.iter().all(|tp| tp.bounds.is_empty());
            let b_unconstrained = b.type_params.iter().all(|tp| tp.bounds.is_empty());
            if a_unconstrained
                && b_unconstrained
                && hir_types_could_unify(&a.target_ty, &b.target_ty)
                && a.trait_args
                    .iter()
                    .zip(&b.trait_args)
                    .all(|(x, y)| hir_types_could_unify(x, y))
            {
                return Err(Error::new("同じトレイトの実装が重複しています")
                    .at(b.span)
                    .with_sources(&hir.sources));
            }
        }
    }
    Ok(())
}

fn hir_types_could_unify(a: &HirType, b: &HirType) -> bool {
    match (&a.kind, &b.kind) {
        (HirTypeKind::Param(_), _) | (_, HirTypeKind::Param(_)) => true,
        (HirTypeKind::Refine { base: x, .. }, _) => hir_types_could_unify(x, b),
        (_, HirTypeKind::Refine { base: y, .. }) => hir_types_could_unify(a, y),
        (HirTypeKind::Unit, HirTypeKind::Unit)
        | (HirTypeKind::Int, HirTypeKind::Int)
        | (HirTypeKind::Float, HirTypeKind::Float)
        | (HirTypeKind::Bool, HirTypeKind::Bool)
        | (HirTypeKind::Str, HirTypeKind::Str) => true,
        (HirTypeKind::Vec(x), HirTypeKind::Vec(y)) | (HirTypeKind::Ref(x), HirTypeKind::Ref(y)) => {
            hir_types_could_unify(x, y)
        }
        (HirTypeKind::Struct(s1, xs), HirTypeKind::Struct(s2, ys)) => {
            s1 == s2
                && xs.len() == ys.len()
                && xs.iter().zip(ys).all(|(x, y)| hir_types_could_unify(x, y))
        }
        (HirTypeKind::Enum(e1, xs), HirTypeKind::Enum(e2, ys)) => {
            e1 == e2
                && xs.len() == ys.len()
                && xs.iter().zip(ys).all(|(x, y)| hir_types_could_unify(x, y))
        }
        _ => false,
    }
}
