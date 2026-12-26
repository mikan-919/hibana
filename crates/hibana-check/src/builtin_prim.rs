//! 文字列・UTF-8・数値変換・浮動小数点数学プリミティブの型検査。

use crate::mono::{CheckedExpr, FnChecker};
use crate::smt::SymTerm;
use crate::ty::Ty;
use hibana_core::{CmpOp, Expr, ExprKind, IntBitOp, IntRep, PhysicalRep};
use hibana_hir::{BuiltinCall, HirBitOp, HirExpr, HirExprKind};
use hibana_span::{R, Span};
use std::rc::Rc;

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_str_math_builtin(
        &mut self,
        builtin: &BuiltinCall,
        args: &[HirExpr],
        span: Span,
    ) -> R<CheckedExpr> {
        match builtin {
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
            BuiltinCall::StrEndsWith => {
                if args.len() != 2 {
                    return self.g.err("ends_with の引数は 2 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let cp = self.check_expr(&args[1], Some(&Ty::Str))?;
                let p_core = self.coerce_to(cp, &Ty::Str, &PhysicalRep::Str, args[1].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrEndsWith {
                            s: Box::new(s_core),
                            suffix: Box::new(p_core),
                        },
                        PhysicalRep::Bool,
                        span,
                    ),
                    ty: Ty::Bool,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::StrContains => {
                if args.len() != 2 {
                    return self.g.err("str_contains の引数は 2 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let cn = self.check_expr(&args[1], Some(&Ty::Str))?;
                let n_core = self.coerce_to(cn, &Ty::Str, &PhysicalRep::Str, args[1].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrContains {
                            s: Box::new(s_core),
                            needle: Box::new(n_core),
                        },
                        PhysicalRep::Bool,
                        span,
                    ),
                    ty: Ty::Bool,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::StrIndexOf => {
                if args.len() != 2 {
                    return self.g.err("index_of の引数は 2 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let cn = self.check_expr(&args[1], Some(&Ty::Str))?;
                let n_core = self.coerce_to(cn, &Ty::Str, &PhysicalRep::Str, args[1].span)?;
                let b = self.g.fresh_sym_var();
                let idx_ty = Ty::Refine {
                    base: Box::new(Ty::Int),
                    binder: b,
                    pred: SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), SymTerm::Var(b)),
                };
                let opt_enum = self.g.hir.option_enum;
                let opt_targs = vec![idx_ty];
                let mono_opt = self.g.ensure_mono_enum(opt_enum, &opt_targs)?;
                let opt_rep = PhysicalRep::Enum(mono_opt.core_id);
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrIndexOf {
                            s: Box::new(s_core),
                            needle: Box::new(n_core),
                            option_enum_id: mono_opt.core_id,
                        },
                        opt_rep,
                        span,
                    ),
                    ty: Ty::Enum(opt_enum, opt_targs),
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
            BuiltinCall::StrCharFromCode => {
                if args.len() != 1 {
                    return self.g.err("char_from_code の引数は 1 個です", span);
                }
                let cc = self.check_expr(&args[0], Some(&Ty::Int))?;
                let c_core =
                    self.coerce_to(cc, &Ty::Int, &PhysicalRep::Int(IntRep::Int64), args[0].span)?;
                let res_enum = self.g.hir.result_enum;
                let res_targs = vec![Ty::Str, Ty::Str];
                let mono_res = self.g.ensure_mono_enum(res_enum, &res_targs)?;
                let res_rep = PhysicalRep::Enum(mono_res.core_id);
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrCharFromCode {
                            code: Box::new(c_core),
                            result_enum_id: mono_res.core_id,
                        },
                        res_rep,
                        span,
                    ),
                    ty: Ty::Enum(res_enum, res_targs),
                    sym: self.g.fresh_opaque(),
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
            BuiltinCall::StrParseFloat => {
                if args.len() != 1 {
                    return self.g.err("parse_float の引数は 1 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let res_enum = self.g.hir.result_enum;
                let res_targs = vec![Ty::Float, Ty::Str];
                let mono_res = self.g.ensure_mono_enum(res_enum, &res_targs)?;
                let res_rep = PhysicalRep::Enum(mono_res.core_id);
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrParseFloat {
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
            BuiltinCall::StrToUtf8Bytes => {
                if args.len() != 1 {
                    return self.g.err("to_utf8_bytes の引数は 1 個です", span);
                }
                let cs = self.check_expr(&args[0], Some(&Ty::Str))?;
                let s_core = self.coerce_to(cs, &Ty::Str, &PhysicalRep::Str, args[0].span)?;
                let b = self.g.fresh_sym_var();
                let byte_ty = Ty::Refine {
                    base: Box::new(Ty::Int),
                    binder: b,
                    pred: SymTerm::and(
                        SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), SymTerm::Var(b)),
                        SymTerm::cmp(CmpOp::Le, SymTerm::Var(b), SymTerm::Int(255)),
                    ),
                };
                let res_sym = self.g.fresh_opaque();
                self.facts.push(SymTerm::cmp(
                    CmpOp::Le,
                    SymTerm::Int(0),
                    SymTerm::Len(Rc::new(res_sym.clone())),
                ));
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrToUtf8Bytes(Box::new(s_core)),
                        PhysicalRep::Vec(Box::new(PhysicalRep::Int(IntRep::UInt8))),
                        span,
                    ),
                    ty: Ty::Vec(Box::new(byte_ty)),
                    sym: res_sym,
                })
            }
            BuiltinCall::StrFromUtf8Bytes => {
                if args.len() != 1 {
                    return self.g.err("from_utf8_bytes の引数は 1 個です", span);
                }
                let vec_int_ty = Ty::Vec(Box::new(Ty::Int));
                let hint = if matches!(&args[0].kind, HirExprKind::Array(xs) if xs.is_empty()) {
                    Some(&vec_int_ty)
                } else {
                    None
                };
                let cb = self.check_expr(&args[0], hint)?;
                let is_int_vec = matches!(
                    cb.ty.unrefine(),
                    Ty::Vec(elem) if *elem.unrefine() == Ty::Int
                );
                if !is_int_vec {
                    return self
                        .g
                        .err("from_utf8_bytes の引数は Vec<int> が必要です", args[0].span);
                }
                let res_enum = self.g.hir.result_enum;
                let res_targs = vec![Ty::Str, Ty::Str];
                let mono_res = self.g.ensure_mono_enum(res_enum, &res_targs)?;
                let res_rep = PhysicalRep::Enum(mono_res.core_id);
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::StrFromUtf8Bytes {
                            bytes: Box::new(cb.core),
                            result_enum_id: mono_res.core_id,
                        },
                        res_rep,
                        span,
                    ),
                    ty: Ty::Enum(res_enum, res_targs),
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::IntToFloat => {
                if args.len() != 1 {
                    return self.g.err("to_float の引数は 1 個です", span);
                }
                let cn = self.check_expr(&args[0], Some(&Ty::Int))?;
                let n_core =
                    self.coerce_to(cn, &Ty::Int, &PhysicalRep::Int(IntRep::Int64), args[0].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::IntToFloat(Box::new(n_core)),
                        PhysicalRep::Float64,
                        span,
                    ),
                    ty: Ty::Float,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::FloatAbs => {
                if args.len() != 1 {
                    return self.g.err("abs_float の引数は 1 個です", span);
                }
                let cx = self.check_expr(&args[0], Some(&Ty::Float))?;
                let x_core = self.coerce_to(cx, &Ty::Float, &PhysicalRep::Float64, args[0].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::FloatAbs(Box::new(x_core)),
                        PhysicalRep::Float64,
                        span,
                    ),
                    ty: Ty::Float,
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
            BuiltinCall::FloatCeil => {
                if args.len() != 1 {
                    return self.g.err("ceil の引数は 1 個です", span);
                }
                let cx = self.check_expr(&args[0], Some(&Ty::Float))?;
                let x_core = self.coerce_to(cx, &Ty::Float, &PhysicalRep::Float64, args[0].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::FloatCeil(Box::new(x_core)),
                        PhysicalRep::Int(IntRep::Int64),
                        span,
                    ),
                    ty: Ty::Int,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::FloatRound => {
                if args.len() != 1 {
                    return self.g.err("round の引数は 1 個です", span);
                }
                let cx = self.check_expr(&args[0], Some(&Ty::Float))?;
                let x_core = self.coerce_to(cx, &Ty::Float, &PhysicalRep::Float64, args[0].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::FloatRound(Box::new(x_core)),
                        PhysicalRep::Int(IntRep::Int64),
                        span,
                    ),
                    ty: Ty::Int,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::IntBitBin(bop) => {
                if args.len() != 2 {
                    return self.g.err("ビット演算の引数は 2 個です", span);
                }
                let ca = self.check_expr(&args[0], Some(&Ty::Int))?;
                let a_core =
                    self.coerce_to(ca, &Ty::Int, &PhysicalRep::Int(IntRep::Int64), args[0].span)?;
                let cb = self.check_expr(&args[1], Some(&Ty::Int))?;
                let b_core =
                    self.coerce_to(cb, &Ty::Int, &PhysicalRep::Int(IntRep::Int64), args[1].span)?;
                let core_op = match bop {
                    HirBitOp::And => IntBitOp::And,
                    HirBitOp::Or => IntBitOp::Or,
                    HirBitOp::Xor => IntBitOp::Xor,
                    HirBitOp::Shl => IntBitOp::Shl,
                    HirBitOp::ShrU => IntBitOp::ShrU,
                    HirBitOp::Sar => IntBitOp::Sar,
                    HirBitOp::WrappingAdd => IntBitOp::WrappingAdd,
                    HirBitOp::WrappingSub => IntBitOp::WrappingSub,
                    HirBitOp::WrappingMul => IntBitOp::WrappingMul,
                };
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::IntBitBin {
                            op: core_op,
                            lhs: Box::new(a_core),
                            rhs: Box::new(b_core),
                        },
                        PhysicalRep::Int(IntRep::Int64),
                        span,
                    ),
                    ty: Ty::Int,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::IntBitNot => {
                if args.len() != 1 {
                    return self.g.err("bit_not の引数は 1 個です", span);
                }
                let ca = self.check_expr(&args[0], Some(&Ty::Int))?;
                let a_core =
                    self.coerce_to(ca, &Ty::Int, &PhysicalRep::Int(IntRep::Int64), args[0].span)?;
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::IntBitNot(Box::new(a_core)),
                        PhysicalRep::Int(IntRep::Int64),
                        span,
                    ),
                    ty: Ty::Int,
                    sym: self.g.fresh_opaque(),
                })
            }
            BuiltinCall::IntU8Mask => {
                if args.len() != 1 {
                    return self.g.err("u8_mask の引数は 1 個です", span);
                }
                let ca = self.check_expr(&args[0], Some(&Ty::Int))?;
                let a_core =
                    self.coerce_to(ca, &Ty::Int, &PhysicalRep::Int(IntRep::Int64), args[0].span)?;
                let b = self.g.fresh_sym_var();
                let byte_ty = Ty::Refine {
                    base: Box::new(Ty::Int),
                    binder: b,
                    pred: SymTerm::and(
                        SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), SymTerm::Var(b)),
                        SymTerm::cmp(CmpOp::Le, SymTerm::Var(b), SymTerm::Int(255)),
                    ),
                };
                let sym = self.g.fresh_opaque();
                self.facts
                    .push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), sym.clone()));
                self.facts
                    .push(SymTerm::cmp(CmpOp::Le, sym.clone(), SymTerm::Int(255)));
                Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::IntU8Mask(Box::new(a_core)),
                        PhysicalRep::Int(IntRep::UInt8),
                        span,
                    ),
                    ty: byte_ty,
                    sym,
                })
            }
            _ => unreachable!("handled in check_builtin"),
        }
    }
}
