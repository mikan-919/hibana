//! エントリポイント `check_and_lower`・単相化ワーカー・関数スコープ検査器 `FnChecker`。

use crate::decl::{GlobalCtx, MonoJob};
use crate::effects::collect_mutated_locals_block;
use crate::smt::SymTerm;
use crate::traits::check_overlapping_impls;
use crate::try_fail::{
    auto_caught_fail_error_ty, wrap_auto_fail_handler, wrap_root_fail_panic_handler,
};
use crate::ty::{CanonTy, EffectInst, SubstEnv, Ty, collect_type_facts};
use hibana_core::{
    Block, CmpOp, EnumId, Expr, ExprKind, FnId, Function, HandlerId, LocalId, Param, PhysicalRep,
    Program, StructId, TagArm,
};
use hibana_hir::{
    BUILTIN_ASYNC_TRAIT, BUILTIN_CONSOLE_TRAIT, BUILTIN_FAIL_TRAIT, BUILTIN_STDERR_TRAIT,
    ENTRY_MODULE, HirEffectItem, HirFnId, HirLocalId, HirProgram, HirType, HirWithReq, TraitId,
};
use hibana_span::{R, Span};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

#[derive(Clone)]
pub struct LocalEntry {
    pub core_id: LocalId,
    pub name: String,
    pub mutable: bool,
    pub ty: Ty,
    pub rep: PhysicalRep,
    pub sym: SymTerm,
}

pub struct CheckedExpr {
    pub core: Expr,
    pub ty: Ty,
    pub sym: SymTerm,
}

pub struct FnChecker<'g, 'a> {
    pub g: &'g mut GlobalCtx<'a>,
    pub subst: SubstEnv,
    pub self_ty: Option<Ty>,
    pub locals: HashMap<HirLocalId, LocalEntry>,
    pub mutated_in_fn: HashSet<HirLocalId>,
    /// 外側スコープの `let mut` 変数（クロージャ内からの再代入を禁止するため保持）。
    pub outer_mutable_locals: HashSet<HirLocalId>,
    pub facts: Vec<SymTerm>,
    pub ret_ty: Ty,
    pub ret_rep: PhysicalRep,
    pub allowed_effects: BTreeSet<EffectInst>,
    pub named_aliases: HashMap<String, TraitId>,
    pub loop_depth: usize,
    pub exit_target: Option<(HandlerId, Option<Ty>, Vec<Ty>)>,
    /// `try { ... }` や `main` / `test` で任意の `Fail<E>` を一時許容するか。
    pub allow_any_fail: bool,
    /// スコープ内で実際に送出された `Fail<E>` のエラー型一覧。
    pub recorded_fails: Vec<Ty>,
}

/// 型検査・単相化時のルート環境オプション。
#[derive(Debug, Clone)]
pub struct CheckOptions {
    /// ホスト実行時（`hibana <file.hb>` / `hibana test` / `hibana check`）に `std::build::Build` を基底提供するか。
    pub allow_host_build: bool,
    /// スタンドアロン実行（`Eval` / `JS` / `Native`）時に `std::env::Env` と `std::fs::Fs` を基底提供するか（`WASM` では `false`）。
    pub allow_host_env_fs: bool,
    /// WASM ライブラリ公開モード（`main` の引数なし制約を免除し、`entry` を生成しない）。
    pub library_mode: bool,
    /// WASM ライブラリ公開対象のトップレベル関数一覧（`Console` 以外の未解決効果要求をコンパイル時拒否）。
    pub library_exports: Vec<HirFnId>,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            allow_host_build: false,
            allow_host_env_fs: true,
            library_mode: false,
            library_exports: Vec::new(),
        }
    }
}

