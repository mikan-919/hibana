//! `verify` 構文および `.spec.hb` 仕様モジュールの純 Rust シンボリック形式検証エンジン。
//!
//! 専用の隔離 `GlobalCtx` 上で型検査・純粋性検査・補題 DAG/停止性検査・全パスシンボリック証明を実行し、
//! 本番 `Typed Core IR` および全バックエンドに対して **0 バイト / 0 命令** の完全ゼロコスト消去を保証する。

mod calls;
mod engine;
mod json_sym;
mod lemma;
mod nonlinear;
mod ops;
mod sym_val;

use crate::decl::GlobalCtx;
use crate::effects::collect_mutated_locals_block;
use crate::mono::{CheckOptions, FnChecker, LocalEntry, process_mono_job};
use crate::smt::SymTerm;
use crate::traits::check_overlapping_impls;
use crate::ty::{SubstEnv, Ty, collect_type_facts};
use engine::{SymEngine, SymOutcome, SymState};
use hibana_core::PhysicalRep;
use hibana_hir::{
    BuiltinCall, HirBlock, HirExpr, HirExprKind, HirFn, HirFnId, HirProgram, HirStmt, HirVerify,
};
use hibana_span::R;
use lemma::{
    LemmaSummary, collect_call_sites_in_block, extract_fn_lemma_summary,
    verify_lemma_dag_and_termination,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use sym_val::{ParamModelSpec, SymVal, make_symbolic_input};

/// `verify_hir_program` の検証結果サマリ。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifyReport {
    /// 証明に成功した `verify` ブロック件数
    pub verified_count: usize,
    /// 証明済みの `verify` 名一覧（宣言順）
    pub names: Vec<String>,
}

/// HIR プログラム内のすべての `.spec.hb` 仕様関数と `verify` ブロックを静的に検査・証明する。
pub fn verify_hir_program(hir: &HirProgram) -> R<VerifyReport> {
    let has_spec_fns = hir.functions.iter().any(|f| f.is_spec_only);
    if hir.verifies.is_empty() && !has_spec_fns {
        return Ok(VerifyReport::default());
    }

    check_overlapping_impls(hir)?;
    let mut cx = GlobalCtx::new(hir);
    cx.infer_non_generic_effects()?;

    // 1. `.spec.hb` 仕様専用関数の純粋性・静的型検査
    typecheck_spec_only_functions(&mut cx)?;

    // 2. 各 `verify` ブロックの静的型検査・網羅性検査・純粋性検査（`with {}` 強制）
    for v in &hir.verifies {
        typecheck_verify_block(&mut cx, v)?;
    }

    // `verify` や `.spec.hb` から単相化キューに積まれた関数本体もすべて隔離環境で型検査する
    let verify_opts = CheckOptions::default();
    while let Some(job) = cx.worklist.pop() {
        process_mono_job(&mut cx, job, &verify_opts)?;
    }

    // 3. 補題 DAG 非循環検査と再帰関数の整礎停止測度検査
    verify_lemma_dag_and_termination(&mut cx)?;

    // 4. 補題関数を DAG トポロジカル順で全入力シンボリック証明し、証明済み `LemmaSummary` のみを登録
    let mut proven_lemmas: HashMap<HirFnId, LemmaSummary> = HashMap::new();
    prove_and_register_lemmas(&mut cx, &mut proven_lemmas)?;

    // 5. 各 `verify` ブロックを宣言順に全入力シンボリック証明（空虚な前提の機械的拒否 + 反例生成）
    let mut names = Vec::with_capacity(hir.verifies.len());
    for v in &hir.verifies {
        prove_single_verify(&mut cx, v, &proven_lemmas)?;
        names.push(v.name.clone());
    }

    Ok(VerifyReport {
        verified_count: names.len(),
        names,
    })
}

