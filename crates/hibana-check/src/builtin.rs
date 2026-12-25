//! 純粋構造プリミティブ（`len`, `push`, `set_at`, `to_string`, `panic`）と実行時 `refine<T>(v)` 展開。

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
                let len_sym = SymTerm::Len(Rc::new(ca.sym));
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
                let kind = match ca.ty.unrefine() {
                    Ty::Vec(_) => ExprKind::VecLen(Box::new(ca.core)),
                    Ty::Str => ExprKind::StrLen(Box::new(ca.core)),
                    _ => {
                        return self
                            .g
                            .err("len は Vec<T> または String にのみ使えます", span);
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
            BuiltinCall::Refine(target_hty) => {
                self.check_runtime_refine(target_hty, &args[0], span)
            }
            BuiltinCall::StrSplit => {
                if args.len() != 2 {
                    return self.g.err("split の引数は 2 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let csep = self.check_expr(&args[1], Some(&Ty::Str))?;
                let sep_core = self.coerce_to(csep, &Ty::Str, &PhysicalRep::Str, args[1].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrSplit {
                            s: Box::new(s_core),
                            sep: Box::new(sep_core),
                        },
                        PhysicalRep::Vec(Box::new(PhysicalRep::Str)),
                        span,
                    ),
                    ty: Ty::Vec(Box::new(Ty::Str)),
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::StrStartsWith => {
                if args.len() != 2 {
                    return self.g.err("starts_with の引数は 2 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let cp = self.check_expr(&args[1], Some(&Ty::Str))?;
                let p_core = self.coerce_to(cp, &Ty::Str, &PhysicalRep::Str, args[1].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrStartsWith {
                            s: Box::new(s_core),
                            prefix: Box::new(p_core),
                        },
                        PhysicalRep::Bool,
                        span,
                    ),
                    ty: Ty::Bool,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::StrSlice => {
                if args.len() != 3 {
                    return self.g.err("slice の引数は 3 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let ci = self.check_expr(&args[1], Some(&Ty::Int))?;
                let i_core =
                    self.coerce_to(ci, &Ty::Int, &PhysicalRep::Int(IntRep::Int64), args[1].span)?;
                let cj = self.check_expr(&args[2], Some(&Ty::Int))?;
                let j_core =
                    self.coerce_to(cj, &Ty::Int, &PhysicalRep::Int(IntRep::Int64), args[2].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrSlice {
                            s: Box::new(s_core),
                            start: Box::new(i_core),
                            end: Box::new(j_core),
                        },
                        PhysicalRep::Str,
                        span,
                    ),
                    ty: Ty::Str,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::StrChars => {
                if args.len() != 1 {
                    return self.g.err("chars の引数は 1 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_sym = cs.sym.clone();
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let res_sym = self.g.fresh_opaque();
                self.facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(res_sym.clone())),
                    SymTerm::Len(Rc::new(s_sym)),
                ));
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrChars(Box::new(s_core)),
                        PhysicalRep::Vec(Box::new(PhysicalRep::Str)),
                        span,
                    ),
                    ty: Ty::Vec(Box::new(Ty::Str)),
                    sym: res_sym,
                })
            }
            BuiltinCall::StrCode => {
                if args.len() != 1 {
                    return self.g.err("code の引数は 1 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let sym = self.g.fresh_opaque();
                self.facts
                    .push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(-1), sym.clone()));
                self.facts
                    .push(SymTerm::cmp(CmpOp::Le, sym.clone(), SymTerm::Int(0x10FFFF)));
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrCode(Box::new(s_core)),
                        PhysicalRep::Int(IntRep::Int32),
                        span,
                    ),
                    ty: Ty::Int,
                    sym,
                })
            }
            BuiltinCall::StrParseInt => {
                if args.len() != 1 {
                    return self.g.err("parse_int の引数は 1 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let res_enum = self.g.hir.result_enum;
                let res_targs = vec![Ty::Int, Ty::Str];
                let mono_res = self.g.ensure_mono_enum(res_enum, &res_targs)?;
                let res_rep = PhysicalRep::Enum(mono_res.core_id);
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrParseInt {
                            s: Box::new(s_core),
                            result_enum_id: mono_res.core_id,
                        },
                        res_rep,
                        span,
                    ),
                    ty: Ty::Enum(res_enum, res_targs),
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::FloatSqrt => {
                if args.len() != 1 {
                    return self.g.err("sqrt の引数は 1 個です", span);
                }
                let cx = self.check_expr(&args[0], Some(&Ty::Float))?;
                let x_core = self.coerce_to(cx, &Ty::Float, &PhysicalRep::Float64, args[0].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::FloatSqrt(Box::new(x_core)),
                        PhysicalRep::Float64,
                        span,
                    ),
                    ty: Ty::Float,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::FloatFloor => {
                if args.len() != 1 {
                    return self.g.err("floor の引数は 1 個です", span);
                }
                let cx = self.check_expr(&args[0], Some(&Ty::Float))?;
                let x_core = self.coerce_to(cx, &Ty::Float, &PhysicalRep::Float64, args[0].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::FloatFloor(Box::new(x_core)),
                        PhysicalRep::Int(IntRep::Int64),
                        span,
                    ),
                    ty: Ty::Int,
                    sym: self.g.fresh_opaque(),
                })
            }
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
                    // 型注釈なしの `Ref::new(0)` は将来の任意整数書き込みを許すよう基底型 `int`（`Int64`）を既定にする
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
                // `r.get()` は副作用で値が変わるため毎回新しい不透明記号項を割り当てるが、Ref<T> の不変性により T の細分化条件は常に成立する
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
