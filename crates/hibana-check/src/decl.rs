//! 宣言インデクシング、型解決、単相化キャッシュ（`StructDef` / `EnumDef` / `Function`）。

use crate::smt::{Prover, SymTerm, SymVar};
use crate::ty::{CanonTy, EffectInst, MonoTypeKey, SubstEnv, Ty, collect_type_facts};
use hibana_core::{
    EffectOpId, EnumDef, EnumId, EnumVariantDef, ExternFnDef, ExternFnId, FnId, Function,
    HandlerId, IntRep, LocalId, PhysicalRep, StructDef, StructId,
};
use hibana_hir::{
    BUILTIN_CONSOLE_TRAIT, BUILTIN_FAIL_TRAIT, BUILTIN_STDERR_TRAIT, BuiltinCall, HirEffectItem,
    HirEnum, HirEnumId, HirExpr, HirExprKind, HirExternFn, HirExternFnId, HirFn, HirFnId,
    HirLocalId, HirProgram, HirStruct, HirStructId, HirTrait, HirType, HirTypeAlias, HirTypeKind,
    HirWithReq, ModuleId, TraitId, TypeAliasId, UnaryOp,
};
use hibana_span::{Error, R, Span};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

/// 単相化待ちのジョブ。
#[derive(Clone)]
pub enum MonoJob {
    Fn {
        hir_fn_id: HirFnId,
        core_fn_id: FnId,
        subst: SubstEnv,
        param_tys: Vec<Ty>,
        param_syms: Vec<SymVar>,
        param_reps: Vec<PhysicalRep>,
        ret_ty: Ty,
        ret_rep: PhysicalRep,
        effects: BTreeSet<EffectInst>,
    },
    ImplMethod {
        impl_idx: usize,
        method_name: String,
        core_fn_id: FnId,
        subst: SubstEnv,
        self_ty: Ty,
        self_rep: PhysicalRep,
        param_tys: Vec<Ty>,
        param_reps: Vec<PhysicalRep>,
        ret_ty: Ty,
        ret_rep: PhysicalRep,
        effects: BTreeSet<EffectInst>,
    },
    DefaultTraitMethod {
        trait_id: TraitId,
        method_name: String,
        core_fn_id: FnId,
        subst: SubstEnv,
        self_ty: Ty,
        self_rep: PhysicalRep,
        param_tys: Vec<Ty>,
        param_reps: Vec<PhysicalRep>,
        ret_ty: Ty,
        ret_rep: PhysicalRep,
        effects: BTreeSet<EffectInst>,
    },
}

#[derive(Clone)]
pub struct MonoStructInfo {
    pub core_id: StructId,
    pub fields: Vec<(String, Ty, PhysicalRep)>,
}

#[derive(Clone)]
pub struct MonoEnumVariantInfo {
    pub name: String,
    pub fields: Vec<(String, Ty, PhysicalRep)>,
}

#[derive(Clone)]
pub struct MonoEnumInfo {
    pub core_id: EnumId,
    pub variants: Vec<MonoEnumVariantInfo>,
}

#[derive(Clone)]
pub struct MonoFnSig {
    pub core_id: FnId,
    pub param_tys: Vec<Ty>,
    pub param_syms: Vec<SymVar>,
    pub param_reps: Vec<PhysicalRep>,
    pub ret_ty: Ty,
    pub ret_rep: PhysicalRep,
    pub effects: BTreeSet<EffectInst>,
}

pub type MonoFnKey = (
    HirFnId,
    Vec<MonoTypeKey>,
    Vec<String>,
    Vec<BTreeSet<EffectInst>>,
);
pub type MonoMethodKey = (usize, String, Vec<MonoTypeKey>, MonoTypeKey);
pub type MonoDefaultMethodKey = (TraitId, String, Vec<MonoTypeKey>, MonoTypeKey);