/// IDE / LSP 用: 最初の反例で停止せず、すべての `verify` ブロックを実行して全エラー・反例を収集する。
pub fn verify_hir_collect_all_errors(hir: &HirProgram) -> (VerifyReport, Vec<hibana_span::Error>) {
    let mut errors = Vec::new();
    let has_spec_fns = hir.functions.iter().any(|f| f.is_spec_only);
    if hir.verifies.is_empty() && !has_spec_fns {
        return (VerifyReport::default(), errors);
    }

    if let Err(e) = check_overlapping_impls(hir) {
        errors.push(e.with_sources(&hir.sources));
        return (VerifyReport::default(), errors);
    }
    let mut cx = GlobalCtx::new(hir);
    if let Err(e) = cx.infer_non_generic_effects() {
        errors.push(e.with_sources(&hir.sources));
        return (VerifyReport::default(), errors);
    }

    if let Err(e) = typecheck_spec_only_functions(&mut cx) {
        errors.push(e.with_sources(&hir.sources));
    }

    let mut valid_verifies = Vec::new();
    for v in &hir.verifies {
        match typecheck_verify_block(&mut cx, v) {
            Ok(()) => valid_verifies.push(v),
            Err(e) => errors.push(e.with_sources(&hir.sources)),
        }
    }

    let verify_opts = CheckOptions::default();
    while let Some(job) = cx.worklist.pop() {
        if let Err(e) = process_mono_job(&mut cx, job, &verify_opts) {
            errors.push(e.with_sources(&hir.sources));
        }
    }

    if !errors.is_empty() {
        return (VerifyReport::default(), errors);
    }

    if let Err(e) = verify_lemma_dag_and_termination(&mut cx) {
        errors.push(e.with_sources(&hir.sources));
        return (VerifyReport::default(), errors);
    }

    let mut proven_lemmas: HashMap<HirFnId, LemmaSummary> = HashMap::new();
    if let Err(e) = prove_and_register_lemmas(&mut cx, &mut proven_lemmas) {
        errors.push(e.with_sources(&hir.sources));
        return (VerifyReport::default(), errors);
    }

    let mut names = Vec::with_capacity(valid_verifies.len());
    for v in valid_verifies {
        match prove_single_verify(&mut cx, v, &proven_lemmas) {
            Ok(()) => names.push(v.name.clone()),
            Err(e) => errors.push(e.with_sources(&hir.sources)),
        }
    }

    (
        VerifyReport {
            verified_count: names.len(),
            names,
        },
        errors,
    )
}

fn typecheck_spec_only_functions(cx: &mut GlobalCtx<'_>) -> R<()> {
    let spec_fns: Vec<&HirFn> = cx.hir.functions.iter().filter(|f| f.is_spec_only).collect();
    for f in spec_fns {
        if !f.effect_params.is_empty() {
            return cx.err(
                ".spec.hb 仕様ファイル内の関数は効果パラメータを持てません（純粋計算のみ許可されます）",
                f.span,
            );
        }
        let inferred = cx
            .non_generic_effects
            .get(&f.id)
            .cloned()
            .unwrap_or_default();
        if !inferred.is_empty() {
            let eff_names: Vec<String> =
                inferred.iter().map(|e| cx.effect_inst_display(e)).collect();
            return cx.err(
                format!(
                    ".spec.hb 仕様ファイル内の関数 {} は純粋計算（with {{}}）のみ許可されます（検出された効果: {}）",
                    f.name,
                    eff_names.join(", ")
                ),
                f.span,
            );
        }
        if f.type_params.is_empty() {
            let _ = cx.ensure_mono_fn(f.id, &[], &[], f.span)?;
        }
    }
    Ok(())
}

fn typecheck_verify_block(cx: &mut GlobalCtx<'_>, v: &HirVerify) -> R<()> {
    let subst = SubstEnv::default();
    let mut param_syms_map = HashMap::new();
    let mut resolved_params = Vec::with_capacity(v.params.len());
    let mut facts = Vec::new();

    for p in &v.params {
        let pty = cx.resolve_type(&p.ty, &subst, None, &param_syms_map)?;
        let sv = cx.fresh_sym_var();
        let st = if *pty.unrefine() == Ty::Float {
            SymTerm::FloatVar(sv)
        } else {
            SymTerm::Var(sv)
        };
        collect_type_facts(&pty, &st, &mut facts);
        let prep = cx.physical_rep_of_ty(&pty, &facts)?;
        param_syms_map.insert(p.id, st.clone());
        resolved_params.push((p, pty, prep, st));
    }

    let mut fc = FnChecker {
        g: cx,
        subst,
        self_ty: None,
        locals: HashMap::new(),
        mutated_in_fn: collect_mutated_locals_block(&v.body),
        outer_mutable_locals: HashSet::new(),
        facts,
        ret_ty: Ty::Unit,
        ret_rep: PhysicalRep::Unit,
        allowed_effects: BTreeSet::new(),
        named_aliases: HashMap::new(),
        loop_depth: 0,
        exit_target: None,
        allow_any_fail: false,
        recorded_fails: Vec::new(),
    };

    for (p, pty, prep, st) in resolved_params {
        let cid = fc.g.fresh_core_local();
        fc.locals.insert(
            p.id,
            LocalEntry {
                core_id: cid,
                name: p.name.clone(),
                mutable: false,
                ty: pty,
                rep: prep,
                sym: st,
            },
        );
    }

    let _ = fc.check_block(&v.body, Some((&Ty::Unit, &PhysicalRep::Unit)), v.span)?;
    Ok(())
}

