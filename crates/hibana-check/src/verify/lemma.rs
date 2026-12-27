//! 補題（Lemma）事後条件抽出・DAG 非循環検査・再帰関数の停止測度（厳密減少 / ADT 構造的縮小）検査。

use crate::decl::GlobalCtx;
use crate::smt::{SymTerm, SymVar};
use crate::ty::{SubstEnv, Ty, collect_type_facts};
use hibana_core::CmpOp;
use hibana_hir::{
    BinaryOp, BuiltinCall, HirBlock, HirExpr, HirExprKind, HirFn, HirFnId, HirLocalId, HirPat,
    HirPatKind, HirStmt,
};
use hibana_span::R;
use std::collections::{HashMap, HashSet};

/// 証明済み補題関数（または `assert(...)` を含む純粋補題関数）の事後条件要約。
#[derive(Clone, Debug)]
pub(crate) struct LemmaSummary {
    /// 各パラメータに対応するプレースホルダ記号変数
    pub(crate) param_vars: Vec<SymVar>,
    /// 戻り値に対応するプレースホルダ記号変数
    pub(crate) ret_var: SymVar,
    /// 事前条件群（満たされたときのみ事後条件を注入可能）
    pub(crate) requires: Vec<SymTerm>,
    /// 証明済みの事後条件群
    pub(crate) ensures: Vec<SymTerm>,
}

type CallEdgeMap = HashMap<HirFnId, Vec<(HirFnId, Vec<HirExpr>, hibana_span::Span)>>;