pub fn check_and_lower_with_options(
    hir: &HirProgram,
    opts: CheckOptions,
) -> R<(Program, HashMap<HirFnId, FnId>)> {
    crate::verify::verify_hir_program(hir)?;
    check_overlapping_impls(hir)?;
    let mut cx = GlobalCtx::new(hir);
    cx.infer_non_generic_effects()?;

    let mut entry_core_fn = None;
    let mut top_fn_map = HashMap::new();
    for f in &hir.functions {
        if f.is_spec_only {
            continue;
        }
        if f.type_params.is_empty() && f.effect_params.is_empty() {
            let sig = cx.ensure_mono_fn(f.id, &[], &[], f.span)?;
            top_fn_map.insert(f.id, sig.core_id);
            if !opts.library_mode && hir.entry == Some(f.id) {
                entry_core_fn = Some(sig.core_id);
            }
        } else if !opts.library_mode && hir.entry == Some(f.id) {
            return cx.err("main 関数はジェネリック引数を持てません", f.span);
        }
    }

    while let Some(job) = cx.worklist.pop() {
        process_mono_job(&mut cx, job, &opts)?;
    }

    let mut core_tests = Vec::new();
    for (label, mod_id, hir_fid) in &hir.tests {
        if *mod_id == ENTRY_MODULE {
            let sig = cx.ensure_mono_fn(*hir_fid, &[], &[], cx.fns_hir[hir_fid].span)?;
            core_tests.push((label.clone(), sig.core_id));
        }
    }
    while let Some(job) = cx.worklist.pop() {
        process_mono_job(&mut cx, job, &opts)?;
    }

    Ok((
        Program {
            structs: cx.core_structs,
            enums: cx.core_enums,
            externs: cx.core_externs,
            functions: cx.core_functions,
            entry: entry_core_fn,
            tests: core_tests,
            entry_provides_console: true,
            native_http_handler: None,
        },
        top_fn_map,
    ))
}