pub struct GlobalCtx<'a> {
    pub hir: &'a HirProgram,
    pub prover: Prover,
    pub next_sym: u32,
    pub next_opaque: u32,
    pub next_core_local: u32,
    pub next_handler_id: u32,
    pub next_fn_id: u32,

    pub mod_prefixes: HashMap<ModuleId, String>,
    pub aliases: HashMap<TypeAliasId, &'a HirTypeAlias>,
    pub structs_hir: HashMap<HirStructId, &'a HirStruct>,
    pub enums_hir: HashMap<HirEnumId, &'a HirEnum>,
    pub traits_hir: HashMap<TraitId, &'a HirTrait>,
    pub fns_hir: HashMap<HirFnId, &'a HirFn>,
    pub externs_hir: HashMap<HirExternFnId, &'a HirExternFn>,
    pub visible_fns: HashMap<(ModuleId, String), &'a [HirFnId]>,
    pub struct_names: HashMap<HirStructId, String>,
    pub enum_names: HashMap<HirEnumId, String>,

    pub mono_structs: HashMap<(HirStructId, Vec<MonoTypeKey>), StructId>,
    pub mono_struct_infos: HashMap<(StructId, Vec<String>), MonoStructInfo>,
    pub core_structs: Vec<StructDef>,

    pub mono_enums: HashMap<(HirEnumId, Vec<MonoTypeKey>), EnumId>,
    pub mono_enum_infos: HashMap<(EnumId, Vec<String>), MonoEnumInfo>,
    pub core_enums: Vec<EnumDef>,

    pub extern_map: HashMap<HirExternFnId, ExternFnId>,
    pub core_externs: Vec<ExternFnDef>,

    pub mono_fns: HashMap<MonoFnKey, MonoFnSig>,
    pub mono_impl_methods: HashMap<MonoMethodKey, MonoFnSig>,
    pub mono_default_methods: HashMap<MonoDefaultMethodKey, MonoFnSig>,

    pub non_generic_effects: HashMap<HirFnId, BTreeSet<EffectInst>>,
    pub coerce_helpers: HashMap<(PhysicalRep, PhysicalRep), FnId>,
    pub worklist: Vec<MonoJob>,
    pub core_functions: Vec<Function>,
}

impl<'a> GlobalCtx<'a> {
    pub fn new(hir: &'a HirProgram) -> Self {
        let mod_prefixes: HashMap<ModuleId, String> = hir
            .modules
            .iter()
            .map(|m| (m.id, m.display_prefix.clone()))
            .collect();
        let aliases = hir.type_aliases.iter().map(|a| (a.id, a)).collect();
        let structs_hir = hir.structs.iter().map(|s| (s.id, s)).collect();
        let enums_hir = hir.enums.iter().map(|e| (e.id, e)).collect();
        let traits_hir = hir.traits.iter().map(|t| (t.id, t)).collect();
        let fns_hir = hir.functions.iter().map(|f| (f.id, f)).collect();
        let externs_hir = hir.extern_fns.iter().map(|e| (e.id, e)).collect();
        let visible_fns = hir
            .visible_fns
            .iter()
            .map(|(m, name, fids)| ((*m, name.clone()), fids.as_slice()))
            .collect();

        let struct_names = hir
            .structs
            .iter()
            .map(|s| (s.id, qualified_display(&mod_prefixes, s.module, &s.name)))
            .collect();
        let enum_names = hir
            .enums
            .iter()
            .map(|e| (e.id, qualified_display(&mod_prefixes, e.module, &e.name)))
            .collect();

        Self {
            hir,
            prover: Prover::new(),
            next_sym: 1,
            next_opaque: 1,
            next_core_local: 0,
            next_handler_id: 1,
            next_fn_id: 0,
            mod_prefixes,
            aliases,
            structs_hir,
            enums_hir,
            traits_hir,
            fns_hir,
            externs_hir,
            visible_fns,
            struct_names,
            enum_names,
            mono_structs: HashMap::new(),
            mono_struct_infos: HashMap::new(),
            core_structs: Vec::new(),
            mono_enums: HashMap::new(),
            mono_enum_infos: HashMap::new(),
            core_enums: Vec::new(),
            extern_map: HashMap::new(),
            core_externs: Vec::new(),
            mono_fns: HashMap::new(),
            mono_impl_methods: HashMap::new(),
            mono_default_methods: HashMap::new(),
            non_generic_effects: HashMap::new(),
            coerce_helpers: HashMap::new(),
            worklist: Vec::new(),
            core_functions: Vec::new(),
        }
    }

    pub fn err<T>(&self, msg: impl Into<String>, span: Span) -> R<T> {
        Err(Error::new(msg).at(span).with_sources(&self.hir.sources))
    }

    pub fn fresh_sym_var(&mut self) -> SymVar {
        let v = SymVar(self.next_sym);
        self.next_sym += 1;
        v
    }

    pub fn fresh_opaque(&mut self) -> SymTerm {
        let id = self.next_opaque;
        self.next_opaque += 1;
        SymTerm::Opaque(id)
    }

    pub fn fresh_core_local(&mut self) -> LocalId {
        let id = LocalId(self.next_core_local);
        self.next_core_local += 1;
        id
    }

    pub fn fresh_handler_id(&mut self) -> HandlerId {
        let id = HandlerId(self.next_handler_id);
        self.next_handler_id += 1;
        id
    }