/// プログラム内の補題関数（`is_spec_only` または名前が `lemma_` で始まるか本体に `assert` を含む純粋関数）
/// の呼び出しグラフを検査し、循環補題依存（例: `lemma_a` <-> `lemma_b` の非停止相互参照）があればコンパイルエラーにする。
pub(crate) fn verify_lemma_dag_and_termination(g: &mut GlobalCtx<'_>) -> R<()> {
    // 1. `verify` から到達可能な全純粋関数および補題関数の呼び出しグラフを構築
    let mut reachable = HashSet::new();
    let mut queue = Vec::new();
    for v in &g.hir.verifies {
        collect_calls_in_block(&v.body, &mut queue);
    }
    for f in &g.hir.functions {
        if f.is_spec_only || f.name.starts_with("lemma_") {
            queue.push(f.id);
        }
    }
    let mut call_edges: CallEdgeMap = HashMap::new();
    while let Some(fid) = queue.pop() {
        if !reachable.insert(fid) {
            continue;
        }
        let Some(&hfn) = g.fns_hir.get(&fid) else {
            continue;
        };
        let mut sites = Vec::new();
        collect_call_sites_in_block(&hfn.body, &mut sites);
        for (callee, _, _) in &sites {
            if !reachable.contains(callee) {
                queue.push(*callee);
            }
        }
        call_edges.insert(fid, sites);
    }

    // 2. 強連結成分（SCC）/ サイクル検出と停止測度検査
    for &start_fid in &reachable {
        let Some(&hfn) = g.fns_hir.get(&start_fid) else {
            continue;
        };
        // 標準ライブラリ内蔵関数は検査済みとしてスキップ
        if g.mod_prefixes.get(&hfn.module).is_some_and(|p| {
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
            continue;
        }
        check_fn_recursion_and_lemma_cycle(g, hfn, &call_edges)?;
    }

    Ok(())
}

fn check_fn_recursion_and_lemma_cycle(
    g: &mut GlobalCtx<'_>,
    hfn: &HirFn,
    call_edges: &CallEdgeMap,
) -> R<()> {
    // `hfn.id` から自分自身へ戻るパスがあるか探索
    let Some(direct_sites) = call_edges.get(&hfn.id) else {
        return Ok(());
    };

    // (a) 直接自己再帰サイトの停止測度検査
    let mut has_direct_self = false;
    for (callee, args, call_span) in direct_sites {
        if *callee == hfn.id {
            has_direct_self = true;
            if !check_direct_self_recursion_terminates(g, hfn) {
                return g.err(
                    format!(
                        "再帰関数 {} の停止性を証明できません（非負整数の厳密減少または列挙型/構造体の部分要素への構造的再帰が必要です）",
                        hfn.name
                    ),
                    *call_span,
                );
            }
            let _ = args;
        }
    }

    // (b) 他の関数を経由する相互サイクル検査（補題 DAG 違反または相互再帰の非減少サイクル）
    for (callee, _, call_span) in direct_sites {
        if *callee == hfn.id {
            continue;
        }
        let mut visited = HashSet::new();
        if reaches_target(*callee, hfn.id, call_edges, &mut visited) {
            let is_lemma_like = hfn.is_spec_only
                || hfn.name.starts_with("lemma_")
                || g.fns_hir
                    .get(callee)
                    .is_some_and(|cf| cf.is_spec_only || cf.name.starts_with("lemma_"))
                || *hfn.ret.kind_is_unit();
            if is_lemma_like {
                let cname = g
                    .fns_hir
                    .get(callee)
                    .map(|f| f.name.as_str())
                    .unwrap_or("?");
                return g.err(
                    format!(
                        "補題の循環依存は許可されません（{} と {} が循環参照しています）",
                        hfn.name, cname
                    ),
                    *call_span,
                );
            }
            if !has_direct_self && !has_structural_match_param(hfn) {
                let cname = g
                    .fns_hir
                    .get(callee)
                    .map(|f| f.name.as_str())
                    .unwrap_or("?");
                return g.err(
                    format!(
                        "相互再帰関数 {} <-> {} の停止測度を確認できません（循環呼び出し）",
                        hfn.name, cname
                    ),
                    *call_span,
                );
            }
        }
    }

    Ok(())
}

trait HirTypeUnitExt {
    fn kind_is_unit(&self) -> &bool;
}

impl HirTypeUnitExt for hibana_hir::HirType {
    fn kind_is_unit(&self) -> &bool {
        if matches!(self.kind, hibana_hir::HirTypeKind::Unit) {
            &true
        } else {
            &false
        }
    }
}

fn reaches_target(
    cur: HirFnId,
    target: HirFnId,
    edges: &CallEdgeMap,
    visited: &mut HashSet<HirFnId>,
) -> bool {
    if cur == target {
        return true;
    }
    if !visited.insert(cur) {
        return false;
    }
    if let Some(nexts) = edges.get(&cur) {
        for (callee, _, _) in nexts {
            if reaches_target(*callee, target, edges, visited) {
                return true;
            }
        }
    }
    false
}

/// 直接自己再帰関数 `hfn` のすべての自己再帰呼び出しが、以下のいずれかの整礎測度を満たすか検査する:
/// 1. ある ADT パラメータ `p_k` に対する `match` 分解の部分要素（フィールド束縛変数）を渡している（構造的縮小）。
/// 2. ある整数パラメータ `p_k` について、呼び出し時点のパス条件の下で `0 <= arg_k && arg_k < p_k` が純 Rust LIA ソルバで証明できる（または `0 <= p_k` かつ `arg_k < p_k`）。
fn check_direct_self_recursion_terminates(g: &mut GlobalCtx<'_>, hfn: &HirFn) -> bool {
    if !hfn.type_params.is_empty() {
        // ジェネリック構造再帰（`list_len<T>` 等）は構造的部分要素検査で判定
        return check_structural_decrease_on_any_param(hfn);
    }
    if check_structural_decrease_on_any_param(hfn) {
        return true;
    }

    // 整数パラメータごとに全自己呼び出しサイトでの厳密減少を検査
    let subst = SubstEnv::default();
    let mut param_syms = HashMap::new();
    let mut base_facts = Vec::new();
    let mut int_params: Vec<(usize, HirLocalId, SymTerm)> = Vec::new();
    for (idx, p) in hfn.params.iter().enumerate() {
        let Ok(pty) = g.resolve_type(&p.ty, &subst, None, &param_syms) else {
            return false;
        };
        let sv = g.fresh_sym_var();
        let st = SymTerm::Var(sv);
        collect_type_facts(&pty, &st, &mut base_facts);
        param_syms.insert(p.id, st.clone());
        if *pty.unrefine() == Ty::Int {
            int_params.push((idx, p.id, st));
        }
    }
    if int_params.is_empty() {
        return false;
    }

    let mut sites = Vec::new();
    collect_self_calls_with_guards(g, hfn.id, &hfn.body, &param_syms, &base_facts, &mut sites);
    if sites.is_empty() {
        return true;
    }

    for (p_idx, _, p_sym) in &int_params {
        let all_decrease = sites.iter().all(|(path_facts, arg_terms)| {
            let Some(Some(arg_sym)) = arg_terms.get(*p_idx) else {
                return false;
            };
            let strictly_smaller = SymTerm::cmp(CmpOp::Lt, arg_sym.clone(), p_sym.clone());
            let non_neg_arg = SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), arg_sym.clone());
            let non_neg_param = SymTerm::cmp(CmpOp::Gt, p_sym.clone(), SymTerm::Int(0));
            g.prover.prove(path_facts, &strictly_smaller)
                && (g.prover.prove(path_facts, &non_neg_arg)
                    || g.prover.prove(path_facts, &non_neg_param))
        });
        if all_decrease {
            return true;
        }
    }
    false
}

