//! ローカル無名関数（引数型省略ラムダ）に対する後続文脈からの期待関数型ヒント推論。

use crate::mono::FnChecker;
use crate::ty::{SubstEnv, Ty};
use hibana_hir::{HirExpr, HirExprKind, HirLocalId, HirStmt, TypeParamId};
use std::collections::BTreeSet;

impl<'g, 'a> FnChecker<'g, 'a> {
    /// `let f = { s -> ... }` のように引数型注釈を省略したローカル無名関数に対し、
    /// 同一ブロック後続の呼び出し／高階関数渡し／型注釈束縛から期待関数型を推論する。
    pub(crate) fn infer_local_lambda_hint(
        &mut self,
        local_id: HirLocalId,
        arity: usize,
        rest_stmts: &[HirStmt],
        tail: Option<&HirExpr>,
    ) -> Option<Ty> {
        for s in rest_stmts {
            if let Some(ty) = self.infer_lambda_hint_in_stmt(local_id, arity, s) {
                return Some(ty);
            }
        }
        if let Some(t) = tail {
            if matches!(&t.kind, HirExprKind::Local(id) if *id == local_id)
                && matches!(self.ret_ty.unrefine(), Ty::Fn { .. })
            {
                return Some(self.ret_ty.clone());
            }
            return self.infer_lambda_hint_in_expr(local_id, arity, t);
        }
        None
    }

    fn infer_lambda_hint_in_stmt(
        &mut self,
        local_id: HirLocalId,
        arity: usize,
        stmt: &HirStmt,
    ) -> Option<Ty> {
        match stmt {
            HirStmt::Let { ty, init, .. } => {
                if let Some(ann) = ty
                    && matches!(&init.kind, HirExprKind::Local(id) if *id == local_id)
                    && let Ok(resolved) = self.resolve_local_type(ann)
                {
                    return Some(resolved);
                }
                self.infer_lambda_hint_in_expr(local_id, arity, init)
            }
            HirStmt::LetPat { init, .. } | HirStmt::Assign { value: init, .. } => {
                self.infer_lambda_hint_in_expr(local_id, arity, init)
            }
            HirStmt::While { cond, body, .. } => self
                .infer_lambda_hint_in_expr(local_id, arity, cond)
                .or_else(|| {
                    self.infer_local_lambda_hint(local_id, arity, &body.stmts, body.tail.as_deref())
                }),
            HirStmt::Return { value: Some(v), .. } => {
                if matches!(&v.kind, HirExprKind::Local(id) if *id == local_id)
                    && matches!(self.ret_ty.unrefine(), Ty::Fn { .. })
                {
                    return Some(self.ret_ty.clone());
                }
                self.infer_lambda_hint_in_expr(local_id, arity, v)
            }
            HirStmt::Expr(e) => self.infer_lambda_hint_in_expr(local_id, arity, e),
            _ => None,
        }
    }