    pub fn fresh_fn_id(&mut self) -> FnId {
        let id = FnId(self.next_fn_id);
        self.next_fn_id += 1;
        id
    }

    pub fn trait_name(&self, id: TraitId) -> String {
        if id == BUILTIN_CONSOLE_TRAIT {
            return "Console".into();
        }
        if id == BUILTIN_STDERR_TRAIT {
            return "Stderr".into();
        }
        self.traits_hir
            .get(&id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| format!("Trait#{}", id.0))
    }

    /// ケイパビリティ操作の一意ディスパッチ ID を生成する。
    /// ホスト標準ケイパビリティ（`Console`, `Stderr`, `Build`, `Fs`, `Env`）は既存のホスト識別子を維持し、
    /// `Fail<E>` およびユーザー定義 `capability`（ジェネリック・モジュール別同名定義を含む）は
    /// 細分化述語を剥がした正規化構造型キーと `TraitId` を埋め込んで混線を完全に防止する。
    pub fn effect_op_id(&self, trait_id: TraitId, type_args: &[Ty], method: &str) -> EffectOpId {
        if trait_id == BUILTIN_CONSOLE_TRAIT {
            return EffectOpId::new(format!("Console::{method}"));
        }
        if trait_id == BUILTIN_STDERR_TRAIT {
            return EffectOpId::new(format!("Stderr::{method}"));
        }
        if self.hir.build_trait == Some(trait_id) {
            return EffectOpId::new(format!("Build::{method}"));
        }
        if self.hir.fs_trait == Some(trait_id) {
            return EffectOpId::new(format!("Fs::{method}"));
        }
        if self.hir.env_trait == Some(trait_id) {
            return EffectOpId::new(format!("Env::{method}"));
        }
        if self.hir.http_trait == Some(trait_id) {
            return EffectOpId::new(format!("Http::{method}"));
        }
        if trait_id == BUILTIN_FAIL_TRAIT {
            let key = type_args
                .first()
                .map(|t| CanonTy::from_ty(t).canonical_key())
                .unwrap_or_else(|| "unit".into());
            return EffectOpId::new(format!("Fail<{key}>::{method}"));
        }
        let name = self.trait_name(trait_id);
        if type_args.is_empty() {
            EffectOpId::new(format!("{name}#{}::{method}", trait_id.0))
        } else {
            let keys: Vec<String> = type_args
                .iter()
                .map(|t| CanonTy::from_ty(t).canonical_key())
                .collect();
            EffectOpId::new(format!(
                "{name}#{}<{}>::{method}",
                trait_id.0,
                keys.join(",")
            ))
        }
    }

    pub fn effect_inst_display(&self, eff: &EffectInst) -> String {
        let base = self.trait_name(TraitId(eff.trait_id));
        if eff.type_args.is_empty() {
            base
        } else {
            let args: Vec<String> = eff
                .type_args
                .iter()
                .map(|ct| {
                    ct.to_ty()
                        .display_name(&self.struct_names, &self.enum_names)
                })
                .collect();
            format!("{base}<{}>", args.join(", "))
        }
    }

    /// `&self` のみで具体 `HirType`（型パラメータを含まない型）を `CanonTy` へ解決する（効果推論用）。
    pub fn try_resolve_concrete_canon_ty(&self, hty: &HirType) -> Option<CanonTy> {
        match &hty.kind {
            HirTypeKind::Unit => Some(CanonTy::Unit),
            HirTypeKind::Bool => Some(CanonTy::Bool),
            HirTypeKind::Int => Some(CanonTy::Int),
            HirTypeKind::Float => Some(CanonTy::Float),
            HirTypeKind::Str => Some(CanonTy::Str),
            HirTypeKind::Never => Some(CanonTy::Never),
            HirTypeKind::SelfTy | HirTypeKind::Param(_) => None,
            HirTypeKind::Refine { base, .. } => self.try_resolve_concrete_canon_ty(base),
            HirTypeKind::Vec(inner) => Some(CanonTy::Vec(Box::new(
                self.try_resolve_concrete_canon_ty(inner)?,
            ))),
            HirTypeKind::Ref(inner) => Some(CanonTy::Ref(Box::new(
                self.try_resolve_concrete_canon_ty(inner)?,
            ))),
            HirTypeKind::Struct(sid, args) => {
                let mut rargs = Vec::with_capacity(args.len());
                for a in args {
                    rargs.push(self.try_resolve_concrete_canon_ty(a)?);
                }
                Some(CanonTy::Struct(sid.0, rargs))
            }
            HirTypeKind::Enum(eid, args) => {
                let mut rargs = Vec::with_capacity(args.len());
                for a in args {
                    rargs.push(self.try_resolve_concrete_canon_ty(a)?);
                }
                Some(CanonTy::Enum(eid.0, rargs))
            }
            HirTypeKind::Alias(aid, args) => {
                let alias = self.aliases.get(aid)?;
                if !alias.type_params.is_empty() || !args.is_empty() {
                    return None;
                }
                self.try_resolve_concrete_canon_ty(&alias.ty)
            }
            HirTypeKind::Fn { .. } => None,
        }
    }

