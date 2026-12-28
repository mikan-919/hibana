//! ブロック・文・`if` 条件分岐の型検査と Z3 分岐事実伝播。

use crate::effects::{collect_mutated_locals_block, collect_mutated_locals_expr};
use crate::mono::{CheckedExpr, FnChecker, LocalEntry};
use crate::refine::{cast_expr_rep, expr_to_block, stmt_diverges};
use crate::smt::SymTerm;
use crate::ty::{Ty, collect_type_facts, join_int_rep};
use hibana_core::{Block, CmpOp, Expr, ExprKind, IntRep, PhysicalRep, Stmt};
use hibana_hir::{HirBlock, HirExpr, HirExprKind, HirLocalId, HirStmt};
use hibana_span::{Error, R, Span};
use std::collections::HashMap;
use std::rc::Rc;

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
                    let st = if matches!(ety.unrefine(), Ty::Struct(..) | Ty::Enum(..)) {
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
                    let st = if !is_mutated
                        && matches!(base_ty.unrefine(), Ty::Struct(..) | Ty::Enum(..))
                    {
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
                let pre_syms = self.local_sym_env();
                let pre_tys: HashMap<HirLocalId, Ty> = self
                    .locals
                    .iter()
                    .map(|(k, v)| (*k, v.ty.clone()))
                    .collect();
                let mut mutated = collect_mutated_locals_block(body);
                collect_mutated_locals_expr(cond, &mut mutated);
                let mut iter_syms: HashMap<HirLocalId, SymTerm> = HashMap::new();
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
                        iter_syms.insert(*mid, fresh_st.clone());
                        collect_type_facts(&ty_clone, &fresh_st, &mut self.facts);
                    }
                }

                let iter_invs = crate::stmt_loop::infer_intra_loop_invariants(
                    cond, body, &mutated, &pre_tys, &pre_syms, &iter_syms,
                );

                let cond_checked = self.check_expr(cond, Some(&Ty::Bool))?;
                let cond_sym = cond_checked.sym.clone();
                let cond_core =
                    self.coerce_to(cond_checked, &Ty::Bool, &PhysicalRep::Bool, cond.span)?;

                let saved_facts_len = self.facts.len();
                self.facts.push(cond_sym);
                self.facts.extend(iter_invs);
                self.loop_depth += 1;
                let (body_core, _, _) = self.check_block(body, None, body.span)?;
                self.loop_depth -= 1;
                self.facts.truncate(saved_facts_len);

                let mut post_syms: HashMap<HirLocalId, SymTerm> = HashMap::new();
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
                        post_syms.insert(*mid, fresh_st.clone());
                        collect_type_facts(&ty_clone, &fresh_st, &mut self.facts);
                    }
                }
                let post_invs = crate::stmt_loop::infer_post_loop_vec_len_facts(
                    self.g, cond, body, &mutated, &pre_tys, &pre_syms, &post_syms,
                );
                self.facts.extend(post_invs);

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

            let els_core = if let Some(et) = expected {
                self.coerce_to(els_checked, et, &join_rep, els_expr.span)?
            } else {
                self.g
                    .coerce_expr_rep(els_checked.core, &join_rep, els_expr.span)
            };
            self.restore_local_syms(&saved_syms);
            self.facts.truncate(saved_len);

            then_blk = self
                .g
                .coerce_block_rep(then_blk, &join_rep, then_branch.span);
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

    pub fn bind_value_equality_fact(&mut self, ty: &Ty, var_sym: &SymTerm, val_sym: &SymTerm) {
        match ty.unrefine() {
            Ty::Int | Ty::Float | Ty::Bool => {
                self.facts
                    .push(SymTerm::cmp(CmpOp::Eq, var_sym.clone(), val_sym.clone()));
            }
            Ty::Str => {
                if matches!(val_sym, SymTerm::Str(_)) {
                    self.facts
                        .push(SymTerm::cmp(CmpOp::Eq, var_sym.clone(), val_sym.clone()));
                }
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(var_sym.clone())),
                    SymTerm::Len(Rc::new(val_sym.clone())),
                ));
            }
            Ty::Vec(_) => {
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(var_sym.clone())),
                    SymTerm::Len(Rc::new(val_sym.clone())),
                ));
            }
            Ty::Struct(sid, _) if self.g.is_len_collection_struct(*sid) => {
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(var_sym.clone())),
                    SymTerm::Len(Rc::new(val_sym.clone())),
                ));
            }
            Ty::Enum(..) => {
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::VariantTag(Rc::new(var_sym.clone())),
                    SymTerm::VariantTag(Rc::new(val_sym.clone())),
                ));
            }
            _ => {}
        }
    }
}
