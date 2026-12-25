//! `with` 効果推論（不動点反復）・自由変数／変更変数収集。

use crate::decl::GlobalCtx;
use crate::ty::{EffectInst, SubstEnv};
use hibana_hir::{
    BUILTIN_ASYNC_TRAIT, BUILTIN_FAIL_TRAIT, BuiltinCall, HirBlock, HirEffectItem, HirExpr,
    HirExprKind, HirFnId, HirLocalId, HirStmt, HirTypeKind,
};
use hibana_span::R;
use std::collections::{BTreeSet, HashMap, HashSet};

impl<'a> GlobalCtx<'a> {
    /// `with` 節を省略した非ジェネリック関数の要求効果集合を不動点反復で推論する。
    pub fn infer_non_generic_effects(&mut self) -> R<()> {
        // まず明示 `with` 節を持つ関数の初期集合を設定
        for f in &self.hir.functions {
            if !f.type_params.is_empty() || !f.effect_params.is_empty() {
                continue;
            }
            if let Some(reqs) = &f.effects {
                let (effs, _) =
                    self.resolve_effect_reqs(reqs, &SubstEnv::default(), None, &HashMap::new())?;
                self.non_generic_effects.insert(f.id, effs);
            } else {
                self.non_generic_effects.insert(f.id, BTreeSet::new());
            }
        }

        let max_iters = self.hir.functions.len() + 6;
        for _ in 0..max_iters {
            let mut changed = false;
            for f in &self.hir.functions {
                if !f.type_params.is_empty() || !f.effect_params.is_empty() || f.effects.is_some() {
                    continue;
                }
                let mut inferred = self.collect_effects_in_block(&f.body);
                inferred.retain(|e| e.trait_id != BUILTIN_FAIL_TRAIT.0);
                if self.non_generic_effects.get(&f.id) != Some(&inferred) {
                    self.non_generic_effects.insert(f.id, inferred);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        Ok(())
    }

    pub fn collect_effects_in_block(&self, block: &HirBlock) -> BTreeSet<EffectInst> {
        let mut out = BTreeSet::new();
        for s in &block.stmts {
            match s {
                HirStmt::Let { init, .. }
                | HirStmt::LetPat { init, .. }
                | HirStmt::Assign { value: init, .. } => {
                    out.extend(self.collect_effects_in_expr(init));
                }
                HirStmt::While { cond, body, .. } => {
                    out.extend(self.collect_effects_in_expr(cond));
                    out.extend(self.collect_effects_in_block(body));
                }
                HirStmt::Return { value: Some(v), .. } => {
                    out.extend(self.collect_effects_in_expr(v));
                }
                HirStmt::Expr(e) => {
                    out.extend(self.collect_effects_in_expr(e));
                }
                HirStmt::Break { .. }
                | HirStmt::Continue { .. }
                | HirStmt::Return { value: None, .. } => {}
            }
        }
        if let Some(tail) = &block.tail {
            out.extend(self.collect_effects_in_expr(tail));
        }
        out
    }

    fn effect_inst_from_hir_req(
        &self,
        trait_id: hibana_hir::TraitId,
        type_args: &[hibana_hir::HirType],
    ) -> EffectInst {
        let mut cargs = Vec::with_capacity(type_args.len());
        for ta in type_args {
            if let Some(ct) = self.try_resolve_concrete_canon_ty(ta) {
                cargs.push(ct);
            } else {
                cargs.clear();
                break;
            }
        }
        EffectInst {
            trait_id: trait_id.0,
            type_args: cargs,
        }
    }

    fn collect_callable_arg_effects(&self, a: &HirExpr) -> BTreeSet<EffectInst> {
        match &a.kind {
            HirExprKind::Lambda { body: lbody, .. } => self.collect_effects_in_block(lbody),
            HirExprKind::FnRef(arg_fid) => {
                if let Some(effs) = self.non_generic_effects.get(arg_fid) {
                    effs.clone()
                } else if let Some(afn) = self.fns_hir.get(arg_fid)
                    && let Some(reqs) = &afn.effects
                {
                    reqs.iter()
                        .filter_map(|r| match &r.item {
                            HirEffectItem::Trait {
                                trait_id,
                                type_args,
                            } => Some(self.effect_inst_from_hir_req(*trait_id, type_args)),
                            _ => None,
                        })
                        .collect()
                } else {
                    BTreeSet::new()
                }
            }
            _ => BTreeSet::new(),
        }
    }

    pub fn collect_effects_in_expr(&self, expr: &HirExpr) -> BTreeSet<EffectInst> {
        let mut out = BTreeSet::new();
        match &expr.kind {
            HirExprKind::Unit
            | HirExprKind::Int(_)
            | HirExprKind::Float(_)
            | HirExprKind::Bool(_)
            | HirExprKind::Str(_)
            | HirExprKind::Local(_)
            | HirExprKind::FnRef(_)
            | HirExprKind::Lambda { .. } => {}
            HirExprKind::Unary { expr: inner, .. }
            | HirExprKind::Field { base: inner, .. }
            | HirExprKind::Exit(inner) => {
                out.extend(self.collect_effects_in_expr(inner));
            }
            HirExprKind::Propagate {
                expr: inner,
                err_map,
            } => {
                out.extend(self.collect_effects_in_expr(inner));
                if let Some(m) = err_map {
                    out.extend(self.collect_effects_in_block(&m.body));
                }
                out.insert(EffectInst {
                    trait_id: BUILTIN_FAIL_TRAIT.0,
                    type_args: Vec::new(),
                });
            }
            HirExprKind::TryBlock(b) => {
                let mut body_effs = self.collect_effects_in_block(b);
                body_effs.retain(|e| e.trait_id != BUILTIN_FAIL_TRAIT.0);
                out.extend(body_effs);
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index {
                base: lhs,
                index: rhs,
            } => {
                out.extend(self.collect_effects_in_expr(lhs));
                out.extend(self.collect_effects_in_expr(rhs));
            }
            HirExprKind::Array(xs) | HirExprKind::EnumLit { fields: xs, .. } => {
                for x in xs {
                    out.extend(self.collect_effects_in_expr(x));
                }
            }
            HirExprKind::CallBuiltin { builtin, args } => {
                for x in args {
                    out.extend(self.collect_effects_in_expr(x));
                }
                match builtin {
                    BuiltinCall::AsyncSleep | BuiltinCall::AsyncYield => {
                        out.insert(EffectInst {
                            trait_id: BUILTIN_ASYNC_TRAIT.0,
                            type_args: Vec::new(),
                        });
                    }
                    BuiltinCall::ParallelAll => {
                        if let Some(HirExpr {
                            kind: HirExprKind::Array(elems),
                            ..
                        }) = args.first()
                        {
                            for el in elems {
                                out.extend(self.collect_callable_arg_effects(el));
                            }
                        }
                    }
                    BuiltinCall::ParallelJoin => {
                        for el in args.iter().take(2) {
                            out.extend(self.collect_callable_arg_effects(el));
                        }
                    }
                    _ => {}
                }
            }
            HirExprKind::StructLit { fields, .. } => {
                for (_, f) in fields {
                    out.extend(self.collect_effects_in_expr(f));
                }
            }
            HirExprKind::MethodCall {
                from_mod,
                receiver,
                method,
                args,
                ..
            } => {
                out.extend(self.collect_effects_in_expr(receiver));
                for a in args {
                    out.extend(self.collect_effects_in_expr(a));
                }
                // UFCS で解決されうる自由関数の効果（+ 高階コールバック残余効果）も保守的に収集する
                if let Some(cands) = self.visible_fns.get(&(*from_mod, method.clone()))
                    && cands.len() == 1
                {
                    let fid = cands[0];
                    if let Some(effs) = self.non_generic_effects.get(&fid) {
                        out.extend(effs.iter().cloned());
                    } else if let Some(hfn) = self.fns_hir.get(&fid)
                        && let Some(reqs) = &hfn.effects
                    {
                        for r in reqs {
                            if let HirEffectItem::Trait {
                                trait_id,
                                type_args,
                            } = &r.item
                            {
                                out.insert(self.effect_inst_from_hir_req(*trait_id, type_args));
                            }
                        }
                    }
                    if let Some(hfn) = self.fns_hir.get(&fid)
                        && !hfn.effect_params.is_empty()
                    {
                        for (a, p) in args.iter().zip(hfn.params.iter().skip(1)) {
                            let mut consumed = HashSet::new();
                            let mut forwards_residual = false;
                            if let HirTypeKind::Fn {
                                effects: p_reqs, ..
                            } = &p.ty.kind
                            {
                                for r in p_reqs {
                                    match &r.item {
                                        HirEffectItem::Trait { trait_id, .. } => {
                                            consumed.insert(trait_id.0);
                                        }
                                        HirEffectItem::Param(_) => forwards_residual = true,
                                    }
                                }
                            }
                            if forwards_residual {
                                for eff in self.collect_callable_arg_effects(a) {
                                    if !consumed.contains(&eff.trait_id) {
                                        out.insert(eff);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            HirExprKind::CallFn { callee, args, .. } => {
                for a in args {
                    out.extend(self.collect_effects_in_expr(a));
                }
                if let Some(effs) = self.non_generic_effects.get(callee) {
                    out.extend(effs.iter().cloned());
                } else if let Some(hfn) = self.fns_hir.get(callee)
                    && let Some(reqs) = &hfn.effects
                {
                    for r in reqs {
                        if let HirEffectItem::Trait {
                            trait_id,
                            type_args,
                        } = &r.item
                        {
                            out.insert(self.effect_inst_from_hir_req(*trait_id, type_args));
                        }
                    }
                }
                // 効果多相 `<R: Effect>` を持つ高階呼び出しの場合、渡された関数／無名関数の残余効果のみ収集
                if let Some(hfn) = self.fns_hir.get(callee)
                    && !hfn.effect_params.is_empty()
                {
                    for (a, p) in args.iter().zip(&hfn.params) {
                        let mut consumed = HashSet::new();
                        let mut forwards_residual = false;
                        if let hibana_hir::HirTypeKind::Fn {
                            effects: p_reqs, ..
                        } = &p.ty.kind
                        {
                            for r in p_reqs {
                                match &r.item {
                                    HirEffectItem::Trait { trait_id, .. } => {
                                        consumed.insert(trait_id.0);
                                    }
                                    HirEffectItem::Param(_) => forwards_residual = true,
                                }
                            }
                        }
                        if !forwards_residual {
                            continue;
                        }
                        let arg_effs = self.collect_callable_arg_effects(a);
                        for eff in arg_effs {
                            if !consumed.contains(&eff.trait_id) {
                                out.insert(eff);
                            }
                        }
                    }
                }
            }
            HirExprKind::CallEffect {
                trait_id,
                type_args,
                args,
                ..
            } => {
                for a in args {
                    out.extend(self.collect_effects_in_expr(a));
                }
                out.insert(self.effect_inst_from_hir_req(*trait_id, type_args));
            }
            HirExprKind::CallIndirect { callee, args } => {
                out.extend(self.collect_effects_in_expr(callee));
                for a in args {
                    out.extend(self.collect_effects_in_expr(a));
                }
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                out.extend(self.collect_effects_in_expr(cond));
                out.extend(self.collect_effects_in_block(then_branch));
                if let Some(els) = else_branch {
                    out.extend(self.collect_effects_in_expr(els));
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                out.extend(self.collect_effects_in_expr(scrutinee));
                for arm in arms {
                    out.extend(self.collect_effects_in_expr(&arm.body));
                }
            }
            HirExprKind::Block(b) => {
                out.extend(self.collect_effects_in_block(b));
            }
            HirExprKind::With { provisions, body } => {
                for p in provisions {
                    for arm in &p.arms {
                        out.extend(self.collect_effects_in_block(&arm.body));
                    }
                }
                let mut body_effs = self.collect_effects_in_block(body);
                body_effs.retain(|e| {
                    !provisions.iter().any(|p| {
                        if p.trait_id.0 != e.trait_id {
                            return false;
                        }
                        if p.type_args.is_empty() || e.type_args.is_empty() {
                            return true;
                        }
                        let prov_inst = self.effect_inst_from_hir_req(p.trait_id, &p.type_args);
                        prov_inst.type_args.is_empty() || prov_inst.type_args == e.type_args
                    })
                });
                out.extend(body_effs);
            }
        }
        out
    }
}

/// ブロック内で再代入（`Assign`）される局所変数をすべて収集する。
pub fn collect_mutated_locals_block(b: &HirBlock) -> HashSet<HirLocalId> {
    let mut out = HashSet::new();
    for s in &b.stmts {
        match s {
            HirStmt::Assign { target, value, .. } => {
                out.insert(*target);
                collect_mutated_locals_expr(value, &mut out);
            }
            HirStmt::Let { init, .. } | HirStmt::LetPat { init, .. } => {
                collect_mutated_locals_expr(init, &mut out);
            }
            HirStmt::While { cond, body, .. } => {
                collect_mutated_locals_expr(cond, &mut out);
                out.extend(collect_mutated_locals_block(body));
            }
            HirStmt::Return { value: Some(v), .. } => collect_mutated_locals_expr(v, &mut out),
            HirStmt::Expr(e) => collect_mutated_locals_expr(e, &mut out),
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        collect_mutated_locals_expr(t, &mut out);
    }
    out
}

pub fn collect_mutated_locals_expr(e: &HirExpr, out: &mut HashSet<HirLocalId>) {
    match &e.kind {
        HirExprKind::Unary { expr: x, .. }
        | HirExprKind::Field { base: x, .. }
        | HirExprKind::Exit(x) => collect_mutated_locals_expr(x, out),
        HirExprKind::Propagate { expr: x, err_map } => {
            collect_mutated_locals_expr(x, out);
            if let Some(m) = err_map {
                out.extend(collect_mutated_locals_block(&m.body));
            }
        }
        HirExprKind::TryBlock(b) => out.extend(collect_mutated_locals_block(b)),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_mutated_locals_expr(lhs, out);
            collect_mutated_locals_expr(rhs, out);
        }
        HirExprKind::Array(xs)
        | HirExprKind::EnumLit { fields: xs, .. }
        | HirExprKind::CallFn { args: xs, .. }
        | HirExprKind::CallBuiltin { args: xs, .. }
        | HirExprKind::CallEffect { args: xs, .. } => {
            for x in xs {
                collect_mutated_locals_expr(x, out);
            }
        }
        HirExprKind::MethodCall { receiver, args, .. } => {
            collect_mutated_locals_expr(receiver, out);
            for a in args {
                collect_mutated_locals_expr(a, out);
            }
        }
        HirExprKind::StructLit { fields, .. } => {
            for (_, f) in fields {
                collect_mutated_locals_expr(f, out);
            }
        }
        HirExprKind::CallIndirect { callee, args } => {
            collect_mutated_locals_expr(callee, out);
            for a in args {
                collect_mutated_locals_expr(a, out);
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_mutated_locals_expr(cond, out);
            out.extend(collect_mutated_locals_block(then_branch));
            if let Some(els) = else_branch {
                collect_mutated_locals_expr(els, out);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_mutated_locals_expr(scrutinee, out);
            for arm in arms {
                collect_mutated_locals_expr(&arm.body, out);
            }
        }
        HirExprKind::Block(b) => out.extend(collect_mutated_locals_block(b)),
        HirExprKind::With { provisions, body } => {
            for p in provisions {
                for arm in &p.arms {
                    out.extend(collect_mutated_locals_block(&arm.body));
                }
            }
            out.extend(collect_mutated_locals_block(body));
        }
        _ => {}
    }
}

/// 無名関数／ハンドラブロック内の自由変数（外側スコープからキャプチャすべき `HirLocalId`）を収集する。
pub fn collect_free_locals_in_block(
    b: &HirBlock,
    initially_bound: &HashSet<HirLocalId>,
) -> Vec<HirLocalId> {
    let mut bound = initially_bound.clone();
    let mut free = Vec::new();
    visit_free_block(b, &mut bound, &mut free);
    free
}

fn collect_pat_binds(
    pat: &hibana_hir::HirPat,
    bound: &mut HashSet<HirLocalId>,
    out: &mut Vec<HirLocalId>,
) {
    match &pat.kind {
        hibana_hir::HirPatKind::Bind(id, _) => {
            if bound.insert(*id) {
                out.push(*id);
            }
        }
        hibana_hir::HirPatKind::Struct { fields, .. }
        | hibana_hir::HirPatKind::Variant { fields, .. } => {
            for f in fields {
                collect_pat_binds(f, bound, out);
            }
        }
        _ => {}
    }
}

fn visit_free_block(b: &HirBlock, bound: &mut HashSet<HirLocalId>, free: &mut Vec<HirLocalId>) {
    let mut introduced = Vec::new();
    for s in &b.stmts {
        match s {
            HirStmt::Let { id, init, .. } => {
                visit_free_expr(init, bound, free);
                if bound.insert(*id) {
                    introduced.push(*id);
                }
            }
            HirStmt::LetPat { pat, init, .. } => {
                visit_free_expr(init, bound, free);
                collect_pat_binds(pat, bound, &mut introduced);
            }
            HirStmt::Assign { target, value, .. } => {
                if !bound.contains(target) && !free.contains(target) {
                    free.push(*target);
                }
                visit_free_expr(value, bound, free);
            }
            HirStmt::While { cond, body, .. } => {
                visit_free_expr(cond, bound, free);
                visit_free_block(body, bound, free);
            }
            HirStmt::Return { value: Some(v), .. } => visit_free_expr(v, bound, free),
            HirStmt::Expr(e) => visit_free_expr(e, bound, free),
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        visit_free_expr(t, bound, free);
    }
    for id in introduced {
        bound.remove(&id);
    }
}

fn visit_free_expr(e: &HirExpr, bound: &mut HashSet<HirLocalId>, free: &mut Vec<HirLocalId>) {
    match &e.kind {
        HirExprKind::Local(id) => {
            if !bound.contains(id) && !free.contains(id) {
                free.push(*id);
            }
        }
        HirExprKind::Unary { expr: x, .. }
        | HirExprKind::Field { base: x, .. }
        | HirExprKind::Exit(x) => visit_free_expr(x, bound, free),
        HirExprKind::Propagate { expr: x, err_map } => {
            visit_free_expr(x, bound, free);
            if let Some(m) = err_map {
                let mut added = None;
                if let Some((bid, _)) = m.binder
                    && bound.insert(bid)
                {
                    added = Some(bid);
                }
                visit_free_block(&m.body, bound, free);
                if let Some(bid) = added {
                    bound.remove(&bid);
                }
            }
        }
        HirExprKind::TryBlock(b) => visit_free_block(b, bound, free),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            visit_free_expr(lhs, bound, free);
            visit_free_expr(rhs, bound, free);
        }
        HirExprKind::Array(xs)
        | HirExprKind::EnumLit { fields: xs, .. }
        | HirExprKind::CallFn { args: xs, .. }
        | HirExprKind::CallBuiltin { args: xs, .. }
        | HirExprKind::CallEffect { args: xs, .. } => {
            for x in xs {
                visit_free_expr(x, bound, free);
            }
        }
        HirExprKind::MethodCall { receiver, args, .. } => {
            visit_free_expr(receiver, bound, free);
            for a in args {
                visit_free_expr(a, bound, free);
            }
        }
        HirExprKind::StructLit { fields, .. } => {
            for (_, f) in fields {
                visit_free_expr(f, bound, free);
            }
        }
        HirExprKind::CallIndirect { callee, args } => {
            visit_free_expr(callee, bound, free);
            for a in args {
                visit_free_expr(a, bound, free);
            }
        }
        HirExprKind::Lambda { params, body, .. } => {
            let mut added = Vec::new();
            for p in params {
                if bound.insert(p.id) {
                    added.push(p.id);
                }
            }
            visit_free_block(body, bound, free);
            for id in added {
                bound.remove(&id);
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            visit_free_expr(cond, bound, free);
            visit_free_block(then_branch, bound, free);
            if let Some(els) = else_branch {
                visit_free_expr(els, bound, free);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            visit_free_expr(scrutinee, bound, free);
            for arm in arms {
                let mut added = Vec::new();
                collect_pat_binds(&arm.pat, bound, &mut added);
                visit_free_expr(&arm.body, bound, free);
                for id in added {
                    bound.remove(&id);
                }
            }
        }
        HirExprKind::Block(b) => visit_free_block(b, bound, free),
        HirExprKind::With { provisions, body } => {
            for p in provisions {
                for arm in &p.arms {
                    let mut added = Vec::new();
                    for param in &arm.params {
                        if bound.insert(param.id) {
                            added.push(param.id);
                        }
                    }
                    visit_free_block(&arm.body, bound, free);
                    for id in added {
                        bound.remove(&id);
                    }
                }
            }
            visit_free_block(body, bound, free);
        }
        _ => {}
    }
}

#[allow(dead_code)]
fn _keep_fn_id(_f: HirFnId) {}