    /// `HirType` を（与えられたジェネリック代入環境・Self 型・局所記号環境の下で）具体 `Ty` へ解決する。
    pub fn resolve_type(
        &mut self,
        hty: &HirType,
        subst: &SubstEnv,
        self_ty: Option<&Ty>,
        env_syms: &HashMap<HirLocalId, SymTerm>,
    ) -> R<Ty> {
        match &hty.kind {
            HirTypeKind::Unit => Ok(Ty::Unit),
            HirTypeKind::Bool => Ok(Ty::Bool),
            HirTypeKind::Int => Ok(Ty::Int),
            HirTypeKind::Float => Ok(Ty::Float),
            HirTypeKind::Str => Ok(Ty::Str),
            HirTypeKind::Never => Ok(Ty::Never),
            HirTypeKind::SelfTy => self_ty
                .cloned()
                .ok_or_else(|| Error::new("Self 型はこの文脈では使えません").at(hty.span)),
            HirTypeKind::Param(tp) => Ok(subst.types.get(tp).cloned().unwrap_or(Ty::Param(*tp))),
            HirTypeKind::Vec(inner) => Ok(Ty::Vec(Box::new(
                self.resolve_type(inner, subst, self_ty, env_syms)?,
            ))),
            HirTypeKind::Ref(inner) => Ok(Ty::Ref(Box::new(
                self.resolve_type(inner, subst, self_ty, env_syms)?,
            ))),
            HirTypeKind::Struct(sid, args) => {
                let mut rargs = Vec::with_capacity(args.len());
                for a in args {
                    rargs.push(self.resolve_type(a, subst, self_ty, env_syms)?);
                }
                Ok(Ty::Struct(*sid, rargs))
            }
            HirTypeKind::Enum(eid, args) => {
                let mut rargs = Vec::with_capacity(args.len());
                for a in args {
                    rargs.push(self.resolve_type(a, subst, self_ty, env_syms)?);
                }
                Ok(Ty::Enum(*eid, rargs))
            }
            HirTypeKind::Alias(aid, args) => {
                let alias = self.aliases[aid];
                let mut alias_subst = subst.clone();
                for (tp, arg_hty) in alias.type_params.iter().zip(args) {
                    let resolved_arg = self.resolve_type(arg_hty, subst, self_ty, env_syms)?;
                    alias_subst.types.insert(tp.id, resolved_arg);
                }
                self.resolve_type(&alias.ty, &alias_subst, self_ty, env_syms)
            }
            HirTypeKind::Fn {
                params,
                ret,
                effects,
            } => {
                let mut p_tys = Vec::with_capacity(params.len());
                for p in params {
                    p_tys.push(self.resolve_type(p, subst, self_ty, env_syms)?);
                }
                let r_ty = self.resolve_type(ret, subst, self_ty, env_syms)?;
                let (effs, ep_set) = self.resolve_effect_reqs(effects, subst, self_ty, env_syms)?;
                Ok(Ty::Fn {
                    params: p_tys,
                    ret: Box::new(r_ty),
                    effects: effs,
                    effect_params: ep_set,
                })
            }
            HirTypeKind::Refine {
                base, binder, pred, ..
            } => {
                let b_ty = self.resolve_type(base, subst, self_ty, env_syms)?;
                if !matches!(
                    b_ty.unrefine(),
                    Ty::Int | Ty::Float | Ty::Bool | Ty::Str | Ty::Vec(_)
                ) {
                    return self.err(
                        "細分化型は int, float, bool, String, Vec<T> に対してのみ指定できます",
                        hty.span,
                    );
                }
                let sym_var = self.fresh_sym_var();
                let binder_term = if *b_ty.unrefine() == Ty::Float {
                    SymTerm::FloatVar(sym_var)
                } else {
                    SymTerm::Var(sym_var)
                };
                let mut inner_syms = env_syms.clone();
                inner_syms.insert(*binder, binder_term);
                let pred_sym = self.eval_refinement_pred(pred, &inner_syms)?;
                Ok(Ty::Refine {
                    base: Box::new(b_ty),
                    binder: sym_var,
                    pred: pred_sym,
                })
            }
        }
    }