    fn infer_lambda_hint_in_expr(
        &mut self,
        local_id: HirLocalId,
        arity: usize,
        expr: &HirExpr,
    ) -> Option<Ty> {
        match &expr.kind {
            HirExprKind::CallIndirect { callee, args } => {
                if matches!(&callee.kind, HirExprKind::Local(id) if *id == local_id)
                    && args.len() == arity
                {
                    let mut p_tys = Vec::with_capacity(arity);
                    for a in args {
                        p_tys.push(self.check_expr_snapshot(a)?.deep_unrefine());
                    }
                    return Some(Ty::Fn {
                        params: p_tys,
                        ret: Box::new(Ty::Param(TypeParamId(u32::MAX))),
                        effects: BTreeSet::new(),
                        effect_params: BTreeSet::new(),
                    });
                }
                self.infer_lambda_hint_in_expr(local_id, arity, callee)
                    .or_else(|| {
                        args.iter()
                            .find_map(|a| self.infer_lambda_hint_in_expr(local_id, arity, a))
                    })
            }
            HirExprKind::CallFn {
                callee,
                type_args,
                args,
            } => {
                if let Some(arg_idx) = args
                    .iter()
                    .position(|a| matches!(&a.kind, HirExprKind::Local(id) if *id == local_id))
                    && let Some(hint) =
                        self.infer_hof_arg_hint(*callee, type_args, None, args, arg_idx)
                {
                    return Some(hint);
                }
                args.iter()
                    .find_map(|a| self.infer_lambda_hint_in_expr(local_id, arity, a))
            }
            HirExprKind::MethodCall {
                from_mod,
                receiver,
                method,
                type_args,
                args,
            } => {
                if let Some(arg_idx) = args
                    .iter()
                    .position(|a| matches!(&a.kind, HirExprKind::Local(id) if *id == local_id))
                    && let Some(recv_ty) = self.check_expr_snapshot(receiver)
                {
                    let target_fid = self.g.find_assoc_fn_id(&recv_ty, method).or_else(|| {
                        self.g
                            .visible_fns
                            .get(&(*from_mod, method.clone()))
                            .and_then(|c| if c.len() == 1 { Some(c[0]) } else { None })
                    });
                    if let Some(fid) = target_fid
                        && let Some(hint) =
                            self.infer_hof_arg_hint(fid, type_args, Some(&recv_ty), args, arg_idx)
                    {
                        return Some(hint);
                    }
                }
                self.infer_lambda_hint_in_expr(local_id, arity, receiver)
                    .or_else(|| {
                        args.iter()
                            .find_map(|a| self.infer_lambda_hint_in_expr(local_id, arity, a))
                    })
            }
            HirExprKind::StructLit {
                struct_id,
                type_args,
                fields,
            } => {
                if let Some((fname, _)) = fields
                    .iter()
                    .find(|(_, f)| matches!(&f.kind, HirExprKind::Local(id) if *id == local_id))
                {
                    let hst = self.g.structs_hir[struct_id];
                    let mut subst = SubstEnv::default();
                    if type_args.len() == hst.type_params.len() {
                        for (tp, ta) in hst.type_params.iter().zip(type_args) {
                            if let Ok(r) = self.resolve_local_type(ta) {
                                subst.types.insert(tp.id, r);
                            }
                        }
                    }
                    for (other_name, other_expr) in fields {
                        if other_name == fname {
                            continue;
                        }
                        if let Some((_, decl_hty)) =
                            hst.fields.iter().find(|(n, _)| n == other_name)
                            && let Some(oty) = self.check_expr_snapshot(other_expr)
                        {
                            let _ = self.g.match_hir_type_pattern(decl_hty, &oty, &mut subst);
                        }
                    }
                    if let Some((_, decl_hty)) = hst.fields.iter().find(|(n, _)| n == fname)
                        && let Ok(Some(hint)) =
                            self.try_partially_resolve_param_hint(decl_hty, &subst)
                    {
                        return Some(hint);
                    }
                }
                fields
                    .iter()
                    .find_map(|(_, f)| self.infer_lambda_hint_in_expr(local_id, arity, f))
            }
            HirExprKind::Unary { expr: x, .. }
            | HirExprKind::Field { base: x, .. }
            | HirExprKind::Exit(x) => self.infer_lambda_hint_in_expr(local_id, arity, x),
            HirExprKind::Propagate { expr: x, err_map } => self
                .infer_lambda_hint_in_expr(local_id, arity, x)
                .or_else(|| {
                    err_map.as_ref().and_then(|m| {
                        self.infer_local_lambda_hint(
                            local_id,
                            arity,
                            &m.body.stmts,
                            m.body.tail.as_deref(),
                        )
                    })
                }),
            HirExprKind::TryBlock(b) | HirExprKind::Block(b) => {
                self.infer_local_lambda_hint(local_id, arity, &b.stmts, b.tail.as_deref())
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index {
                base: lhs,
                index: rhs,
            } => self
                .infer_lambda_hint_in_expr(local_id, arity, lhs)
                .or_else(|| self.infer_lambda_hint_in_expr(local_id, arity, rhs)),
            HirExprKind::Array(xs)
            | HirExprKind::EnumLit { fields: xs, .. }
            | HirExprKind::CallBuiltin { args: xs, .. }
            | HirExprKind::CallEffect { args: xs, .. } => xs
                .iter()
                .find_map(|x| self.infer_lambda_hint_in_expr(local_id, arity, x)),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => self
                .infer_lambda_hint_in_expr(local_id, arity, cond)
                .or_else(|| {
                    self.infer_local_lambda_hint(
                        local_id,
                        arity,
                        &then_branch.stmts,
                        then_branch.tail.as_deref(),
                    )
                })
                .or_else(|| {
                    else_branch
                        .as_deref()
                        .and_then(|e| self.infer_lambda_hint_in_expr(local_id, arity, e))
                }),
            HirExprKind::Match { scrutinee, arms } => self
                .infer_lambda_hint_in_expr(local_id, arity, scrutinee)
                .or_else(|| {
                    arms.iter()
                        .find_map(|a| self.infer_lambda_hint_in_expr(local_id, arity, &a.body))
                }),
            HirExprKind::With { provisions, body } => self
                .infer_local_lambda_hint(local_id, arity, &body.stmts, body.tail.as_deref())
                .or_else(|| {
                    provisions.iter().find_map(|p| {
                        p.arms.iter().find_map(|arm| {
                            self.infer_local_lambda_hint(
                                local_id,
                                arity,
                                &arm.body.stmts,
                                arm.body.tail.as_deref(),
                            )
                        })
                    })
                }),
            HirExprKind::Lambda { body, .. } => {
                self.infer_local_lambda_hint(local_id, arity, &body.stmts, body.tail.as_deref())
            }
            _ => None,
        }
    }

    fn infer_hof_arg_hint(
        &mut self,
        fid: hibana_hir::HirFnId,
        explicit_targs: &[hibana_hir::HirType],
        recv_ty: Option<&Ty>,
        call_args: &[HirExpr],
        target_arg_idx: usize,
    ) -> Option<Ty> {
        let hfn = self.g.fns_hir[&fid];
        let param_offset = usize::from(recv_ty.is_some());
        if param_offset + call_args.len() != hfn.params.len() {
            return None;
        }
        let mut subst = SubstEnv::default();
        if !explicit_targs.is_empty() && explicit_targs.len() == hfn.type_params.len() {
            for (tp, ta) in hfn.type_params.iter().zip(explicit_targs) {
                if let Ok(r) = self.resolve_local_type(ta) {
                    subst.types.insert(tp.id, r);
                }
            }
        }
        if let Some(rty) = recv_ty {
            let _ = self
                .g
                .match_hir_type_pattern(&hfn.params[0].ty, rty, &mut subst)
                .ok()?;
        }
        for (j, a) in call_args.iter().enumerate() {
            if j == target_arg_idx || matches!(a.kind, HirExprKind::Lambda { .. }) {
                continue;
            }
            if let Some(aty) = self.check_expr_snapshot(a) {
                let _ = self.g.match_hir_type_pattern(
                    &hfn.params[param_offset + j].ty,
                    &aty,
                    &mut subst,
                );
            }
        }
        self.try_partially_resolve_param_hint(&hfn.params[param_offset + target_arg_idx].ty, &subst)
            .ok()
            .flatten()
    }
}