fn has_structural_match_param(hfn: &HirFn) -> bool {
    check_structural_decrease_on_any_param(hfn)
}

fn check_structural_decrease_on_any_param(hfn: &HirFn) -> bool {
    for (p_idx, p) in hfn.params.iter().enumerate() {
        let mut sub_locals = HashSet::new();
        collect_subpattern_bindings_of_param(&hfn.body, p.id, &mut sub_locals);
        if sub_locals.is_empty() {
            continue;
        }
        let mut sites = Vec::new();
        collect_call_sites_in_block(&hfn.body, &mut sites);
        let self_sites: Vec<_> = sites
            .into_iter()
            .filter(|(callee, _, _)| *callee == hfn.id)
            .collect();
        if !self_sites.is_empty()
            && self_sites.iter().all(|(_, args, _)| {
                args.get(p_idx)
                    .is_some_and(|a| expr_is_substructure_of(a, p.id, &sub_locals))
            })
        {
            return true;
        }
    }
    false
}

fn expr_is_substructure_of(
    e: &HirExpr,
    param_id: HirLocalId,
    sub_locals: &HashSet<HirLocalId>,
) -> bool {
    match &e.kind {
        HirExprKind::Local(id) => sub_locals.contains(id),
        HirExprKind::Field { base, .. } => match &base.kind {
            HirExprKind::Local(id) => *id == param_id || sub_locals.contains(id),
            _ => expr_is_substructure_of(base, param_id, sub_locals),
        },
        _ => false,
    }
}