    pub fn resolve_effect_reqs(
        &mut self,
        reqs: &[HirWithReq],
        subst: &SubstEnv,
        self_ty: Option<&Ty>,
        env_syms: &HashMap<HirLocalId, SymTerm>,
    ) -> R<(BTreeSet<EffectInst>, BTreeSet<u32>)> {
        let mut effs = BTreeSet::new();
        let mut ep_set = BTreeSet::new();
        for r in reqs {
            match &r.item {
                HirEffectItem::Trait {
                    trait_id,
                    type_args,
                } => {
                    let mut keys = Vec::with_capacity(type_args.len());
                    for ta in type_args {
                        let resolved = self.resolve_type(ta, subst, self_ty, env_syms)?;
                        keys.push(CanonTy::from_ty(&resolved));
                    }
                    effs.insert(EffectInst {
                        trait_id: trait_id.0,
                        type_args: keys,
                    });
                }
                HirEffectItem::Param(ep_id) => {
                    if let Some(bound) = subst.effects.get(ep_id) {
                        effs.extend(bound.iter().cloned());
                    } else {
                        ep_set.insert(ep_id.0);
                    }
                }
            }
        }
        Ok((effs, ep_set))
    }

    pub fn eval_refinement_pred(
        &mut self,
        expr: &HirExpr,
        syms: &HashMap<HirLocalId, SymTerm>,
    ) -> R<SymTerm> {
        use hibana_core::CmpOp;
        use hibana_hir::BinaryOp;
        match &expr.kind {
            HirExprKind::Int(n) => Ok(SymTerm::Int(i128::from(*n))),
            HirExprKind::Float(x) => Ok(SymTerm::float(*x)),
            HirExprKind::Bool(b) => Ok(SymTerm::Bool(*b)),
            HirExprKind::Str(s) => Ok(SymTerm::Str(s.as_str().into())),
            HirExprKind::Local(id) => syms.get(id).cloned().ok_or_else(|| {
                Error::new("細分化型の条件内で参照できない変数です")
                    .at(expr.span)
                    .with_sources(&self.hir.sources)
            }),
            HirExprKind::Unary { op, expr: inner } => {
                let x = self.eval_refinement_pred(inner, syms)?;
                match op {
                    UnaryOp::Neg => Ok(SymTerm::neg(x)),
                    UnaryOp::Not => Ok(SymTerm::not(x)),
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                let a = self.eval_refinement_pred(lhs, syms)?;
                let b = self.eval_refinement_pred(rhs, syms)?;
                match op {
                    BinaryOp::Add => Ok(SymTerm::add(a, b)),
                    BinaryOp::Sub => Ok(SymTerm::sub(a, b)),
                    BinaryOp::Mul => Ok(SymTerm::mul(a, b)),
                    BinaryOp::Eq => Ok(SymTerm::cmp(CmpOp::Eq, a, b)),
                    BinaryOp::Ne => Ok(SymTerm::cmp(CmpOp::Ne, a, b)),
                    BinaryOp::Lt => Ok(SymTerm::cmp(CmpOp::Lt, a, b)),
                    BinaryOp::Le => Ok(SymTerm::cmp(CmpOp::Le, a, b)),
                    BinaryOp::Gt => Ok(SymTerm::cmp(CmpOp::Gt, a, b)),
                    BinaryOp::Ge => Ok(SymTerm::cmp(CmpOp::Ge, a, b)),
                    BinaryOp::And => Ok(SymTerm::and(a, b)),
                    BinaryOp::Or => Ok(SymTerm::or(a, b)),
                    BinaryOp::Div | BinaryOp::Rem | BinaryOp::Pow => {
                        self.err("細分化型の条件内では /・%・** は使えません", expr.span)
                    }
                }
            }
            HirExprKind::CallBuiltin {
                builtin: BuiltinCall::Len,
                args,
            } if args.len() == 1 => {
                let inner = self.eval_refinement_pred(&args[0], syms)?;
                Ok(match inner {
                    SymTerm::Str(s) => SymTerm::Int(s.chars().count() as i128),
                    other => SymTerm::Len(Rc::new(other)),
                })
            }
            HirExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } if method == "len" && args.is_empty() => {
                let inner = self.eval_refinement_pred(receiver, syms)?;
                Ok(SymTerm::Len(Rc::new(inner)))
            }
            HirExprKind::Field { base, field } => {
                let inner = self.eval_refinement_pred(base, syms)?;
                Ok(SymTerm::Field(Rc::new(inner), field.clone()))
            }
            _ => self.err("細分化型の条件に書けない式です", expr.span),
        }
    }

