//! ブロック・文・`if` 条件分岐の型検査と Z3 分岐事実伝播。

use crate::effects::{collect_mutated_locals_block, collect_mutated_locals_expr};
use crate::mono::{CheckedExpr, FnChecker, LocalEntry};
use crate::refine::{cast_expr_rep, expr_to_block, stmt_diverges};
use crate::smt::SymTerm;
use crate::ty::{SubstEnv, Ty, collect_type_facts, join_int_rep};
use hibana_core::{Block, Expr, ExprKind, IntRep, PhysicalRep, Stmt};
use hibana_hir::{HirBlock, HirExpr, HirExprKind, HirLocalId, HirStmt, TypeParamId};
use hibana_span::{Error, R, Span};
use std::collections::BTreeSet;

impl<'g, 'a> FnChecker<'g, 'a> {
    pub fn check_block(
        &mut self,
        block: &HirBlock,
        expected: Option<(&Ty, &PhysicalRep)>,
        span: Span,
    ) -> R<(Block, Ty, SymTerm)> {
        let saved_facts_len = self.facts.len();
        let saved_local_keys: Vec<_> = self.locals.keys().copied().collect();
        let mut core_stmts = Vec::with_capacity(block.stmts.len());
        let mut diverged = false;

        for (idx, s) in block.stmts.iter().enumerate() {
            self.check_stmt_into(
                s,
                &block.stmts[idx + 1..],
                block.tail.as_deref(),
                &mut core_stmts,
            )?;
            if core_stmts.last().is_some_and(stmt_diverges) {
                diverged = true;
            }
        }

        let (tail_core, ty, sym, rep) = if let Some(tail_expr) = &block.tail {
            let checked = self.check_expr(tail_expr, expected.map(|(t, _)| t))?;
            if let Some((exp_ty, exp_rep)) = expected {
                let sym = checked.sym.clone();
                let coerced = self.coerce_to(checked, exp_ty, exp_rep, tail_expr.span)?;
                (
                    Some(Box::new(coerced)),
                    exp_ty.clone(),
                    sym,
                    exp_rep.clone(),
                )
            } else {
                let r = checked.core.rep.clone();
                (Some(Box::new(checked.core)), checked.ty, checked.sym, r)
            }
        } else if diverged {
            let rep = expected
                .map(|(_, r)| r.clone())
                .unwrap_or(PhysicalRep::Never);
            let ty = expected.map(|(t, _)| t.clone()).unwrap_or(Ty::Never);
            (None, ty, SymTerm::Bool(false), rep)
        } else {
            if let Some((exp_ty, _)) = expected
                && *exp_ty.unrefine() != Ty::Unit
            {
                self.g
                    .verify_subtype(&self.facts, &Ty::Unit, &SymTerm::Int(0), exp_ty, span)?;
            }
            (None, Ty::Unit, SymTerm::Int(0), PhysicalRep::Unit)
        };

        self.facts.truncate(saved_facts_len);
        self.locals.retain(|k, _| saved_local_keys.contains(k));
        Ok((
            Block {
                stmts: core_stmts,
                tail: tail_core,
                rep,
            },
            ty,
            sym,
        ))
    }