pub(crate) fn process_mono_job(cx: &mut GlobalCtx<'_>, job: MonoJob, opts: &CheckOptions) -> R<()> {
    match job {
        MonoJob::Fn {
            hir_fn_id,
            core_fn_id,
            subst,
            param_tys,
            param_syms,
            param_reps,
            ret_ty,
            ret_rep,
            effects,
        } => {
            let hfn = cx.fns_hir[&hir_fn_id];
            let is_entry = !opts.library_mode && cx.hir.entry == Some(hir_fn_id);
            let is_test = cx.hir.tests.iter().any(|(_, _, tfid)| *tfid == hir_fn_id);
            let is_entry_or_test = is_entry || is_test;
            if is_entry_or_test {
                let kind_label = if is_entry { "main" } else { "test" };
                if !hfn.params.is_empty() {
                    return cx.err(format!("{kind_label} は引数を持てません"), hfn.span);
                }
                for eff in &effects {
                    let is_build_cap =
                        opts.allow_host_build && cx.hir.build_trait == Some(TraitId(eff.trait_id));
                    let is_env_fs_cap = opts.allow_host_env_fs
                        && (cx.hir.fs_trait == Some(TraitId(eff.trait_id))
                            || cx.hir.env_trait == Some(TraitId(eff.trait_id))
                            || cx.hir.http_trait == Some(TraitId(eff.trait_id)));
                    let is_fail_cap = eff.trait_id == BUILTIN_FAIL_TRAIT.0;
                    if eff.trait_id != BUILTIN_CONSOLE_TRAIT.0
                        && eff.trait_id != BUILTIN_STDERR_TRAIT.0
                        && eff.trait_id != BUILTIN_ASYNC_TRAIT.0
                        && !is_build_cap
                        && !is_env_fs_cap
                        && !is_fail_cap
                    {
                        let tname = cx.trait_name(TraitId(eff.trait_id));
                        return cx.err(
                            format!("{kind_label} は Console 以外の要求を持てません: {tname}"),
                            hfn.span,
                        );
                    }
                }
            }
            if opts.library_exports.contains(&hir_fn_id) {
                for eff in &effects {
                    if eff.trait_id != BUILTIN_CONSOLE_TRAIT.0
                        && eff.trait_id != BUILTIN_STDERR_TRAIT.0
                    {
                        let tname = cx.trait_name(TraitId(eff.trait_id));
                        return cx.err(
                            format!(
                                "WASM 公開関数 {} は Console 以外の要求を持てません: {tname}",
                                hfn.name
                            ),
                            hfn.span,
                        );
                    }
                }
            }

            let auto_catch_err_ty = auto_caught_fail_error_ty(&ret_ty, cx.hir);
            let mut body_allowed = if is_entry_or_test && hfn.effects.is_none() {
                let mut root_effs = effects.clone();
                root_effs.insert(EffectInst {
                    trait_id: BUILTIN_CONSOLE_TRAIT.0,
                    type_args: Vec::new(),
                });
                root_effs.insert(EffectInst {
                    trait_id: BUILTIN_STDERR_TRAIT.0,
                    type_args: Vec::new(),
                });
                root_effs.insert(EffectInst {
                    trait_id: BUILTIN_ASYNC_TRAIT.0,
                    type_args: Vec::new(),
                });
                if opts.allow_host_build
                    && let Some(bt) = cx.hir.build_trait
                {
                    root_effs.insert(EffectInst {
                        trait_id: bt.0,
                        type_args: Vec::new(),
                    });
                }
                if opts.allow_host_env_fs {
                    if let Some(ft) = cx.hir.fs_trait {
                        root_effs.insert(EffectInst {
                            trait_id: ft.0,
                            type_args: Vec::new(),
                        });
                    }
                    if let Some(et) = cx.hir.env_trait {
                        root_effs.insert(EffectInst {
                            trait_id: et.0,
                            type_args: Vec::new(),
                        });
                    }
                    if let Some(ht) = cx.hir.http_trait {
                        root_effs.insert(EffectInst {
                            trait_id: ht.0,
                            type_args: Vec::new(),
                        });
                    }
                }
                root_effs
            } else {
                effects.clone()
            };

            if let Some(ref err_ty) = auto_catch_err_ty {
                body_allowed.insert(EffectInst {
                    trait_id: BUILTIN_FAIL_TRAIT.0,
                    type_args: vec![CanonTy::from_ty(err_ty)],
                });
            }

            let external_takes_ctx = if is_entry_or_test && hfn.effects.is_none() {
                true
            } else {
                !effects.is_empty()
            };

            let named_aliases = extract_named_aliases(&hfn.effects);
            let mut fc = FnChecker {
                g: cx,
                subst,
                self_ty: None,
                locals: HashMap::new(),
                mutated_in_fn: collect_mutated_locals_block(&hfn.body),
                outer_mutable_locals: HashSet::new(),
                facts: Vec::new(),
                ret_ty: ret_ty.clone(),
                ret_rep: ret_rep.clone(),
                allowed_effects: body_allowed,
                named_aliases,
                loop_depth: 0,
                exit_target: None,
                allow_any_fail: is_entry_or_test && auto_catch_err_ty.is_none(),
                recorded_fails: Vec::new(),
            };

            let mut core_params = Vec::with_capacity(hfn.params.len());
            for (((p, pty), &sv), prep) in hfn
                .params
                .iter()
                .zip(&param_tys)
                .zip(&param_syms)
                .zip(&param_reps)
            {
                let cid = fc.g.fresh_core_local();
                let st = if *pty.unrefine() == Ty::Float {
                    SymTerm::FloatVar(sv)
                } else {
                    SymTerm::Var(sv)
                };
                collect_type_facts(pty, &st, &mut fc.facts);
                fc.locals.insert(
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
                core_params.push(Param {
                    id: cid,
                    name: p.name.clone(),
                    rep: prep.clone(),
                });
            }

            let (mut body_blk, _, _) =
                fc.check_block(&hfn.body, Some((&ret_ty, &ret_rep)), hfn.span)?;
            let recorded_fails = std::mem::take(&mut fc.recorded_fails);

            if auto_catch_err_ty.is_some() {
                body_blk = wrap_auto_fail_handler(cx, body_blk, &ret_ty, &ret_rep, hfn.span)?;
            } else if is_entry_or_test && !recorded_fails.is_empty() {
                body_blk = wrap_root_fail_panic_handler(
                    cx,
                    body_blk,
                    &ret_rep,
                    &recorded_fails,
                    hfn.span,
                )?;
            }

            cx.core_functions.push(Function {
                id: core_fn_id,
                name: hfn.name.clone(),
                params: core_params,
                ret: ret_rep,
                takes_ctx: external_takes_ctx,
                body: body_blk,
                span: hfn.span,
            });
        }
        MonoJob::ImplMethod {
            impl_idx,
            method_name,
            core_fn_id,
            subst,
            self_ty,
            self_rep,
            param_tys,
            param_reps,
            ret_ty,
            ret_rep,
            effects,
        } => {
            let imp = &cx.hir.impls[impl_idx];
            let m = imp
                .methods
                .iter()
                .find(|m| m.name == method_name)
                .expect("impl method exists");
            let mut inferred_effs = if m.effects.is_some() {
                effects
            } else {
                cx.collect_effects_in_block(&m.body)
            };
            let auto_catch = auto_caught_fail_error_ty(&ret_ty, cx.hir);
            if m.effects.is_none() {
                inferred_effs.retain(|e| e.trait_id != BUILTIN_FAIL_TRAIT.0);
            }
            let mut body_allowed = inferred_effs.clone();
            if let Some(ref err_ty) = auto_catch {
                body_allowed.insert(EffectInst {
                    trait_id: BUILTIN_FAIL_TRAIT.0,
                    type_args: vec![CanonTy::from_ty(err_ty)],
                });
            }
            let named_aliases = extract_named_aliases(&m.effects);

            let mut fc = FnChecker {
                g: cx,
                subst,
                self_ty: Some(self_ty.clone()),
                locals: HashMap::new(),
                mutated_in_fn: collect_mutated_locals_block(&m.body),
                outer_mutable_locals: HashSet::new(),
                facts: Vec::new(),
                ret_ty: ret_ty.clone(),
                ret_rep: ret_rep.clone(),
                allowed_effects: body_allowed,
                named_aliases,
                loop_depth: 0,
                exit_target: None,
                allow_any_fail: false,
                recorded_fails: Vec::new(),
            };

            let mut core_params = Vec::with_capacity(1 + m.params.len());
            let self_cid = fc.g.fresh_core_local();
            let self_sv = fc.g.fresh_sym_var();
            let self_st = SymTerm::Var(self_sv);
            collect_type_facts(&self_ty, &self_st, &mut fc.facts);
            fc.locals.insert(
                m.self_local,
                LocalEntry {
                    core_id: self_cid,
                    name: m.self_name.clone(),
                    mutable: false,
                    ty: self_ty,
                    rep: self_rep.clone(),
                    sym: self_st,
                },
            );
            core_params.push(Param {
                id: self_cid,
                name: m.self_name.clone(),
                rep: self_rep,
            });

            for ((p, pty), prep) in m.params.iter().zip(&param_tys).zip(&param_reps) {
                let cid = fc.g.fresh_core_local();
                let sv = fc.g.fresh_sym_var();
                let st = SymTerm::Var(sv);
                collect_type_facts(pty, &st, &mut fc.facts);
                fc.locals.insert(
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
                core_params.push(Param {
                    id: cid,
                    name: p.name.clone(),
                    rep: prep.clone(),
                });
            }

            let (mut body_blk, _, _) =
                fc.check_block(&m.body, Some((&ret_ty, &ret_rep)), m.span)?;
            if auto_catch.is_some() {
                body_blk = wrap_auto_fail_handler(cx, body_blk, &ret_ty, &ret_rep, m.span)?;
            }
            let tname = cx.trait_name(imp.trait_id);
            cx.core_functions.push(Function {
                id: core_fn_id,
                name: format!("{tname}::{method_name}"),
                params: core_params,
                ret: ret_rep,
                takes_ctx: !inferred_effs.is_empty(),
                body: body_blk,
                span: m.span,
            });
        }
        MonoJob::DefaultTraitMethod {
            trait_id,
            method_name,
            core_fn_id,
            subst,
            self_ty,
            self_rep,
            param_tys,
            param_reps,
            ret_ty,
            ret_rep,
            effects,
        } => {
            let htr = cx.traits_hir[&trait_id];
            let tm = htr
                .methods
                .iter()
                .find(|m| m.name == method_name)
                .expect("trait default method exists");
            let dbody = tm.default_body.as_ref().expect("default body present");
            let mut inferred_effs = if tm.effects.is_some() {
                effects
            } else {
                cx.collect_effects_in_block(dbody)
            };
            let auto_catch = auto_caught_fail_error_ty(&ret_ty, cx.hir);
            if tm.effects.is_none() {
                inferred_effs.retain(|e| e.trait_id != BUILTIN_FAIL_TRAIT.0);
            }
            let mut body_allowed = inferred_effs.clone();
            if let Some(ref err_ty) = auto_catch {
                body_allowed.insert(EffectInst {
                    trait_id: BUILTIN_FAIL_TRAIT.0,
                    type_args: vec![CanonTy::from_ty(err_ty)],
                });
            }
            let named_aliases = extract_named_aliases(&tm.effects);

            let mut fc = FnChecker {
                g: cx,
                subst,
                self_ty: Some(self_ty.clone()),
                locals: HashMap::new(),
                mutated_in_fn: collect_mutated_locals_block(dbody),
                outer_mutable_locals: HashSet::new(),
                facts: Vec::new(),
                ret_ty: ret_ty.clone(),
                ret_rep: ret_rep.clone(),
                allowed_effects: body_allowed,
                named_aliases,
                loop_depth: 0,
                exit_target: None,
                allow_any_fail: false,
                recorded_fails: Vec::new(),
            };

            let mut core_params = Vec::with_capacity(1 + tm.params.len());
            let self_cid = fc.g.fresh_core_local();
            let self_sv = fc.g.fresh_sym_var();
            let self_st = SymTerm::Var(self_sv);
            collect_type_facts(&self_ty, &self_st, &mut fc.facts);
            if let Some(self_hid) = tm.self_local {
                fc.locals.insert(
                    self_hid,
                    LocalEntry {
                        core_id: self_cid,
                        name: "self".into(),
                        mutable: false,
                        ty: self_ty,
                        rep: self_rep.clone(),
                        sym: self_st,
                    },
                );
            }
            core_params.push(Param {
                id: self_cid,
                name: "self".into(),
                rep: self_rep,
            });

            for (((phid, pname, _), pty), prep) in tm.params.iter().zip(&param_tys).zip(&param_reps)
            {
                let cid = fc.g.fresh_core_local();
                let sv = fc.g.fresh_sym_var();
                let st = SymTerm::Var(sv);
                collect_type_facts(pty, &st, &mut fc.facts);
                fc.locals.insert(
                    *phid,
                    LocalEntry {
                        core_id: cid,
                        name: pname.clone(),
                        mutable: false,
                        ty: pty.clone(),
                        rep: prep.clone(),
                        sym: st,
                    },
                );
                core_params.push(Param {
                    id: cid,
                    name: pname.clone(),
                    rep: prep.clone(),
                });
            }

            let (mut body_blk, _, _) = fc.check_block(dbody, Some((&ret_ty, &ret_rep)), tm.span)?;
            if auto_catch.is_some() {
                body_blk = wrap_auto_fail_handler(cx, body_blk, &ret_ty, &ret_rep, tm.span)?;
            }
            cx.core_functions.push(Function {
                id: core_fn_id,
                name: format!("{}::{method_name}", htr.name),
                params: core_params,
                ret: ret_rep,
                takes_ctx: !inferred_effs.is_empty(),
                body: body_blk,
                span: tm.span,
            });
        }
    }
    Ok(())
}

fn extract_named_aliases(reqs: &Option<Vec<HirWithReq>>) -> HashMap<String, TraitId> {
    let mut map = HashMap::new();
    if let Some(es) = reqs {
        for r in es {
            if let HirEffectItem::Trait { trait_id, .. } = r.item
                && let Some(a) = &r.alias
            {
                map.insert(a.clone(), trait_id);
            }
        }
    }
    map
}

impl<'g, 'a> FnChecker<'g, 'a> {
    pub fn local_sym_env(&self) -> HashMap<HirLocalId, SymTerm> {
        self.locals
            .iter()
            .map(|(k, v)| (*k, v.sym.clone()))
            .collect()
    }

    pub fn resolve_local_type(&mut self, hty: &HirType) -> R<Ty> {
        let sym_env = self.local_sym_env();
        let self_ty = self.self_ty.clone();
        self.g
            .resolve_type(hty, &self.subst, self_ty.as_ref(), &sym_env)
    }

    pub fn coerce_to(
        &mut self,
        checked: CheckedExpr,
        expected_ty: &Ty,
        expected_rep: &PhysicalRep,
        span: Span,
    ) -> R<Expr> {
        self.g
            .verify_subtype(&self.facts, &checked.ty, &checked.sym, expected_ty, span)?;
        Ok(self.g.coerce_expr_rep(checked.core, expected_rep, span))
    }

    pub fn require_effect(&self, trait_id: TraitId, alias: Option<&str>, span: Span) -> R<()> {
        if let Some(a) = alias
            && self.named_aliases.get(a) != Some(&trait_id)
        {
            let tname = self.g.trait_name(trait_id);
            return self.g.err(
                format!("名前付き要求 {tname}({a}) が宣言されていません"),
                span,
            );
        }
        if trait_id == BUILTIN_FAIL_TRAIT && self.allow_any_fail {
            return Ok(());
        }
        let has_trait = self
            .allowed_effects
            .iter()
            .any(|e| e.trait_id == trait_id.0);
        if !has_trait {
            let tname = self.g.trait_name(trait_id);
            return self
                .g
                .err(format!("要求 {tname} が宣言または提供されていません"), span);
        }
        Ok(())
    }

    pub fn require_effect_inst(&mut self, eff: &EffectInst, span: Span) -> R<()> {
        if eff.trait_id == BUILTIN_FAIL_TRAIT.0 {
            if let Some(ct) = eff.type_args.first() {
                return self.require_fail_with_error_ty(&ct.to_ty(), span);
            }
            if self.allow_any_fail {
                return Ok(());
            }
        }
        if !eff.type_args.is_empty() {
            let matched = self.allowed_effects.iter().any(|e| {
                e.trait_id == eff.trait_id
                    && (e.type_args.is_empty() || e.type_args == eff.type_args)
            });
            if !matched {
                let disp = self.g.effect_inst_display(eff);
                return self
                    .g
                    .err(format!("要求 {disp} が宣言または提供されていません"), span);
            }
            return Ok(());
        }
        self.require_effect(TraitId(eff.trait_id), None, span)
    }

    pub fn require_fail_with_error_ty(&mut self, err_ty: &Ty, span: Span) -> R<()> {
        let base_err = err_ty.deep_unrefine();
        let want_canon = CanonTy::from_ty(&base_err);
        if !self
            .recorded_fails
            .iter()
            .any(|t| CanonTy::from_ty(t) == want_canon)
        {
            self.recorded_fails.push(base_err.clone());
        }
        if self.allow_any_fail {
            return Ok(());
        }
        let mut matched_any_fail = false;
        for eff in &self.allowed_effects {
            if eff.trait_id == BUILTIN_FAIL_TRAIT.0 {
                matched_any_fail = true;
                if eff.type_args.is_empty() || eff.type_args[0] == want_canon {
                    return Ok(());
                }
            }
        }
        if matched_any_fail {
            let got_name = base_err.display_name(&self.g.struct_names, &self.g.enum_names);
            return self.g.err(
                format!(
                    "型が一致しません: '?' のエラー型 {got_name} が関数の戻り値型または Fail<E> と一致しません（'? {{ e -> ... }}' で変換してください）"
                ),
                span,
            );
        }
        let got_name = base_err.display_name(&self.g.struct_names, &self.g.enum_names);
        if base_err == Ty::Unit {
            self.g.err(
                "Option に '?' を使うには、戻り値型を Option<...> にするか '? { -> err }' / 'try { ... }' を使ってください",
                span,
            )
        } else {
            self.g.err(
                format!(
                    "Result<..., {got_name}> に '?' を使うには、戻り値型を Result<..., {got_name}> にするか 'with Fail<{got_name}>' / 'try {{ ... }}' を使ってください"
                ),
                span,
            )
        }
    }

    pub fn bind_value_equality_fact(&mut self, ty: &Ty, var_sym: &SymTerm, val_sym: &SymTerm) {
        match ty.unrefine() {
            Ty::Int | Ty::Float | Ty::Bool => {
                self.facts
                    .push(SymTerm::cmp(CmpOp::Eq, var_sym.clone(), val_sym.clone()));
            }
            Ty::Vec(_) | Ty::Str => {
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(var_sym.clone())),
                    SymTerm::Len(Rc::new(val_sym.clone())),
                ));
            }
            _ => {}
        }
    }
}