    /// 具体 `Ty` から物理表現 `PhysicalRep` を確定し、必要に応じて `StructDef` / `EnumDef` を単相化生成する。
    pub fn physical_rep_of_ty(&mut self, ty: &Ty, extra_facts: &[SymTerm]) -> R<PhysicalRep> {
        match ty {
            Ty::Unit => Ok(PhysicalRep::Unit),
            Ty::Bool => Ok(PhysicalRep::Bool),
            Ty::Float => Ok(PhysicalRep::Float64),
            Ty::Str => Ok(PhysicalRep::Str),
            Ty::Never => Ok(PhysicalRep::Never),
            Ty::Int => Ok(PhysicalRep::Int(IntRep::Int64)),
            Ty::Param(_) => Ok(PhysicalRep::Int(IntRep::Int64)),
            Ty::Vec(elem) => Ok(PhysicalRep::Vec(Box::new(
                self.physical_rep_of_ty(elem, extra_facts)?,
            ))),
            Ty::Ref(elem) => Ok(PhysicalRep::Ref(Box::new(
                self.physical_rep_of_ty(elem, extra_facts)?,
            ))),
            Ty::Struct(sid, args) => {
                Ok(PhysicalRep::Struct(self.ensure_mono_struct_id(*sid, args)?))
            }
            Ty::Enum(eid, args) => Ok(PhysicalRep::Enum(self.ensure_mono_enum_id(*eid, args)?)),
            Ty::Fn {
                params,
                ret,
                effects,
                effect_params,
            } => {
                let mut preps = Vec::with_capacity(params.len());
                for p in params {
                    preps.push(self.physical_rep_of_ty(p, extra_facts)?);
                }
                let rrep = self.physical_rep_of_ty(ret, extra_facts)?;
                Ok(PhysicalRep::Fn {
                    params: preps,
                    ret: Box::new(rrep),
                    takes_ctx: !effects.is_empty() || !effect_params.is_empty(),
                })
            }
            Ty::Refine { .. } => match ty.unrefine() {
                Ty::Int => {
                    let v = self.fresh_sym_var();
                    let v_term = SymTerm::Var(v);
                    let mut facts = extra_facts.to_vec();
                    collect_type_facts(ty, &v_term, &mut facts);
                    let int_rep = self.prover.best_int_rep(&facts, &v_term);
                    Ok(PhysicalRep::Int(int_rep))
                }
                other => {
                    let cloned = other.clone();
                    self.physical_rep_of_ty(&cloned, extra_facts)
                }
            },
        }
    }

    pub fn ensure_mono_struct_id(&mut self, sid: HirStructId, args: &[Ty]) -> R<StructId> {
        let hst = self.structs_hir[&sid];
        if hst.type_params.len() != args.len() {
            return self.err("構造体の型引数数が一致しません", hst.span);
        }
        let mut keys = Vec::with_capacity(args.len());
        for a in args {
            let r = self.physical_rep_of_ty(a, &[])?;
            keys.push(MonoTypeKey::from_ty_and_rep(a, &r));
        }
        if let Some(&cid) = self.mono_structs.get(&(sid, keys.clone())) {
            return Ok(cid);
        }
        let cid = StructId(self.core_structs.len() as u32);
        let display_name = qualified_display(&self.mod_prefixes, hst.module, &hst.name);
        self.core_structs.push(StructDef {
            id: cid,
            name: display_name,
            is_tuple: hst.is_tuple,
            fields: Vec::new(),
        });
        self.mono_structs.insert((sid, keys), cid);
        let fields = self.resolve_mono_struct_fields(sid, args)?;
        self.core_structs[cid.0 as usize].fields = fields
            .iter()
            .map(|(fname, _, frep)| (fname.clone(), frep.clone()))
            .collect();
        let sigs: Vec<String> = args.iter().map(|a| format!("{a:?}")).collect();
        self.mono_struct_infos.insert(
            (cid, sigs),
            MonoStructInfo {
                core_id: cid,
                fields,
            },
        );
        Ok(cid)
    }

    pub fn ensure_mono_struct(&mut self, sid: HirStructId, args: &[Ty]) -> R<MonoStructInfo> {
        let core_id = self.ensure_mono_struct_id(sid, args)?;
        let key = (core_id, args.iter().map(|a| format!("{a:?}")).collect());
        if let Some(info) = self.mono_struct_infos.get(&key) {
            return Ok(info.clone());
        }
        let fields = self.resolve_mono_struct_fields(sid, args)?;
        let info = MonoStructInfo { core_id, fields };
        self.mono_struct_infos.insert(key, info.clone());
        Ok(info)
    }