    fn check_stmt_into(
        &mut self,
        stmt: &HirStmt,
        rest_stmts: &[HirStmt],
        block_tail: Option<&HirExpr>,
        out: &mut Vec<Stmt>,
    ) -> R<()> {
        match stmt {
            HirStmt::Let {
                id,
                name,
                mutable,
                ty: ann_ty,
                init,
                span,
            } => {
                let explicit_ty = match ann_ty {
                    Some(t) => Some(self.resolve_local_type(t)?),
                    None => None,
                };
                let inferred_lambda_hint = if explicit_ty.is_none()
                    && let HirExprKind::Lambda { params, .. } = &init.kind
                    && params.iter().any(|p| p.ty.is_none())
                {
                    self.infer_local_lambda_hint(*id, params.len(), rest_stmts, block_tail)
                } else {
                    None
                };
                let init_hint = explicit_ty.as_ref().or(inferred_lambda_hint.as_ref());
                let init_checked = self.check_expr(init, init_hint)?;
                let (var_ty, var_rep, init_core, var_sym) = if let Some(ety) = explicit_ty {
                    let erep = self.g.physical_rep_of_ty(&ety, &self.facts)?;
                    let init_sym = init_checked.sym.clone();
                    let coerced = self.coerce_to(init_checked, &ety, &erep, *span)?;
                    let st = if matches!(ety.unrefine(), Ty::Struct(..)) {
                        collect_type_facts(&ety, &init_sym, &mut self.facts);
                        init_sym
                    } else {
                        let sv = self.g.fresh_sym_var();
                        let st = if *ety.unrefine() == Ty::Float {
                            SymTerm::FloatVar(sv)
                        } else {
                            SymTerm::Var(sv)
                        };
                        collect_type_facts(&ety, &st, &mut self.facts);
                        self.bind_value_equality_fact(&ety, &st, &init_sym);
                        st
                    };
                    (ety, erep, coerced, st)
                } else {
                    let is_mutated = *mutable && self.mutated_in_fn.contains(id);
                    let base_ty = if is_mutated {
                        init_checked.ty.unrefine().clone()
                    } else {
                        init_checked.ty.clone()
                    };
                    let rep = if is_mutated && matches!(base_ty.unrefine(), Ty::Int) {
                        PhysicalRep::Int(IntRep::Int64)
                    } else {
                        init_checked.core.rep.clone()
                    };
                    let init_sym = init_checked.sym;
                    let coerced = cast_expr_rep(init_checked.core, &rep, *span);
                    let st = if !is_mutated && matches!(base_ty.unrefine(), Ty::Struct(..)) {
                        collect_type_facts(&base_ty, &init_sym, &mut self.facts);
                        init_sym
                    } else {
                        let sv = self.g.fresh_sym_var();
                        let st = if *base_ty.unrefine() == Ty::Float {
                            SymTerm::FloatVar(sv)
                        } else {
                            SymTerm::Var(sv)
                        };
                        collect_type_facts(&base_ty, &st, &mut self.facts);
                        self.bind_value_equality_fact(&base_ty, &st, &init_sym);
                        st
                    };
                    (base_ty, rep, coerced, st)
                };

                let core_id = self.g.fresh_core_local();
                self.locals.insert(
                    *id,
                    LocalEntry {
                        core_id,
                        name: name.clone(),
                        mutable: *mutable,
                        ty: var_ty,
                        rep: var_rep.clone(),
                        sym: var_sym,
                    },
                );
                out.push(Stmt::Let {
                    id: core_id,
                    name: name.clone(),
                    mutable: *mutable,
                    rep: var_rep,
                    init: init_core,
                    span: *span,
                });
            }
            HirStmt::LetPat { pat, init, span } => {
                let init_checked = self.check_expr(init, None)?;
                self.lower_let_pat(pat, init_checked, *span, out)?;
            }
            HirStmt::Assign {
                target,
                name,
                value,
                span,
            } => {
                if self.outer_mutable_locals.contains(target) {
                    return self.g.err(
                        format!(
                            "無名関数（クロージャ）内から外側の let mut 変数 {name} は書き換えられません（共有状態の更新には Ref::new(...) と .get() / .set() を使ってください）"
                        ),
                        *span,
                    );
                }
                let entry = self
                    .locals
                    .get(target)
                    .cloned()
                    .ok_or_else(|| Error::new("未定義の変数への代入").at(*span))?;
                let val_checked = self.check_expr(value, Some(&entry.ty))?;
                let val_sym = val_checked.sym.clone();
                let coerced = self.coerce_to(val_checked, &entry.ty, &entry.rep, *span)?;
                let new_sv = self.g.fresh_sym_var();
                let new_st = if *entry.ty.unrefine() == Ty::Float {
                    SymTerm::FloatVar(new_sv)
                } else {
                    SymTerm::Var(new_sv)
                };
                collect_type_facts(&entry.ty, &new_st, &mut self.facts);
                self.bind_value_equality_fact(&entry.ty, &new_st, &val_sym);
                if let Some(slot) = self.locals.get_mut(target) {
                    slot.sym = new_st;
                }
                out.push(Stmt::Assign {
                    target: entry.core_id,
                    value: coerced,
                    span: *span,
                });
            }
            HirStmt::While { cond, body, span } => {
                let mut mutated = collect_mutated_locals_block(body);
                collect_mutated_locals_expr(cond, &mut mutated);
                for mid in &mutated {
                    if let Some(slot) = self.locals.get_mut(mid) {
                        let fresh_sv = self.g.fresh_sym_var();
                        let fresh_st = if *slot.ty.unrefine() == Ty::Float {
                            SymTerm::FloatVar(fresh_sv)
                        } else {
                            SymTerm::Var(fresh_sv)
                        };
                        let ty_clone = slot.ty.clone();
                        slot.sym = fresh_st.clone();
                        collect_type_facts(&ty_clone, &fresh_st, &mut self.facts);
                    }
                }

                let cond_checked = self.check_expr(cond, Some(&Ty::Bool))?;
                let cond_sym = cond_checked.sym.clone();
                let cond_core =
                    self.coerce_to(cond_checked, &Ty::Bool, &PhysicalRep::Bool, cond.span)?;

                let saved_facts_len = self.facts.len();
                self.facts.push(cond_sym);
                self.loop_depth += 1;
                let (body_core, _, _) = self.check_block(body, None, body.span)?;
                self.loop_depth -= 1;
                self.facts.truncate(saved_facts_len);

                for mid in &mutated {
                    if let Some(slot) = self.locals.get_mut(mid) {
                        let fresh_sv = self.g.fresh_sym_var();
                        let fresh_st = SymTerm::Var(fresh_sv);
                        let ty_clone = slot.ty.clone();
                        slot.sym = fresh_st.clone();
                        collect_type_facts(&ty_clone, &fresh_st, &mut self.facts);
                    }
                }

                out.push(Stmt::While {
                    cond: cond_core,
                    body: body_core,
                    span: *span,
                });
            }
            HirStmt::Break { span } => {
                if self.loop_depth == 0 {
                    return self.g.err("break はループの中でだけ使えます", *span);
                }
                out.push(Stmt::Break { span: *span });
            }
            HirStmt::Continue { span } => {
                if self.loop_depth == 0 {
                    return self.g.err("continue はループの中でだけ使えます", *span);
                }
                out.push(Stmt::Continue { span: *span });
            }
            HirStmt::Return { value, span } => {
                if self.exit_target.is_some() {
                    return self.g.err(
                        "with で提供する無名関数の中では return の代わりに値を返すか exit を使ってください",
                        *span,
                    );
                }
                let ret_ty = self.ret_ty.clone();
                let ret_rep = self.ret_rep.clone();
                match value {
                    Some(v) => {
                        let checked = self.check_expr(v, Some(&ret_ty))?;
                        let coerced = self.coerce_to(checked, &ret_ty, &ret_rep, *span)?;
                        out.push(Stmt::Return {
                            value: Some(coerced),
                            span: *span,
                        });
                    }
                    None => {
                        self.g.verify_subtype(
                            &self.facts,
                            &Ty::Unit,
                            &SymTerm::Int(0),
                            &ret_ty,
                            *span,
                        )?;
                        out.push(Stmt::Return {
                            value: None,
                            span: *span,
                        });
                    }
                }
            }
            HirStmt::Expr(e) => {
                let checked = self.check_expr(e, None)?;
                out.push(Stmt::Expr(checked.core));
            }
        }
        Ok(())
    }