fn collect_subpattern_bindings_of_param(
    b: &HirBlock,
    param_id: HirLocalId,
    out: &mut HashSet<HirLocalId>,
) {
    for s in &b.stmts {
        match s {
            HirStmt::Let { id, init, .. } => {
                if let HirExprKind::Field { base, .. } = &init.kind
                    && matches!(&base.kind, HirExprKind::Local(bid) if *bid == param_id || out.contains(bid))
                {
                    out.insert(*id);
                }
                collect_subpattern_in_expr(init, param_id, out);
            }
            HirStmt::LetPat { pat, init, .. } => {
                if matches!(&init.kind, HirExprKind::Local(bid) if *bid == param_id || out.contains(bid))
                {
                    collect_proper_pat_binds(pat, false, out);
                }
                collect_subpattern_in_expr(init, param_id, out);
            }
            HirStmt::While { cond, body, .. } => {
                collect_subpattern_in_expr(cond, param_id, out);
                collect_subpattern_bindings_of_param(body, param_id, out);
            }
            HirStmt::Return { value: Some(v), .. }
            | HirStmt::Expr(v)
            | HirStmt::Assign { value: v, .. } => {
                collect_subpattern_in_expr(v, param_id, out);
            }
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        collect_subpattern_in_expr(t, param_id, out);
    }
}

fn collect_subpattern_in_expr(e: &HirExpr, param_id: HirLocalId, out: &mut HashSet<HirLocalId>) {
    match &e.kind {
        HirExprKind::Match { scrutinee, arms } => {
            let scrut_is_param = matches!(
                &scrutinee.kind,
                HirExprKind::Local(id) if *id == param_id || out.contains(id)
            );
            for arm in arms {
                if scrut_is_param {
                    collect_proper_pat_binds(&arm.pat, false, out);
                }
                collect_subpattern_in_expr(&arm.body, param_id, out);
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_subpattern_in_expr(cond, param_id, out);
            collect_subpattern_bindings_of_param(then_branch, param_id, out);
            if let Some(eb) = else_branch {
                collect_subpattern_in_expr(eb, param_id, out);
            }
        }
        HirExprKind::Block(b) | HirExprKind::TryBlock(b) => {
            collect_subpattern_bindings_of_param(b, param_id, out);
        }
        _ => {}
    }
}

fn collect_proper_pat_binds(pat: &HirPat, inside_ctor: bool, out: &mut HashSet<HirLocalId>) {
    match &pat.kind {
        HirPatKind::Bind(id, _) if inside_ctor => {
            out.insert(*id);
        }
        HirPatKind::Variant { fields, .. } | HirPatKind::Struct { fields, .. } => {
            for f in fields {
                collect_proper_pat_binds(f, true, out);
            }
        }
        _ => {}
    }
}

#[allow(clippy::type_complexity)]
fn collect_self_calls_with_guards(
    g: &mut GlobalCtx<'_>,
    self_id: HirFnId,
    block: &HirBlock,
    env: &HashMap<HirLocalId, SymTerm>,
    facts: &[SymTerm],
    out: &mut Vec<(Vec<SymTerm>, Vec<Option<SymTerm>>)>,
) {
    let mut local_env = env.clone();
    let mut cur_facts = facts.to_vec();
    for s in &block.stmts {
        match s {
            HirStmt::Let {
                id, mutable, init, ..
            } => {
                collect_self_calls_in_expr(g, self_id, init, &local_env, &cur_facts, out);
                if !*mutable && let Some(t) = simple_int_bool_term(init, &local_env) {
                    local_env.insert(*id, t);
                }
            }
            HirStmt::Assign { target, value, .. } => {
                collect_self_calls_in_expr(g, self_id, value, &local_env, &cur_facts, out);
                local_env.remove(target);
            }
            HirStmt::Return { value: Some(v), .. } => {
                collect_self_calls_in_expr(g, self_id, v, &local_env, &cur_facts, out);
            }
            HirStmt::Expr(e) => {
                if let HirExprKind::CallBuiltin {
                    builtin: BuiltinCall::VerifyAssume,
                    args,
                } = &e.kind
                    && args.len() == 1
                    && let Some(ct) = simple_int_bool_term(&args[0], &local_env)
                {
                    cur_facts.push(ct);
                }
                // `if cond { return ... }` の早期リターン否定伝播
                if let HirExprKind::If {
                    cond,
                    then_branch,
                    else_branch: None,
                } = &e.kind
                {
                    collect_self_calls_in_expr(g, self_id, e, &local_env, &cur_facts, out);
                    if block_always_returns(then_branch)
                        && let Some(ct) = simple_int_bool_term(cond, &local_env)
                    {
                        cur_facts.push(SymTerm::not(ct));
                    }
                } else {
                    collect_self_calls_in_expr(g, self_id, e, &local_env, &cur_facts, out);
                }
            }
            HirStmt::While { cond, body, .. } => {
                collect_self_calls_in_expr(g, self_id, cond, &local_env, &cur_facts, out);
                collect_self_calls_with_guards(g, self_id, body, &local_env, &cur_facts, out);
            }
            _ => {}
        }
    }
    if let Some(t) = &block.tail {
        collect_self_calls_in_expr(g, self_id, t, &local_env, &cur_facts, out);
    }
}

fn block_always_returns(b: &HirBlock) -> bool {
    b.stmts.iter().any(|s| matches!(s, HirStmt::Return { .. }))
}

#[allow(clippy::type_complexity)]
fn collect_self_calls_in_expr(
    g: &mut GlobalCtx<'_>,
    self_id: HirFnId,
    expr: &HirExpr,
    env: &HashMap<HirLocalId, SymTerm>,
    facts: &[SymTerm],
    out: &mut Vec<(Vec<SymTerm>, Vec<Option<SymTerm>>)>,
) {
    match &expr.kind {
        HirExprKind::CallFn { callee, args, .. } => {
            for a in args {
                collect_self_calls_in_expr(g, self_id, a, env, facts, out);
            }
            if *callee == self_id && !g.prover.is_unsat(facts) {
                let arg_terms = args.iter().map(|a| simple_int_bool_term(a, env)).collect();
                out.push((facts.to_vec(), arg_terms));
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_self_calls_in_expr(g, self_id, cond, env, facts, out);
            let cond_t = simple_int_bool_term(cond, env);
            let mut tf = facts.to_vec();
            if let Some(ct) = &cond_t {
                tf.push(ct.clone());
            }
            collect_self_calls_with_guards(g, self_id, then_branch, env, &tf, out);
            if let Some(eb) = else_branch {
                let mut ef = facts.to_vec();
                if let Some(ct) = cond_t {
                    ef.push(SymTerm::not(ct));
                }
                collect_self_calls_in_expr(g, self_id, eb, env, &ef, out);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_self_calls_in_expr(g, self_id, scrutinee, env, facts, out);
            let scrut_t = simple_int_bool_term(scrutinee, env);
            let mut negs = facts.to_vec();
            for arm in arms {
                let mut af = negs.clone();
                if let (Some(st), HirPatKind::Int(n)) = (&scrut_t, &arm.pat.kind) {
                    af.push(SymTerm::cmp(
                        CmpOp::Eq,
                        st.clone(),
                        SymTerm::Int(i128::from(*n)),
                    ));
                    negs.push(SymTerm::cmp(
                        CmpOp::Ne,
                        st.clone(),
                        SymTerm::Int(i128::from(*n)),
                    ));
                }
                collect_self_calls_in_expr(g, self_id, &arm.body, env, &af, out);
            }
        }
        HirExprKind::Binary { op, lhs, rhs } => {
            collect_self_calls_in_expr(g, self_id, lhs, env, facts, out);
            let mut rf = facts.to_vec();
            if *op == BinaryOp::And
                && let Some(lt) = simple_int_bool_term(lhs, env)
            {
                rf.push(lt);
            } else if *op == BinaryOp::Or
                && let Some(lt) = simple_int_bool_term(lhs, env)
            {
                rf.push(SymTerm::not(lt));
            }
            collect_self_calls_in_expr(g, self_id, rhs, env, &rf, out);
        }
        HirExprKind::Unary { expr: x, .. }
        | HirExprKind::Field { base: x, .. }
        | HirExprKind::Propagate { expr: x, .. } => {
            collect_self_calls_in_expr(g, self_id, x, env, facts, out);
        }
        HirExprKind::Block(b) | HirExprKind::TryBlock(b) => {
            collect_self_calls_with_guards(g, self_id, b, env, facts, out);
        }
        HirExprKind::Array(xs)
        | HirExprKind::EnumLit { fields: xs, .. }
        | HirExprKind::CallBuiltin { args: xs, .. } => {
            for x in xs {
                collect_self_calls_in_expr(g, self_id, x, env, facts, out);
            }
        }
        HirExprKind::StructLit { fields, .. } => {
            for (_, f) in fields {
                collect_self_calls_in_expr(g, self_id, f, env, facts, out);
            }
        }
        HirExprKind::MethodCall { receiver, args, .. } => {
            collect_self_calls_in_expr(g, self_id, receiver, env, facts, out);
            for a in args {
                collect_self_calls_in_expr(g, self_id, a, env, facts, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn simple_int_bool_term(
    expr: &HirExpr,
    env: &HashMap<HirLocalId, SymTerm>,
) -> Option<SymTerm> {
    match &expr.kind {
        HirExprKind::Int(n) => Some(SymTerm::Int(i128::from(*n))),
        HirExprKind::Bool(b) => Some(SymTerm::Bool(*b)),
        HirExprKind::Local(id) => env.get(id).cloned(),
        HirExprKind::Unary { op, expr: inner } => {
            let x = simple_int_bool_term(inner, env)?;
            match op {
                hibana_hir::UnaryOp::Neg => Some(SymTerm::neg(x)),
                hibana_hir::UnaryOp::Not => Some(SymTerm::not(x)),
            }
        }
        HirExprKind::Binary { op, lhs, rhs } => {
            let a = simple_int_bool_term(lhs, env)?;
            let b = simple_int_bool_term(rhs, env)?;
            match op {
                BinaryOp::Add => Some(SymTerm::add(a, b)),
                BinaryOp::Sub => Some(SymTerm::sub(a, b)),
                BinaryOp::Mul => Some(SymTerm::mul(a, b)),
                BinaryOp::Div => match (&a, &b) {
                    (_, SymTerm::Int(k)) if *k > 1 => match &a {
                        SymTerm::Int(x) => Some(SymTerm::Int(x / k)),
                        _ => None,
                    },
                    _ => None,
                },
                BinaryOp::Eq => Some(SymTerm::cmp(CmpOp::Eq, a, b)),
                BinaryOp::Ne => Some(SymTerm::cmp(CmpOp::Ne, a, b)),
                BinaryOp::Lt => Some(SymTerm::cmp(CmpOp::Lt, a, b)),
                BinaryOp::Le => Some(SymTerm::cmp(CmpOp::Le, a, b)),
                BinaryOp::Gt => Some(SymTerm::cmp(CmpOp::Gt, a, b)),
                BinaryOp::Ge => Some(SymTerm::cmp(CmpOp::Ge, a, b)),
                BinaryOp::And => Some(SymTerm::and(a, b)),
                BinaryOp::Or => Some(SymTerm::or(a, b)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn collect_calls_in_block(b: &HirBlock, out: &mut Vec<HirFnId>) {
    let mut sites = Vec::new();
    collect_call_sites_in_block(b, &mut sites);
    for (fid, _, _) in sites {
        out.push(fid);
    }
}

pub(crate) fn collect_call_sites_in_block(
    b: &HirBlock,
    out: &mut Vec<(HirFnId, Vec<HirExpr>, hibana_span::Span)>,
) {
    for s in &b.stmts {
        match s {
            HirStmt::Let { init: e, .. }
            | HirStmt::LetPat { init: e, .. }
            | HirStmt::Assign { value: e, .. }
            | HirStmt::Return { value: Some(e), .. }
            | HirStmt::Expr(e) => collect_call_sites_in_expr(e, out),
            HirStmt::While { cond, body, .. } => {
                collect_call_sites_in_expr(cond, out);
                collect_call_sites_in_block(body, out);
            }
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        collect_call_sites_in_expr(t, out);
    }
}

fn collect_call_sites_in_expr(
    e: &HirExpr,
    out: &mut Vec<(HirFnId, Vec<HirExpr>, hibana_span::Span)>,
) {
    match &e.kind {
        HirExprKind::CallFn { callee, args, .. } => {
            out.push((*callee, args.clone(), e.span));
            for a in args {
                collect_call_sites_in_expr(a, out);
            }
        }
        HirExprKind::MethodCall { receiver, args, .. } => {
            collect_call_sites_in_expr(receiver, out);
            for a in args {
                collect_call_sites_in_expr(a, out);
            }
        }
        HirExprKind::Unary { expr: x, .. }
        | HirExprKind::Field { base: x, .. }
        | HirExprKind::Propagate { expr: x, .. }
        | HirExprKind::Exit(x) => collect_call_sites_in_expr(x, out),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_call_sites_in_expr(lhs, out);
            collect_call_sites_in_expr(rhs, out);
        }
        HirExprKind::Array(xs)
        | HirExprKind::EnumLit { fields: xs, .. }
        | HirExprKind::CallBuiltin { args: xs, .. }
        | HirExprKind::CallEffect { args: xs, .. } => {
            for x in xs {
                collect_call_sites_in_expr(x, out);
            }
        }
        HirExprKind::StructLit { fields, .. } => {
            for (_, f) in fields {
                collect_call_sites_in_expr(f, out);
            }
        }
        HirExprKind::CallIndirect { callee, args } => {
            collect_call_sites_in_expr(callee, out);
            for a in args {
                collect_call_sites_in_expr(a, out);
            }
        }
        HirExprKind::Lambda { body, .. }
        | HirExprKind::Block(body)
        | HirExprKind::TryBlock(body) => collect_call_sites_in_block(body, out),
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_call_sites_in_expr(cond, out);
            collect_call_sites_in_block(then_branch, out);
            if let Some(eb) = else_branch {
                collect_call_sites_in_expr(eb, out);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_call_sites_in_expr(scrutinee, out);
            for arm in arms {
                collect_call_sites_in_expr(&arm.body, out);
            }
        }
        HirExprKind::With { provisions, body } => {
            for p in provisions {
                for arm in &p.arms {
                    collect_call_sites_in_block(&arm.body, out);
                }
            }
            collect_call_sites_in_block(body, out);
        }
        _ => {}
    }
}

/// 関数定義から細分化戻り値型および末尾 `assert(...)` を補題要約 `LemmaSummary` として抽出する。
pub(crate) fn extract_fn_lemma_summary(g: &mut GlobalCtx<'_>, hfn: &HirFn) -> Option<LemmaSummary> {
    if !hfn.type_params.is_empty() || !hfn.effect_params.is_empty() {
        return None;
    }
    let subst = SubstEnv::default();
    let mut param_syms = HashMap::new();
    let mut param_vars = Vec::with_capacity(hfn.params.len());
    let mut requires = Vec::new();
    for p in &hfn.params {
        let pty = g.resolve_type(&p.ty, &subst, None, &param_syms).ok()?;
        let sv = g.fresh_sym_var();
        let st = SymTerm::Var(sv);
        collect_type_facts(&pty, &st, &mut requires);
        param_syms.insert(p.id, st);
        param_vars.push(sv);
    }
    let ret_ty = g.resolve_type(&hfn.ret, &subst, None, &param_syms).ok()?;
    let ret_var = g.fresh_sym_var();
    let ret_st = SymTerm::Var(ret_var);
    let mut ensures = Vec::new();
    collect_type_facts(&ret_ty, &ret_st, &mut ensures);

    // 補題関数本体のトップレベル `std::assert(...)` / `VerifyAssert` を事後条件として収集
    for s in &hfn.body.stmts {
        if let HirStmt::Expr(e) = s
            && let Some(goal) = extract_top_assert_cond(g, e, &param_syms)
        {
            ensures.push(goal);
        }
    }
    if let Some(tail) = &hfn.body.tail
        && let Some(goal) = extract_top_assert_cond(g, tail, &param_syms)
    {
        ensures.push(goal);
    }

    if ensures.is_empty() {
        return None;
    }
    Some(LemmaSummary {
        param_vars,
        ret_var,
        requires,
        ensures,
    })
}

fn extract_top_assert_cond(
    g: &GlobalCtx<'_>,
    e: &HirExpr,
    env: &HashMap<HirLocalId, SymTerm>,
) -> Option<SymTerm> {
    match &e.kind {
        HirExprKind::CallBuiltin {
            builtin: BuiltinCall::VerifyAssert,
            args,
        } if args.len() == 1 => simple_call_aware_term(&args[0], env),
        HirExprKind::CallFn { callee, args, .. } => {
            let cf = g.fns_hir.get(callee)?;
            if cf.name == "assert" && args.len() == 1 {
                return simple_call_aware_term(&args[0], env);
            }
            if cf.name == "assert_eq" && args.len() == 2 {
                let a = simple_call_aware_term(&args[0], env)?;
                let b = simple_call_aware_term(&args[1], env)?;
                return Some(SymTerm::cmp(CmpOp::Eq, a, b));
            }
            None
        }
        _ => None,
    }
}

fn simple_call_aware_term(expr: &HirExpr, env: &HashMap<HirLocalId, SymTerm>) -> Option<SymTerm> {
    if let Some(t) = simple_int_bool_term(expr, env) {
        return Some(t);
    }
    match &expr.kind {
        HirExprKind::CallFn { callee, args, .. } => {
            let mut aterms = Vec::with_capacity(args.len());
            for a in args {
                aterms.push(simple_call_aware_term(a, env)?);
            }
            Some(SymTerm::App(format!("fn#{}", callee.0), aterms))
        }
        HirExprKind::Binary { op, lhs, rhs } => {
            let a = simple_call_aware_term(lhs, env)?;
            let b = simple_call_aware_term(rhs, env)?;
            match op {
                BinaryOp::Add => Some(SymTerm::add(a, b)),
                BinaryOp::Sub => Some(SymTerm::sub(a, b)),
                BinaryOp::Mul => Some(SymTerm::mul(a, b)),
                BinaryOp::Eq => Some(SymTerm::cmp(CmpOp::Eq, a, b)),
                BinaryOp::Ne => Some(SymTerm::cmp(CmpOp::Ne, a, b)),
                BinaryOp::Lt => Some(SymTerm::cmp(CmpOp::Lt, a, b)),
                BinaryOp::Le => Some(SymTerm::cmp(CmpOp::Le, a, b)),
                BinaryOp::Gt => Some(SymTerm::cmp(CmpOp::Gt, a, b)),
                BinaryOp::Ge => Some(SymTerm::cmp(CmpOp::Ge, a, b)),
                BinaryOp::And => Some(SymTerm::and(a, b)),
                BinaryOp::Or => Some(SymTerm::or(a, b)),
                _ => None,
            }
        }
        _ => None,
    }
}