    fn resolve_mono_struct_fields(
        &mut self,
        sid: HirStructId,
        args: &[Ty],
    ) -> R<Vec<(String, Ty, PhysicalRep)>> {
        let hst = self.structs_hir[&sid];
        let mut subst = SubstEnv::default();
        for (tp, arg_ty) in hst.type_params.iter().zip(args) {
            subst.types.insert(tp.id, arg_ty.clone());
        }
        let mut fields = Vec::with_capacity(hst.fields.len());
        for (fname, fhty) in &hst.fields {
            let fty = self.resolve_type(fhty, &subst, None, &HashMap::new())?;
            let frep = self.physical_rep_of_ty(&fty, &[])?;
            fields.push((fname.clone(), fty, frep));
        }
        Ok(fields)
    }

    pub fn ensure_mono_enum_id(&mut self, eid: HirEnumId, args: &[Ty]) -> R<EnumId> {
        let hen = self.enums_hir[&eid];
        if hen.type_params.len() != args.len() {
            return self.err("列挙型の型引数数が一致しません", hen.span);
        }
        let mut keys = Vec::with_capacity(args.len());
        for a in args {
            let r = self.physical_rep_of_ty(a, &[])?;
            keys.push(MonoTypeKey::from_ty_and_rep(a, &r));
        }
        if let Some(&cid) = self.mono_enums.get(&(eid, keys.clone())) {
            return Ok(cid);
        }
        let cid = EnumId(self.core_enums.len() as u32);
        let enum_disp = qualified_display(&self.mod_prefixes, hen.module, &hen.name);
        self.core_enums.push(EnumDef {
            id: cid,
            name: enum_disp,
            variants: Vec::new(),
        });
        self.mono_enums.insert((eid, keys), cid);
        let variants = self.resolve_mono_enum_variants(eid, args)?;
        self.core_enums[cid.0 as usize].variants = variants
            .iter()
            .map(|v| EnumVariantDef {
                name: v.name.clone(),
                fields: v.fields.iter().map(|(_, _, frep)| frep.clone()).collect(),
            })
            .collect();
        let sigs: Vec<String> = args.iter().map(|a| format!("{a:?}")).collect();
        self.mono_enum_infos.insert(
            (cid, sigs),
            MonoEnumInfo {
                core_id: cid,
                variants,
            },
        );
        Ok(cid)
    }

    pub fn ensure_mono_enum(&mut self, eid: HirEnumId, args: &[Ty]) -> R<MonoEnumInfo> {
        let core_id = self.ensure_mono_enum_id(eid, args)?;
        let key = (core_id, args.iter().map(|a| format!("{a:?}")).collect());
        if let Some(info) = self.mono_enum_infos.get(&key) {
            return Ok(info.clone());
        }
        let variants = self.resolve_mono_enum_variants(eid, args)?;
        let info = MonoEnumInfo { core_id, variants };
        self.mono_enum_infos.insert(key, info.clone());
        Ok(info)
    }

    fn resolve_mono_enum_variants(
        &mut self,
        eid: HirEnumId,
        args: &[Ty],
    ) -> R<Vec<MonoEnumVariantInfo>> {
        let hen = self.enums_hir[&eid];
        let mut subst = SubstEnv::default();
        for (tp, arg_ty) in hen.type_params.iter().zip(args) {
            subst.types.insert(tp.id, arg_ty.clone());
        }
        let mut variants = Vec::with_capacity(hen.variants.len());
        for v in &hen.variants {
            let mut vfields = Vec::with_capacity(v.fields.len());
            for (fname, fhty) in &v.fields {
                let fty = self.resolve_type(fhty, &subst, None, &HashMap::new())?;
                let frep = self.physical_rep_of_ty(&fty, &[])?;
                vfields.push((fname.clone(), fty, frep));
            }
            variants.push(MonoEnumVariantInfo {
                name: qualified_display(&self.mod_prefixes, hen.module, &v.name),
                fields: vfields,
            });
        }
        Ok(variants)
    }

