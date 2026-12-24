//! エントリポイント `check_and_lower`・単相化ワーカー・関数スコープ検査器 `FnChecker`。

use crate::decl::{GlobalCtx, MonoJob};
use crate::effects::collect_mutated_locals_block;
use crate::smt::SymTerm;
use crate::traits::check_overlapping_impls;
use crate::ty::{EffectInst, SubstEnv, Ty, collect_type_facts};
use hibana_core::{CmpOp, Expr, FnId, Function, HandlerId, LocalId, Param, PhysicalRep, Program};
use hibana_hir::{
    BUILTIN_ASYNC_TRAIT, BUILTIN_CONSOLE_TRAIT, ENTRY_MODULE, HirEffectItem, HirFnId, HirLocalId,
    HirProgram, HirType, HirWithReq, TraitId,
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
    pub facts: Vec<SymTerm>,
    pub ret_ty: Ty,
    pub ret_rep: PhysicalRep,
    pub allowed_effects: BTreeSet<EffectInst>,
    pub named_aliases: HashMap<String, TraitId>,
    pub loop_depth: usize,
    pub exit_target: Option<(HandlerId, Option<Ty>, Vec<Ty>)>,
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
    check_overlapping_impls(hir)?;
    let mut cx = GlobalCtx::new(hir);
    cx.infer_non_generic_effects()?;

    let mut entry_core_fn = None;
    let mut top_fn_map = HashMap::new();
    for f in &hir.functions {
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

    // エントリモジュール（`ENTRY_MODULE`）で定義された `test` ケース一覧を Core IR `Program.tests` に登録する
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
        },
        top_fn_map,
    ))
}

fn process_mono_job(cx: &mut GlobalCtx<'_>, job: MonoJob, opts: &CheckOptions) -> R<()> {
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
                            || cx.hir.env_trait == Some(TraitId(eff.trait_id)));
                    if eff.trait_id != BUILTIN_CONSOLE_TRAIT.0
                        && eff.trait_id != BUILTIN_ASYNC_TRAIT.0
                        && !is_build_cap
                        && !is_env_fs_cap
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
                    if eff.trait_id != BUILTIN_CONSOLE_TRAIT.0 {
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
            let allowed_effects = if is_entry_or_test && hfn.effects.is_none() {
                let mut root_effs = effects;
                root_effs.insert(EffectInst {
                    trait_id: BUILTIN_CONSOLE_TRAIT.0,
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
                }
                root_effs
            } else {
                effects
            };
            let named_aliases = extract_named_aliases(&hfn.effects);

            let mut fc = FnChecker {
                g: cx,
                subst,
                self_ty: None,
                locals: HashMap::new(),
                mutated_in_fn: collect_mutated_locals_block(&hfn.body),
                facts: Vec::new(),
                ret_ty: ret_ty.clone(),
                ret_rep: ret_rep.clone(),
                allowed_effects: allowed_effects.clone(),
                named_aliases,
                loop_depth: 0,
                exit_target: None,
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

            let (body_blk, _, _) =
                fc.check_block(&hfn.body, Some((&ret_ty, &ret_rep)), hfn.span)?;
            cx.core_functions.push(Function {
                id: core_fn_id,
                name: hfn.name.clone(),
                params: core_params,
                ret: ret_rep,
                takes_ctx: !allowed_effects.is_empty(),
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
            let inferred_effs = if m.effects.is_some() {
                effects
            } else {
                cx.collect_effects_in_block(&m.body)
            };
            let named_aliases = extract_named_aliases(&m.effects);

            let mut fc = FnChecker {
                g: cx,
                subst,
                self_ty: Some(self_ty.clone()),
                locals: HashMap::new(),
                mutated_in_fn: collect_mutated_locals_block(&m.body),
                facts: Vec::new(),
                ret_ty: ret_ty.clone(),
                ret_rep: ret_rep.clone(),
                allowed_effects: inferred_effs.clone(),
                named_aliases,
                loop_depth: 0,
                exit_target: None,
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

            let (body_blk, _, _) = fc.check_block(&m.body, Some((&ret_ty, &ret_rep)), m.span)?;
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
            let inferred_effs = if tm.effects.is_some() {
                effects
            } else {
                cx.collect_effects_in_block(dbody)
            };
            let named_aliases = extract_named_aliases(&tm.effects);

            let mut fc = FnChecker {
                g: cx,
                subst,
                self_ty: Some(self_ty.clone()),
                locals: HashMap::new(),
                mutated_in_fn: collect_mutated_locals_block(dbody),
                facts: Vec::new(),
                ret_ty: ret_ty.clone(),
                ret_rep: ret_rep.clone(),
                allowed_effects: inferred_effs.clone(),
                named_aliases,
                loop_depth: 0,
                exit_target: None,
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

            let (body_blk, _, _) = fc.check_block(dbody, Some((&ret_ty, &ret_rep)), tm.span)?;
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