fn prove_and_register_lemmas(
    cx: &mut GlobalCtx<'_>,
    proven_lemmas: &mut HashMap<HirFnId, LemmaSummary>,
) -> R<()> {
    let candidates: Vec<&HirFn> = cx
        .hir
        .functions
        .iter()
        .filter(|f| is_lemma_candidate(cx, f))
        .collect();
    if candidates.is_empty() {
        return Ok(());
    }
    let cand_ids: HashSet<HirFnId> = candidates.iter().map(|f| f.id).collect();
    let mut visited = HashSet::new();
    let mut order = Vec::new();
    for f in &candidates {
        topo_visit_lemma(cx, f.id, &cand_ids, &mut visited, &mut order);
    }

    for fid in order {
        let hfn = cx.fns_hir[&fid];
        prove_lemma_function(cx, hfn, proven_lemmas)?;
        if let Some(summary) = extract_fn_lemma_summary(cx, hfn) {
            proven_lemmas.insert(fid, summary);
        }
    }
    Ok(())
}

fn is_lemma_candidate(cx: &GlobalCtx<'_>, f: &HirFn) -> bool {
    if !f.type_params.is_empty() || !f.effect_params.is_empty() {
        return false;
    }
    if cx.mod_prefixes.get(&f.module).is_some_and(|p| {
        matches!(
            p.as_str(),
            "std"
                | "math"
                | "collections"
                | "crypto"
                | "url"
                | "http"
                | "json"
                | "sql"
                | "fs"
                | "env"
                | "build"
        )
    }) {
        return false;
    }
    if !cx
        .non_generic_effects
        .get(&f.id)
        .is_none_or(BTreeSet::is_empty)
    {
        return false;
    }
    f.is_spec_only || f.name.starts_with("lemma_") || block_contains_verify_assert(cx, &f.body)
}

fn block_contains_verify_assert(cx: &GlobalCtx<'_>, b: &HirBlock) -> bool {
    for s in &b.stmts {
        match s {
            HirStmt::Expr(e)
            | HirStmt::Let { init: e, .. }
            | HirStmt::Return { value: Some(e), .. } => {
                if expr_is_assert_call(cx, e) {
                    return true;
                }
            }
            HirStmt::While { body, .. } if block_contains_verify_assert(cx, body) => {
                return true;
            }
            _ => {}
        }
    }
    b.tail
        .as_deref()
        .is_some_and(|t| expr_is_assert_call(cx, t))
}

fn expr_is_assert_call(cx: &GlobalCtx<'_>, e: &HirExpr) -> bool {
    match &e.kind {
        HirExprKind::CallBuiltin {
            builtin: BuiltinCall::VerifyAssert,
            ..
        } => true,
        HirExprKind::CallFn { callee, .. } => cx
            .fns_hir
            .get(callee)
            .is_some_and(|f| matches!(f.name.as_str(), "assert" | "assert_eq")),
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            block_contains_verify_assert(cx, then_branch)
                || else_branch
                    .as_deref()
                    .is_some_and(|eb| expr_is_assert_call(cx, eb))
        }
        HirExprKind::Block(b) => block_contains_verify_assert(cx, b),
        _ => false,
    }
}

fn topo_visit_lemma(
    cx: &GlobalCtx<'_>,
    fid: HirFnId,
    cand_ids: &HashSet<HirFnId>,
    visited: &mut HashSet<HirFnId>,
    order: &mut Vec<HirFnId>,
) {
    if !visited.insert(fid) {
        return;
    }
    if let Some(&hfn) = cx.fns_hir.get(&fid) {
        let mut sites = Vec::new();
        collect_call_sites_in_block(&hfn.body, &mut sites);
        for (callee, _, _) in sites {
            if callee != fid && cand_ids.contains(&callee) {
                topo_visit_lemma(cx, callee, cand_ids, visited, order);
            }
        }
    }
    order.push(fid);
}

