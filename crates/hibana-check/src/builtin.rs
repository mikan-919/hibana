//! 純粋構造プリミティブ（`len`, `push`, `set_at`, `to_string`, `panic`, `Ref`, `Async`, `parallel`）の型検査。

use crate::mono::{CheckedExpr, FnChecker};
use crate::refine::cast_expr_rep;
use crate::smt::SymTerm;
use crate::ty::{EffectInst, Ty, collect_type_facts};
use hibana_core::{CmpOp, Expr, ExprKind, IntRep, PhysicalRep};
use hibana_hir::{BUILTIN_ASYNC_TRAIT, BuiltinCall, HirExpr};
use hibana_span::{R, Span};
use std::rc::Rc;

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_builtin(
        &mut self,
        builtin: &BuiltinCall,
        args: &[HirExpr],
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        match builtin {
            BuiltinCall::ToString => {
                if args.len() != 1 {
                    return self.g.err("to_string の引数は 1 個です", span);
                }
                let ca = self.check_expr(&args[0], None)?;
                let is_builtin_shown = match ca.ty.unrefine() {
                    Ty::Int
                    | Ty::Float
                    | Ty::Bool
                    | Ty::Str
                    | Ty::Unit
                    | Ty::Vec(_)
                    | Ty::Ref(_) => true,
                    Ty::Enum(eid, _) => {
                        *eid == self.g.hir.option_enum || *eid == self.g.hir.result_enum
                    }
                    _ => false,
                };
                if !is_builtin_shown
                    && let Some(disp_tid) = self.g.hir.display_trait
                    && self.g.satisfies_trait_bound(&ca.ty, disp_tid, &[])?
                    && let Some(sig) =
                        self.g
                            .resolve_method_call(&ca.ty, "to_string", Some(&Ty::Str), span)?
                {
                    let arg0 = self
                        .g
                        .coerce_expr_rep(ca.core, &sig.param_reps[0], args[0].span);
                    return Ok(CheckedExpr {
                        core: Expr::new(
                            ExprKind::CallDirect {
                                callee: sig.core_id,
                                args: vec![arg0],
                            },
                            PhysicalRep::Str,
                            span,
                        ),
                        ty: Ty::Str,
                        sym: self.g.fresh_opaque(),
                    });
                }
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::ToString(Box::new(ca.core)),
                        PhysicalRep::Str,
                        span,
                    ),
                    ty: Ty::Str,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::Len => {
                if args.len() != 1 {
                    return self.g.err("len の引数は 1 個です", span);
                }
                let ca = self.check_expr(&args[0], None)?;
                let ca_sym = ca.sym.clone();
                let len_sym = SymTerm::Len(Rc::new(ca_sym.clone()));
                self.facts
                    .push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), len_sym.clone()));
                let len_rep = match expected {
                    Some(et) if *et.unrefine() == Ty::Int => self
                        .g
                        .physical_rep_of_ty(et, &self.facts)?
                        .as_int()
                        .unwrap_or(IntRep::Int53),
                    _ => IntRep::Int53,
                };
                let kind = match ca.ty.unrefine().clone() {
                    Ty::Vec(_) => ExprKind::VecLen(Box::new(ca.core)),
                    Ty::Str => ExprKind::StrLen(Box::new(ca.core)),
                    Ty::Struct(sid, targs) if self.g.is_len_collection_struct(sid) => {
                        let mono_st = self.g.ensure_mono_struct(sid, &targs)?;
                        let (ref bf, _, ref vec_rep) = mono_st.fields[0];
                        let fsym = SymTerm::Field(Rc::new(ca_sym), bf.clone());
                        self.facts.push(SymTerm::cmp(
                            CmpOp::Eq,
                            len_sym.clone(),
                            SymTerm::Len(Rc::new(fsym)),
                        ));
                        ExprKind::VecLen(Box::new(Expr::new(
                            ExprKind::FieldGet {
                                base: Box::new(ca.core),
                                struct_id: mono_st.core_id,
                                field_index: 0,
                            },
                            vec_rep.clone(),
                            span,
                        )))
                    }
                    _ => {
                        return self.g.err(
                            "len は Vec<T>, String, Set<T>, Map<K, V> にのみ使えます",
                            span,
                        );
                    }
                };
                let b = self.g.fresh_sym_var();
                let ty = Ty::Refine {
                    base: Box::new(Ty::Int),
                    binder: b,
                    pred: SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), SymTerm::Var(b)),
                };
                Ok(CheckedExpr {
                    core: Expr::new(kind, PhysicalRep::Int(len_rep), span),
                    ty,
                    sym: len_sym,
                })
            }
            BuiltinCall::Push => {
                if args.len() != 2 {
                    return self.g.err("push の引数は 2 個です", span);
                }
                let cv = self.check_expr(&args[0], None)?;
                let Ty::Vec(elem_ty) = cv.ty.unrefine().clone() else {
                    return self
                        .g
                        .err("push の第1引数は Vec<T> が必要です", args[0].span);
                };
                let PhysicalRep::Vec(elem_rep) = cv.core.rep.clone() else {
                    return self.g.err("内部エラー: Vec の物理表現が不正", span);
                };
                let ce = self.check_expr(&args[1], Some(&elem_ty))?;
                let elem_core = self.coerce_to(ce, &elem_ty, &elem_rep, args[1].span)?;
                let res_sym = self.g.fresh_opaque();
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(res_sym.clone())),
                    SymTerm::add(SymTerm::Len(Rc::new(cv.sym)), SymTerm::Int(1)),
                ));
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::VecPush {
                            vec: Box::new(cv.core),
                            elem: Box::new(elem_core),
                        },
                        PhysicalRep::Vec(elem_rep),
                        span,
                    ),
                    ty: Ty::Vec(elem_ty),
                    sym: res_sym,
                })
            }
            BuiltinCall::SetAt => {
                if args.len() != 3 {
                    return self.g.err("set_at の引数は 3 個です", span);
                }
                let cv = self.check_expr(&args[0], None)?;
                let Ty::Vec(elem_ty) = cv.ty.unrefine().clone() else {
                    return self
                        .g
                        .err("set_at の第1引数は Vec<T> が必要です", args[0].span);
                };
                let PhysicalRep::Vec(elem_rep) = cv.core.rep.clone() else {
                    return self.g.err("内部エラー: Vec の物理表現が不正", span);
                };
                let ci = self.check_expr(&args[1], None)?;
                if *ci.ty.unrefine() != Ty::Int {
                    return self.g.err("set_at の添字には int が必要です", args[1].span);
                }
                let bounds = SymTerm::and(
                    SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), ci.sym.clone()),
                    SymTerm::cmp(
                        CmpOp::Lt,
                        ci.sym.clone(),
                        SymTerm::Len(Rc::new(cv.sym.clone())),
                    ),
                );
                if !self.g.prover.prove(&self.facts, &bounds) {
                    return self
                        .g
                        .err("配列の添字が範囲内であることを証明できません", args[1].span);
                }
                let ce = self.check_expr(&args[2], Some(&elem_ty))?;
                let elem_core = self.coerce_to(ce, &elem_ty, &elem_rep, args[2].span)?;
                let res_sym = self.g.fresh_opaque();
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(res_sym.clone())),
                    SymTerm::Len(Rc::new(cv.sym)),
                ));
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::VecSet {
                            vec: Box::new(cv.core),
                            index: Box::new(ci.core),
                            elem: Box::new(elem_core),
                            proven_in_bounds: true,
                        },
                        PhysicalRep::Vec(elem_rep),
                        span,
                    ),
                    ty: Ty::Vec(elem_ty),
                    sym: res_sym,
                })
            }
            BuiltinCall::Panic => {
                if args.len() != 1 {
                    return self.g.err("panic の引数は 1 個です", span);
                }
                let cm = self.check_expr(&args[0], Some(&Ty::Str))?;
                let msg_core = self.coerce_to(cm, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::Panic(Box::new(msg_core)),
                        PhysicalRep::Never,
                        span,
                    ),
                    ty: Ty::Never,
                    sym: SymTerm::Bool(false),
                })
            }
            BuiltinCall::VerifyAssume => {
                if args.len() != 1 {
                    return self.g.err("assume の引数は 1 個です", span);
                }
                let cc = self.check_expr(&args[0], Some(&Ty::Bool))?;
                let cond_sym = cc.sym.clone();
                let _ = self.coerce_to(cc, &Ty::Bool, &PhysicalRep::Bool, args[0].span)?;
                self.facts.push(cond_sym);
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::Lit(hibana_core::Lit::Unit),
                        PhysicalRep::Unit,
                        span,
                    ),
                    ty: Ty::Unit,
                    sym: SymTerm::Int(0),
                })
            }
            BuiltinCall::VerifyAssert => {
                if args.len() != 1 {
                    return self.g.err("assert の引数は 1 個です", span);
                }
                let cc = self.check_expr(&args[0], Some(&Ty::Bool))?;
                let _ = self.coerce_to(cc, &Ty::Bool, &PhysicalRep::Bool, args[0].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::Lit(hibana_core::Lit::Unit),
                        PhysicalRep::Unit,
                        span,
                    ),
                    ty: Ty::Unit,
                    sym: SymTerm::Int(0),
                })
            }
            BuiltinCall::Refine(target_hty) => {
                self.check_runtime_refine(target_hty, &args[0], span)
            }
            BuiltinCall::JsonToValue(target_hty) => {
                self.check_json_to_value(target_hty, &args[0], span)
            }
            BuiltinCall::JsonFromValue(target_hty) => {
                self.check_json_from_value(target_hty, &args[0], span)
            }
            BuiltinCall::JsonSchema(target_hty) => self.check_json_schema(target_hty, span),
            BuiltinCall::RefNew => {
                if args.len() != 1 {
                    return self.g.err("Ref::new の引数は 1 個です", span);
                }
                let exp_inner = match expected.map(Ty::unrefine) {
                    Some(Ty::Ref(inner)) => Some(inner.as_ref()),
                    _ => None,
                };
                let cv = self.check_expr(&args[0], exp_inner)?;
                let (inner_ty, inner_rep, init_core) = if let Some(et) = exp_inner {
                    let erep = self.g.physical_rep_of_ty(et, &self.facts)?;
                    let c = self.coerce_to(cv, et, &erep, args[0].span)?;
                    (et.clone(), erep, c)
                } else {
                    let base = cv.ty.unrefine().clone();
                    let rep = self.g.physical_rep_of_ty(&base, &self.facts)?;
                    let c = cast_expr_rep(cv.core, &rep, args[0].span);
                    (base, rep, c)
                };
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::RefNew(Box::new(init_core)),
                        PhysicalRep::Ref(Box::new(inner_rep)),
                        span,
                    ),
                    ty: Ty::Ref(Box::new(inner_ty)),
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::RefRead => {
                if args.len() != 1 {
                    return self.g.err("Ref::get の引数は 1 個です", span);
                }
                let cr = self.check_expr(&args[0], None)?;
                let Ty::Ref(inner_ty) = cr.ty.unrefine().clone() else {
                    return self
                        .g
                        .err("Ref::get の引数は Ref<T> が必要です", args[0].span);
                };
                let PhysicalRep::Ref(inner_rep) = cr.core.rep.clone() else {
                    return self.g.err("内部エラー: Ref の物理表現が不正", span);
                };
                let sym = self.g.fresh_opaque();
                collect_type_facts(&inner_ty, &sym, &mut self.facts);
                Ok(CheckedExpr {
                    core: Expr::new(ExprKind::RefGet(Box::new(cr.core)), *inner_rep, span),
                    ty: *inner_ty,
                    sym,
                })
            }
            BuiltinCall::RefWrite => {
                if args.len() != 2 {
                    return self.g.err("Ref::set の引数は 2 個です", span);
                }
                let cr = self.check_expr(&args[0], None)?;
                let Ty::Ref(inner_ty) = cr.ty.unrefine().clone() else {
                    return self
                        .g
                        .err("Ref::set の第1引数は Ref<T> が必要です", args[0].span);
                };
                let PhysicalRep::Ref(inner_rep) = cr.core.rep.clone() else {
                    return self.g.err("内部エラー: Ref の物理表現が不正", span);
                };
                let cv = self.check_expr(&args[1], Some(&inner_ty))?;
                let val_core = self.coerce_to(cv, &inner_ty, &inner_rep, args[1].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::RefSet {
                            cell: Box::new(cr.core),
                            value: Box::new(val_core),
                        },
                        PhysicalRep::Unit,
                        span,
                    ),
                    ty: Ty::Unit,
                    sym: SymTerm::Int(0),
                })
            }
            BuiltinCall::AsyncSleep => {
                if args.len() != 1 {
                    return self.g.err("sleep_ms の引数は 1 個です", span);
                }
                self.require_async_effect("sleep_ms", span)?;
                let cms = self.check_expr(&args[0], Some(&Ty::Int))?;
                let ms_core = self.coerce_to(
                    cms,
                    &Ty::Int,
                    &PhysicalRep::Int(IntRep::Int64),
                    args[0].span,
                )?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::AsyncSleep(Box::new(ms_core)),
                        PhysicalRep::Unit,
                        span,
                    ),
                    ty: Ty::Unit,
                    sym: SymTerm::Int(0),
                })
            }
            BuiltinCall::AsyncYield => {
                if !args.is_empty() {
                    return self.g.err("yield_now に引数は指定できません", span);
                }
                self.require_async_effect("yield_now", span)?;
                Ok(CheckedExpr {
                    core: Expr::new(ExprKind::AsyncYield, PhysicalRep::Unit, span),
                    ty: Ty::Unit,
                    sym: SymTerm::Int(0),
                })
            }
            BuiltinCall::ParallelAll => {
                if args.len() != 1 {
                    return self.g.err("all の引数は 1 個です", span);
                }
                let vec_hint = expected.and_then(|et| match et.unrefine() {
                    Ty::Vec(elem_ty) => Some(Ty::Vec(Box::new(Ty::Fn {
                        params: Vec::new(),
                        ret: elem_ty.clone(),
                        effects: self.allowed_effects.clone(),
                        effect_params: std::collections::BTreeSet::new(),
                    }))),
                    _ => None,
                });
                let cjobs = self.check_expr(&args[0], vec_hint.as_ref())?;
                let Ty::Vec(elem_fn_ty) = cjobs.ty.unrefine().clone() else {
                    return self.g.err(
                        "all の引数は引数なし関数値の配列 Vec<() -> T> が必要です",
                        args[0].span,
                    );
                };
                let Ty::Fn {
                    params,
                    ret,
                    effects,
                    ..
                } = elem_fn_ty.unrefine().clone()
                else {
                    return self.g.err(
                        "all の配列要素は引数なし関数 () -> T が必要です",
                        args[0].span,
                    );
                };
                if !params.is_empty() {
                    return self.g.err(
                        "all の各タスク関数は引数 0 個（{ -> ... }）にしてください",
                        span,
                    );
                }
                for eff in &effects {
                    self.require_effect_inst(eff, span)?;
                }
                let ret_ty = (*ret).clone();
                let elem_rep = self.g.physical_rep_of_ty(&ret_ty, &self.facts)?;
                let out_rep = PhysicalRep::Vec(Box::new(elem_rep.clone()));
                let res_sym = self.g.fresh_opaque();
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(res_sym.clone())),
                    SymTerm::Len(Rc::new(cjobs.sym)),
                ));
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::ParallelAll {
                            jobs: Box::new(cjobs.core),
                            elem_rep,
                        },
                        out_rep,
                        span,
                    ),
                    ty: Ty::Vec(Box::new(ret_ty)),
                    sym: res_sym,
                })
            }
            BuiltinCall::ParallelJoin => {
                if args.len() != 3 {
                    return self.g.err("join の内部呼び出し引数が不正です", span);
                }
                let cl = self.check_expr(&args[0], None)?;
                let cr = self.check_expr(&args[1], None)?;
                let cc = self.check_expr(&args[2], None)?;
                let (
                    Ty::Fn {
                        params: lp,
                        ret: lret,
                        effects: leffs,
                        ..
                    },
                    Ty::Fn {
                        params: rp,
                        ret: rret,
                        effects: reffs,
                        ..
                    },
                ) = (cl.ty.unrefine().clone(), cr.ty.unrefine().clone())
                else {
                    return self.g.err("join の引数は () -> T の関数が必要です", span);
                };
                if !lp.is_empty() || !rp.is_empty() {
                    return self.g.err("join のタスク関数は引数 0 個が必要です", span);
                }
                for eff in leffs.iter().chain(reffs.iter()) {
                    self.require_effect_inst(eff, span)?;
                }
                let Ty::Fn { ret: pair_ret, .. } = cc.ty.unrefine().clone() else {
                    return self.g.err("join 結合関数が不正です", span);
                };
                let _ = (lret, rret);
                let out_ty = (*pair_ret).clone();
                let out_rep = self.g.physical_rep_of_ty(&out_ty, &self.facts)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::ParallelJoin {
                            left: Box::new(cl.core),
                            right: Box::new(cr.core),
                            combine: Box::new(cc.core),
                        },
                        out_rep,
                        span,
                    ),
                    ty: out_ty,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::Extern(ext_id) => self.check_extern_builtin(*ext_id, args, span),
            BuiltinCall::NativeSys(sys_op) => self.check_native_sys_builtin(*sys_op, args, span),
            other => self.check_str_math_builtin(other, args, span),
        }
    }

    fn require_async_effect(&self, op_name: &str, span: hibana_span::Span) -> R<()> {
        let async_eff = EffectInst {
            trait_id: BUILTIN_ASYNC_TRAIT.0,
            type_args: Vec::new(),
        };
        if !self.allowed_effects.contains(&async_eff) {
            return self.g.err(
                format!("Async::{op_name} を呼ぶには関数に `with Async`（または `with` 省略による効果推論）が必要です"),
                span,
            );
        }
        Ok(())
    }
}