impl<'a> GlobalCtx<'a> {
    /// 再帰構造体の物理表現変換関数を合成・メモ化して呼び出す（`List<Byte>` → `List<int>` 等の無限展開防止）。
    fn push_unary_coerce_fn(
        &mut self,
        (fid, name, arg): (FnId, String, LocalId),
        (from_rep, to_rep): (PhysicalRep, PhysicalRep),
        tail_kind: ExprKind,
        expr: Expr,
        span: Span,
    ) -> Expr {
        self.core_functions.push(Function {
            id: fid,
            name,
            params: vec![Param {
                id: arg,
                name: "$v".into(),
                rep: from_rep,
            }],
            ret: to_rep.clone(),
            takes_ctx: false,
            body: Block {
                stmts: Vec::new(),
                tail: Some(Box::new(Expr::new(tail_kind, to_rep.clone(), span))),
                rep: to_rep.clone(),
            },
            span,
        });
        Expr::new(
            ExprKind::CallDirect {
                callee: fid,
                args: vec![expr],
            },
            to_rep,
            span,
        )
    }

    pub(crate) fn coerce_struct_via_helper(
        &mut self,
        expr: Expr,
        fsid: StructId,
        tsid: StructId,
        span: Span,
    ) -> Expr {
        let from_rep = PhysicalRep::Struct(fsid);
        let to_rep = PhysicalRep::Struct(tsid);
        if let Some(&fid) = self.coerce_helpers.get(&(from_rep.clone(), to_rep.clone())) {
            return Expr::new(
                ExprKind::CallDirect {
                    callee: fid,
                    args: vec![expr],
                },
                to_rep,
                span,
            );
        }
        let Some(fdef) = self.core_structs.iter().find(|s| s.id == fsid).cloned() else {
            return expr;
        };
        let Some(tdef) = self.core_structs.iter().find(|s| s.id == tsid).cloned() else {
            return expr;
        };
        let fid = self.fresh_fn_id();
        self.coerce_helpers
            .insert((from_rep.clone(), to_rep.clone()), fid);
        let arg = self.fresh_core_local();
        let mut fields = Vec::with_capacity(tdef.fields.len());
        for (i, ((_, frep), (_, trep))) in fdef.fields.iter().zip(&tdef.fields).enumerate() {
            let fg = Expr::new(
                ExprKind::FieldGet {
                    base: Box::new(Expr::new(ExprKind::Local(arg), from_rep.clone(), span)),
                    struct_id: fsid,
                    field_index: i,
                },
                frep.clone(),
                span,
            );
            fields.push(self.coerce_expr_rep(fg, trep, span));
        }
        self.push_unary_coerce_fn(
            (fid, format!("$coerce_struct_{}_{}", fsid.0, tsid.0), arg),
            (from_rep, to_rep),
            ExprKind::StructLit {
                struct_id: tsid,
                fields,
            },
            expr,
            span,
        )
    }