fn prove_lemma_function(
    cx: &mut GlobalCtx<'_>,
    hfn: &HirFn,
    proven_lemmas: &HashMap<HirFnId, LemmaSummary>,
) -> R<()> {
    let subst = SubstEnv::default();
    let mut facts = Vec::new();
    let mut model_vars = Vec::new();
    let mut locals = HashMap::new();
    let mut param_env_syms = HashMap::new();
    let mut root_params = Vec::with_capacity(hfn.params.len());

    for p in &hfn.params {
        let pty = cx.resolve_type(&p.ty, &subst, None, &param_env_syms)?;
        let val = make_symbolic_input(cx, &pty, &mut facts, &mut model_vars, 0)?;
        param_env_syms.insert(p.id, val.to_refinement_term(cx));
        locals.insert(p.id, (pty, val.clone()));
        root_params.push(ParamModelSpec {
            name: p.name.clone(),
            val,
        });
    }
    let ret_ty = cx.resolve_type(&hfn.ret, &subst, None, &param_env_syms)?;

    if cx.prover.is_unsat(&facts) {
        return cx.err(
            format!(
                "補題関数 {} の前提条件が矛盾しているため空虚な仕様です",
                hfn.name
            ),
            hfn.span,
        );
    }

    let is_self_rec = function_calls_self(hfn);
    // 再帰補題の帰納法ステップ: 停止測度検査済みの自己再帰呼び出しでは帰納法の仮定を利用できるよう一時登録
    let mut inductive_lemmas = proven_lemmas.clone();
    if is_self_rec && let Some(ih) = extract_fn_lemma_summary(cx, hfn) {
        inductive_lemmas.insert(hfn.id, ih);
    }

    let init_state = SymState {
        locals,
        facts,
        subst,
        json_encoded: HashMap::new(),
    };
    let mut engine = SymEngine {
        g: cx,
        verify_name: &hfn.name,
        root_params: &root_params,
        root_model_vars: &model_vars,
        lemmas: &inductive_lemmas,
        inline_depth: 0,
        self_lemma_id: is_self_rec.then_some(hfn.id),
        assert_on_panic: true,
        saw_top_assume: false,
    };

    let outs = engine.exec_block(&hfn.body, vec![init_state])?;
    let mut reachable_count = 0usize;
    for out in outs {
        if let SymOutcome::Value(mut st, got_ty, rval) | SymOutcome::Return(mut st, got_ty, rval) =
            out
            && !engine.g.prover.is_unsat(&st.facts)
        {
            reachable_count += 1;
            engine.check_refinement_subtype(&mut st, &got_ty, &rval, &ret_ty, hfn.span)?;
        }
    }
    let _ = reachable_count;
    Ok(())
}

fn function_calls_self(hfn: &HirFn) -> bool {
    let mut sites = Vec::new();
    collect_call_sites_in_block(&hfn.body, &mut sites);
    sites.iter().any(|(callee, _, _)| *callee == hfn.id)
}

fn prove_single_verify(
    cx: &mut GlobalCtx<'_>,
    v: &HirVerify,
    proven_lemmas: &HashMap<HirFnId, LemmaSummary>,
) -> R<()> {
    let subst = SubstEnv::default();
    let mut init_facts = Vec::new();
    let mut model_vars = Vec::new();
    let mut locals = HashMap::new();
    let mut param_env_syms = HashMap::new();
    let mut root_params = Vec::with_capacity(v.params.len());

    for p in &v.params {
        let pty = cx.resolve_type(&p.ty, &subst, None, &param_env_syms)?;
        let val = make_symbolic_input(cx, &pty, &mut init_facts, &mut model_vars, 0)?;
        param_env_syms.insert(p.id, val.to_refinement_term(cx));
        locals.insert(p.id, (pty, val.clone()));
        root_params.push(ParamModelSpec {
            name: p.name.clone(),
            val,
        });
    }

    // 空虚な証明（Vacuous Proof）検査 1: パラメータ細分化条件だけで充足不能な場合を拒否
    if cx.prover.is_unsat(&init_facts) {
        return cx.err(
            format!(
                "verify ['{}']: 前提条件が矛盾しているため空虚な仕様です",
                v.name
            ),
            v.span,
        );
    }

    let init_state = SymState {
        locals,
        facts: init_facts,
        subst,
        json_encoded: HashMap::new(),
    };
    let mut engine = SymEngine {
        g: cx,
        verify_name: &v.name,
        root_params: &root_params,
        root_model_vars: &model_vars,
        lemmas: proven_lemmas,
        inline_depth: 0,
        self_lemma_id: None,
        assert_on_panic: true,
        saw_top_assume: false,
    };

    let outs = engine.exec_block(&v.body, vec![init_state])?;
    let reachable_paths = outs
        .iter()
        .filter(|o| match o {
            SymOutcome::Value(st, _, _) | SymOutcome::Return(st, _, _) => {
                !engine.g.prover.is_unsat(&st.facts)
            }
            SymOutcome::Break(_) | SymOutcome::Continue(_) => false,
        })
        .count();

    // 空虚な証明（Vacuous Proof）検査 2: `assume(...)` 等で到達可能パスが 0 本になった場合を拒否
    if reachable_paths == 0 {
        return cx.err(
            format!(
                "verify ['{}']: 前提条件が矛盾しているため空虚な仕様です",
                v.name
            ),
            v.span,
        );
    }

    let _ = SymVal::Unit;
    Ok(())
}