    /// 具体的な型引数・効果引数に対する関数を単相化キューに登録し、`MonoFnSig` を返す。
    pub fn ensure_mono_fn(
        &mut self,
        fid: HirFnId,
        type_args: &[Ty],
        effect_args: &[BTreeSet<EffectInst>],
        call_span: Span,
    ) -> R<MonoFnSig> {
        let hfn = self.fns_hir[&fid];
        if hfn.type_params.len() != type_args.len() {
            return self.err(
                format!(
                    "関数 {} の型引数数が一致しません（期待: {}, 実際: {}）",
                    hfn.name,
                    hfn.type_params.len(),
                    type_args.len()
                ),
                call_span,
            );
        }
        let mut type_keys = Vec::with_capacity(type_args.len());
        let mut type_sigs = Vec::with_capacity(type_args.len());
        for ta in type_args {
            let r = self.physical_rep_of_ty(ta, &[])?;
            type_keys.push(MonoTypeKey::from_ty_and_rep(ta, &r));
            type_sigs.push(format!("{ta:?}"));
        }
        let cache_key = (fid, type_keys, type_sigs, effect_args.to_vec());
        if let Some(sig) = self.mono_fns.get(&cache_key) {
            return Ok(sig.clone());
        }

        let mut subst = SubstEnv::default();
        for (tp, arg_ty) in hfn.type_params.iter().zip(type_args) {
            subst.types.insert(tp.id, arg_ty.clone());
        }
        for (ep, eff_set) in hfn.effect_params.iter().zip(effect_args) {
            subst.effects.insert(ep.id, eff_set.clone());
        }
        for (tp, arg_ty) in hfn.type_params.iter().zip(type_args) {
            for bound in &tp.bounds {
                let mut bargs = Vec::with_capacity(bound.type_args.len());
                for ba in &bound.type_args {
                    bargs.push(self.resolve_type(ba, &subst, None, &HashMap::new())?);
                }
                if !self.satisfies_trait_bound(arg_ty, bound.trait_id, &bargs)? {
                    let tname = self.trait_name(bound.trait_id);
                    let aname = arg_ty.display_name(&self.struct_names, &self.enum_names);
                    return self.err(
                        format!("型 {aname} はトレイト制約 {tname} を満たしていません"),
                        call_span,
                    );
                }
            }
        }

        let mut param_syms_map = HashMap::new();
        let mut param_facts = Vec::new();
        let mut param_tys = Vec::with_capacity(hfn.params.len());
        let mut param_syms = Vec::with_capacity(hfn.params.len());
        let mut param_reps = Vec::with_capacity(hfn.params.len());
        for p in &hfn.params {
            let pty = self.resolve_type(&p.ty, &subst, None, &param_syms_map)?;
            let sv = self.fresh_sym_var();
            let st = if *pty.unrefine() == Ty::Float {
                SymTerm::FloatVar(sv)
            } else {
                SymTerm::Var(sv)
            };
            collect_type_facts(&pty, &st, &mut param_facts);
            let prep = self.physical_rep_of_ty(&pty, &param_facts)?;
            param_syms_map.insert(p.id, st);
            param_tys.push(pty);
            param_syms.push(sv);
            param_reps.push(prep);
        }
        let ret_ty = self.resolve_type(&hfn.ret, &subst, None, &param_syms_map)?;
        let ret_rep = self.physical_rep_of_ty(&ret_ty, &param_facts)?;

        let mut effects = match &hfn.effects {
            Some(reqs) => {
                self.resolve_effect_reqs(reqs, &subst, None, &param_syms_map)?
                    .0
            }
            None => self
                .non_generic_effects
                .get(&fid)
                .cloned()
                .unwrap_or_default(),
        };
        if hfn.effects.is_none()
            && crate::try_fail::auto_caught_fail_error_ty(&ret_ty, self.hir).is_some()
        {
            effects.retain(|e| e.trait_id != hibana_hir::BUILTIN_FAIL_TRAIT.0);
        }

        let core_fn_id = self.fresh_fn_id();
        let sig = MonoFnSig {
            core_id: core_fn_id,
            param_tys: param_tys.clone(),
            param_syms: param_syms.clone(),
            param_reps: param_reps.clone(),
            ret_ty: ret_ty.clone(),
            ret_rep: ret_rep.clone(),
            effects: effects.clone(),
        };
        self.mono_fns.insert(cache_key, sig.clone());
        self.worklist.push(MonoJob::Fn {
            hir_fn_id: fid,
            core_fn_id,
            subst,
            param_tys,
            param_syms,
            param_reps,
            ret_ty,
            ret_rep,
            effects,
        });
        Ok(sig)
    }
}

pub fn qualified_display(
    mod_prefixes: &HashMap<ModuleId, String>,
    mod_id: ModuleId,
    name: &str,
) -> String {
    match mod_prefixes.get(&mod_id).map(String::as_str) {
        Some(p) if !p.is_empty() => format!("{p}::{name}"),
        _ => name.to_string(),
    }
}