    pub(crate) fn check_if_expr(
        &mut self,
        cond: &HirExpr,
        then_branch: &HirBlock,
        else_branch: Option<&HirExpr>,
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let c_cond = self.check_expr(cond, Some(&Ty::Bool))?;
        let cond_sym = c_cond.sym.clone();
        let cond_core = self.coerce_to(c_cond, &Ty::Bool, &PhysicalRep::Bool, cond.span)?;

        let exp_pair = match expected {
            Some(t) => Some((t, self.g.physical_rep_of_ty(t, &self.facts)?)),
            None => None,
        };
        let exp_ref = exp_pair.as_ref().map(|(t, r)| (*t, r));

        let saved_len = self.facts.len();
        let saved_syms = self.local_sym_env();
        self.facts.push(cond_sym.clone());
        let (mut then_blk, then_ty, _) =
            self.check_block(then_branch, exp_ref, then_branch.span)?;
        let then_syms = self.local_sym_env();
        self.restore_local_syms(&saved_syms);
        self.facts.truncate(saved_len);

        if let Some(els_expr) = else_branch {
            self.facts.push(SymTerm::not(cond_sym));
            let els_hint = expected.or({
                if then_ty != Ty::Never {
                    Some(&then_ty)
                } else {
                    None
                }
            });
            let els_checked = self.check_expr(els_expr, els_hint)?;
            let els_syms = self.local_sym_env();
            self.restore_local_syms(&saved_syms);
            self.facts.truncate(saved_len);

            let (join_ty, join_rep) = if let Some((et, er)) = exp_pair {
                (et.clone(), er)
            } else {
                self.join_branch_types(
                    &then_ty,
                    &then_blk.rep,
                    &els_checked.ty,
                    &els_checked.core.rep,
                    span,
                )?
            };

            then_blk = self
                .g
                .coerce_block_rep(then_blk, &join_rep, then_branch.span);
            let els_core = if let Some(et) = expected {
                self.coerce_to(els_checked, et, &join_rep, els_expr.span)?
            } else {
                self.g
                    .coerce_expr_rep(els_checked.core, &join_rep, els_expr.span)
            };
            let els_blk = expr_to_block(els_core, join_rep.clone());
            self.invalidate_mutated_branch_locals(&saved_syms, &then_syms, Some(&els_syms));
            let res_sym = self.g.fresh_opaque();
            collect_type_facts(&join_ty, &res_sym, &mut self.facts);
            Ok(CheckedExpr {
                core: Expr::new(
                    ExprKind::If {
                        cond: Box::new(cond_core),
                        then_branch: then_blk,
                        else_branch: Some(els_blk),
                    },
                    join_rep,
                    span,
                ),
                ty: join_ty,
                sym: res_sym,
            })
        } else {
            if let Some(et) = expected
                && *et.unrefine() != Ty::Unit
            {
                return self.g.err("else の無い if 式は値を返せません", span);
            }
            if then_blk.rep == PhysicalRep::Never {
                // `then` 分岐が必ず脱出する（`return` / `break` / `continue` / `panic`）なら、後続コードは `else` 側（`!cond`）でのみ到達する！
                self.facts.push(SymTerm::not(cond_sym));
                return Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::If {
                            cond: Box::new(cond_core),
                            then_branch: then_blk,
                            else_branch: None,
                        },
                        PhysicalRep::Unit,
                        span,
                    ),
                    ty: Ty::Unit,
                    sym: SymTerm::Int(0),
                });
            }
            self.invalidate_mutated_branch_locals(&saved_syms, &then_syms, None);
            // `unless false { 'v' }` のように `else` なしで `then` が `unit` 以外の値を返す式でも、文または `put(...)` 引数では `unit` として扱う（v0.1 template.hb 準拠: then の末尾値は評価して捨てる）
            if *then_ty.unrefine() != Ty::Unit
                && let Some(tail_e) = then_blk.tail.take()
            {
                then_blk.stmts.push(Stmt::Expr(*tail_e));
                then_blk.rep = PhysicalRep::Unit;
            }
            Ok(CheckedExpr {
                core: Expr::new(
                    ExprKind::If {
                        cond: Box::new(cond_core),
                        then_branch: then_blk,
                        else_branch: None,
                    },
                    PhysicalRep::Unit,
                    span,
                ),
                ty: Ty::Unit,
                sym: SymTerm::Int(0),
            })
        }
    }

    fn restore_local_syms(
        &mut self,
        saved: &std::collections::HashMap<hibana_hir::HirLocalId, SymTerm>,
    ) {
        for (lid, sym) in saved {
            if let Some(slot) = self.locals.get_mut(lid) {
                slot.sym = sym.clone();
            }
        }
    }

    fn invalidate_mutated_branch_locals(
        &mut self,
        saved: &std::collections::HashMap<hibana_hir::HirLocalId, SymTerm>,
        then_syms: &std::collections::HashMap<hibana_hir::HirLocalId, SymTerm>,
        els_syms: Option<&std::collections::HashMap<hibana_hir::HirLocalId, SymTerm>>,
    ) {
        let mut changed = Vec::new();
        for (lid, orig) in saved {
            let t_diff = then_syms.get(lid).is_some_and(|s| s != orig);
            let e_diff = els_syms.and_then(|m| m.get(lid)).is_some_and(|s| s != orig);
            if t_diff || e_diff {
                changed.push(*lid);
            }
        }
        for lid in changed {
            if let Some(slot) = self.locals.get_mut(&lid) {
                let fresh_sv = self.g.fresh_sym_var();
                let fresh_st = if *slot.ty.unrefine() == Ty::Float {
                    SymTerm::FloatVar(fresh_sv)
                } else {
                    SymTerm::Var(fresh_sv)
                };
                let ty_clone = slot.ty.clone();
                slot.sym = fresh_st.clone();
                collect_type_facts(&ty_clone, &fresh_st, &mut self.facts);
            }
        }
    }

    fn join_branch_types(
        &self,
        t1: &Ty,
        r1: &PhysicalRep,
        t2: &Ty,
        r2: &PhysicalRep,
        span: Span,
    ) -> R<(Ty, PhysicalRep)> {
        if *t1 == Ty::Never {
            return Ok((t2.clone(), r2.clone()));
        }
        if *t2 == Ty::Never {
            return Ok((t1.clone(), r1.clone()));
        }
        self.g
            .verify_base_compatible(t1.unrefine(), t2.unrefine(), span)?;
        let base_ty = t1.unrefine().clone();
        let rep = match (r1, r2) {
            (PhysicalRep::Int(a), PhysicalRep::Int(b)) => PhysicalRep::Int(join_int_rep(*a, *b)),
            _ => r1.clone(),
        };
        Ok((base_ty, rep))
    }

    /// 副作用・単相化ワークリストを完全にロールバックして式の型のみを投機的に推論する。
    pub(crate) fn check_expr_snapshot(&mut self, expr: &HirExpr) -> Option<Ty> {
        let saved_facts_len = self.facts.len();
        let saved_recorded_len = self.recorded_fails.len();
        let saved_sym = self.g.next_sym;
        let saved_opaque = self.g.next_opaque;
        let saved_core_local = self.g.next_core_local;
        let saved_handler = self.g.next_handler_id;
        let saved_fn_id = self.g.next_fn_id;
        let saved_worklist_len = self.g.worklist.len();
        let saved_structs_len = self.g.core_structs.len();
        let saved_enums_len = self.g.core_enums.len();
        let saved_externs_len = self.g.core_externs.len();
        let saved_fns_len = self.g.core_functions.len();
        let saved_mono_structs = self.g.mono_structs.clone();
        let saved_struct_infos = self.g.mono_struct_infos.clone();
        let saved_mono_enums = self.g.mono_enums.clone();
        let saved_enum_infos = self.g.mono_enum_infos.clone();
        let saved_mono_fns = self.g.mono_fns.clone();
        let saved_mono_impl = self.g.mono_impl_methods.clone();
        let saved_mono_default = self.g.mono_default_methods.clone();
        let saved_extern_map = self.g.extern_map.clone();
        let saved_coerce = self.g.coerce_helpers.clone();
        let saved_json_enc = self.g.json_encoders.clone();
        let saved_json_dec = self.g.json_decoders.clone();

        let out = self.check_expr(expr, None).map(|c| c.ty).ok();

        self.facts.truncate(saved_facts_len);
        self.recorded_fails.truncate(saved_recorded_len);
        self.g.next_sym = saved_sym;
        self.g.next_opaque = saved_opaque;
        self.g.next_core_local = saved_core_local;
        self.g.next_handler_id = saved_handler;
        self.g.next_fn_id = saved_fn_id;
        self.g.worklist.truncate(saved_worklist_len);
        self.g.core_structs.truncate(saved_structs_len);
        self.g.core_enums.truncate(saved_enums_len);
        self.g.core_externs.truncate(saved_externs_len);
        self.g.core_functions.truncate(saved_fns_len);
        self.g.mono_structs = saved_mono_structs;
        self.g.mono_struct_infos = saved_struct_infos;
        self.g.mono_enums = saved_mono_enums;
        self.g.mono_enum_infos = saved_enum_infos;
        self.g.mono_fns = saved_mono_fns;
        self.g.mono_impl_methods = saved_mono_impl;
        self.g.mono_default_methods = saved_mono_default;
        self.g.extern_map = saved_extern_map;
        self.g.coerce_helpers = saved_coerce;
        self.g.json_encoders = saved_json_enc;
        self.g.json_decoders = saved_json_dec;

        out.or_else(|| {
            if let HirExprKind::Index { base, .. } = &expr.kind
                && let Some(Ty::Vec(elem)) =
                    self.check_expr_snapshot(base).map(|t| t.unrefine().clone())
            {
                Some(elem.deep_unrefine())
            } else {
                None
            }
        })
    }

    /// `let f = { s -> ... }` のように引数型注釈を省略したローカル無名関数に対し、
    /// 同一ブロック後続の呼び出し／高階関数渡し／型注釈束縛から期待関数型を推論する。
    fn infer_local_lambda_hint(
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