    /// 再帰列挙型の物理表現変換関数を合成・メモ化して呼び出す。
    pub(crate) fn coerce_enum_via_helper(
        &mut self,
        expr: Expr,
        feid: EnumId,
        teid: EnumId,
        span: Span,
    ) -> Expr {
        let from_rep = PhysicalRep::Enum(feid);
        let to_rep = PhysicalRep::Enum(teid);
        if let Some(&fid) = self.coerce_helpers.get(&(from_rep.clone(), to_rep.clone())) {
            return Expr::new(
                ExprKind::CallDirect {
                    callee: fid,
                    args: vec![expr],
                },
                to_rep,
                span,
            );
        }
        let Some(fdef) = self.core_enums.iter().find(|e| e.id == feid).cloned() else {
            return expr;
        };
        let Some(tdef) = self.core_enums.iter().find(|e| e.id == teid).cloned() else {
            return expr;
        };
        let fid = self.fresh_fn_id();
        self.coerce_helpers
            .insert((from_rep.clone(), to_rep.clone()), fid);
        let arg = self.fresh_core_local();
        let mut arms = Vec::with_capacity(fdef.variants.len());
        for (vidx, (fv, tv)) in fdef.variants.iter().zip(&tdef.variants).enumerate() {
            let mut bindings = Vec::with_capacity(fv.fields.len());
            let mut rebuilt = Vec::with_capacity(tv.fields.len());
            for (frep, trep) in fv.fields.iter().zip(&tv.fields) {
                let bid = self.fresh_core_local();
                bindings.push((Some(bid), frep.clone()));
                let loc = Expr::new(ExprKind::Local(bid), frep.clone(), span);
                rebuilt.push(self.coerce_expr_rep(loc, trep, span));
            }
            arms.push(TagArm {
                variant_index: vidx,
                bindings,
                body: Block {
                    stmts: Vec::new(),
                    tail: Some(Box::new(Expr::new(
                        ExprKind::EnumLit {
                            enum_id: teid,
                            variant_index: vidx,
                            fields: rebuilt,
                        },
                        to_rep.clone(),
                        span,
                    ))),
                    rep: to_rep.clone(),
                },
            });
        }
        let scrutinee = Box::new(Expr::new(ExprKind::Local(arg), from_rep.clone(), span));
        self.push_unary_coerce_fn(
            (fid, format!("$coerce_enum_{}_{}", feid.0, teid.0), arg),
            (from_rep, to_rep),
            ExprKind::SwitchTag {
                scrutinee,
                enum_id: feid,
                arms,
                default: None,
            },
            expr,
            span,
        )
    }
}
