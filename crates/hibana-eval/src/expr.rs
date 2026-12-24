//! Core IR 式の直接評価実装（デバッグビルドでの再帰スタックフレーム肥大化を防ぐため責務別メソッドに分割）。

use crate::Evaluator;
use crate::host::{host_to_value, value_to_host};
use crate::ops::{
    float_floor_checked, float_sqrt_checked, ipow64, parse_int_result, str_slice_val,
    str_split_val, values_deep_eq,
};
use crate::value::{ClosureVal, CtxNode, Flow, Value, show_value};
use hibana_core::{
    CmpOp, Expr, ExprKind, FloatBinOp, IntBinOp, Lit, LocalId, OverflowMode, PhysicalRep,
};
use hibana_span::{Error, R};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

impl<'a> Evaluator<'a> {
    pub(crate) fn eval_expr(
        &mut self,
        expr: &Expr,
        locals: &mut HashMap<LocalId, Value>,
        ctx: &Option<Rc<CtxNode>>,
    ) -> R<Flow> {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Lit(lit) => {
                let v = match lit {
                    Lit::Unit => Value::Unit,
                    Lit::Bool(b) => Value::Bool(*b),
                    Lit::Int(n) => Value::Int(*n),
                    Lit::Float(x) => {
                        if !x.is_finite() {
                            return Err(Error::new("float の演算結果が有限でない").at(span));
                        }
                        Value::Float(*x)
                    }
                    Lit::Str(s) => Value::Str(s.as_str().into()),
                };
                Ok(Flow::Normal(v))
            }
            ExprKind::Local(id) => {
                let v = locals
                    .get(id)
                    .cloned()
                    .ok_or_else(|| Error::new(format!("未定義の局所変数 {:?}", id)).at(span))?;
                Ok(Flow::Normal(v))
            }
            ExprKind::IntCast { .. }
            | ExprKind::IntNeg { .. }
            | ExprKind::FloatNeg(_)
            | ExprKind::Not(_)
            | ExprKind::IntBin { .. }
            | ExprKind::FloatBin { .. }
            | ExprKind::IntPow { .. }
            | ExprKind::FloatPow { .. }
            | ExprKind::IntCmp { .. }
            | ExprKind::FloatCmp { .. }
            | ExprKind::BoolEq { .. }
            | ExprKind::StrCmp { .. }
            | ExprKind::DeepEq { .. }
            | ExprKind::And(..)
            | ExprKind::Or(..) => self.eval_arith_and_cmp(expr, locals, ctx),
            ExprKind::StrConcat(..)
            | ExprKind::ToString(_)
            | ExprKind::StrSplit { .. }
            | ExprKind::StrSlice { .. }
            | ExprKind::StrStartsWith { .. }
            | ExprKind::StrChars(_)
            | ExprKind::StrCode(_)
            | ExprKind::StrParseInt { .. }
            | ExprKind::FloatSqrt(_)
            | ExprKind::FloatFloor(_)
            | ExprKind::RefNew(_)
            | ExprKind::RefGet(_)
            | ExprKind::RefSet { .. }
            | ExprKind::VecLit { .. }
            | ExprKind::VecLen(_)
            | ExprKind::StrLen(_)
            | ExprKind::VecGet { .. }
            | ExprKind::VecPush { .. }
            | ExprKind::VecSet { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::FieldGet { .. }
            | ExprKind::EnumLit { .. } => self.eval_str_and_data(expr, locals, ctx),
            _ => self.eval_control_and_calls(expr, locals, ctx),
        }
    }

    #[inline(never)]
    fn eval_arith_and_cmp(
        &mut self,
        expr: &Expr,
        locals: &mut HashMap<LocalId, Value>,
        ctx: &Option<Rc<CtxNode>>,
    ) -> R<Flow> {
        let span = expr.span;
        match &expr.kind {
            ExprKind::IntCast {
                expr: inner,
                to,
                mode,
                ..
            } => {
                let n = match self.eval_expr(inner, locals, ctx)? {
                    Flow::Normal(Value::Int(n)) => n,
                    Flow::Normal(_) => return Err(Error::new("整数型が必要です").at(span)),
                    other => return Ok(other),
                };
                if *mode == OverflowMode::Checked64 && !to.contains(n) {
                    return Err(Error::new("オーバーフロー").at(span));
                }
                Ok(Flow::Normal(Value::Int(n)))
            }
            ExprKind::IntNeg { expr: inner, mode } => {
                let n = match self.eval_expr(inner, locals, ctx)? {
                    Flow::Normal(Value::Int(n)) => n,
                    Flow::Normal(_) => return Err(Error::new("整数型が必要です").at(span)),
                    other => return Ok(other),
                };
                let res = match mode {
                    OverflowMode::Checked64 => {
                        let v = n
                            .checked_neg()
                            .ok_or_else(|| Error::new("オーバーフロー").at(span))?;
                        if let Some(rep) = expr.rep.as_int()
                            && !rep.contains(v)
                        {
                            return Err(Error::new("オーバーフロー").at(span));
                        }
                        v
                    }
                    OverflowMode::ProvenInBounds => n.wrapping_neg(),
                };
                Ok(Flow::Normal(Value::Int(res)))
            }
            ExprKind::FloatNeg(inner) => {
                let x = match self.eval_expr(inner, locals, ctx)? {
                    Flow::Normal(Value::Float(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("float 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let r = -x;
                if !r.is_finite() {
                    return Err(Error::new("float の演算結果が有限でない").at(span));
                }
                Ok(Flow::Normal(Value::Float(r)))
            }
            ExprKind::Not(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Bool(b)) => Ok(Flow::Normal(Value::Bool(!b))),
                Flow::Normal(_) => Err(Error::new("bool 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::IntBin {
                op,
                lhs,
                rhs,
                operand_rep,
                mode,
            } => {
                let a = match self.eval_expr(lhs, locals, ctx)? {
                    Flow::Normal(Value::Int(n)) => n,
                    Flow::Normal(_) => return Err(Error::new("整数型が必要です").at(span)),
                    other => return Ok(other),
                };
                let b = match self.eval_expr(rhs, locals, ctx)? {
                    Flow::Normal(Value::Int(n)) => n,
                    Flow::Normal(_) => return Err(Error::new("整数型が必要です").at(span)),
                    other => return Ok(other),
                };
                if matches!(op, IntBinOp::Div | IntBinOp::Rem) && b == 0 {
                    return Err(Error::new("0 で除算した").at(span));
                }
                let res = match mode {
                    OverflowMode::Checked64 => {
                        let v = match op {
                            IntBinOp::Add => a.checked_add(b),
                            IntBinOp::Sub => a.checked_sub(b),
                            IntBinOp::Mul => a.checked_mul(b),
                            IntBinOp::Div => a.checked_div(b),
                            IntBinOp::Rem => a.checked_rem(b),
                        }
                        .ok_or_else(|| Error::new("オーバーフロー").at(span))?;
                        if !operand_rep.contains(v) {
                            return Err(Error::new("オーバーフロー").at(span));
                        }
                        v
                    }
                    OverflowMode::ProvenInBounds => match op {
                        IntBinOp::Add => a.wrapping_add(b),
                        IntBinOp::Sub => a.wrapping_sub(b),
                        IntBinOp::Mul => a.wrapping_mul(b),
                        IntBinOp::Div => a.wrapping_div(b),
                        IntBinOp::Rem => a.wrapping_rem(b),
                    },
                };
                Ok(Flow::Normal(Value::Int(res)))
            }
            ExprKind::FloatBin { op, lhs, rhs } => {
                let a = match self.eval_expr(lhs, locals, ctx)? {
                    Flow::Normal(Value::Float(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("float 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let b = match self.eval_expr(rhs, locals, ctx)? {
                    Flow::Normal(Value::Float(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("float 型が必要です").at(span)),
                    other => return Ok(other),
                };
                if matches!(op, FloatBinOp::Div | FloatBinOp::Rem) && b == 0.0 {
                    return Err(Error::new("0 で除算した").at(span));
                }
                let r = match op {
                    FloatBinOp::Add => a + b,
                    FloatBinOp::Sub => a - b,
                    FloatBinOp::Mul => a * b,
                    FloatBinOp::Div => a / b,
                    FloatBinOp::Rem => a % b,
                };
                if !r.is_finite() {
                    return Err(Error::new("float の演算結果が有限でない").at(span));
                }
                Ok(Flow::Normal(Value::Float(r)))
            }
            ExprKind::IntPow {
                lhs,
                rhs,
                operand_rep,
                mode,
            } => {
                let a = match self.eval_expr(lhs, locals, ctx)? {
                    Flow::Normal(Value::Int(n)) => n,
                    Flow::Normal(_) => return Err(Error::new("整数型が必要です").at(span)),
                    other => return Ok(other),
                };
                let b = match self.eval_expr(rhs, locals, ctx)? {
                    Flow::Normal(Value::Int(n)) => n,
                    Flow::Normal(_) => return Err(Error::new("整数型が必要です").at(span)),
                    other => return Ok(other),
                };
                let r = ipow64(a, b, span)?;
                if *mode == OverflowMode::Checked64 && !operand_rep.contains(r) {
                    return Err(Error::new("オーバーフロー").at(span));
                }
                Ok(Flow::Normal(Value::Int(r)))
            }
            ExprKind::FloatPow { lhs, rhs } => {
                let a = match self.eval_expr(lhs, locals, ctx)? {
                    Flow::Normal(Value::Float(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("float 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let b = match self.eval_expr(rhs, locals, ctx)? {
                    Flow::Normal(Value::Float(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("float 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let r = a.powf(b);
                if !r.is_finite() {
                    return Err(Error::new("float の演算結果が有限でない").at(span));
                }
                Ok(Flow::Normal(Value::Float(r)))
            }
            ExprKind::IntCmp { op, lhs, rhs, .. } => {
                let a = match self.eval_expr(lhs, locals, ctx)? {
                    Flow::Normal(Value::Int(n)) => n,
                    Flow::Normal(_) => return Err(Error::new("整数型が必要です").at(span)),
                    other => return Ok(other),
                };
                let b = match self.eval_expr(rhs, locals, ctx)? {
                    Flow::Normal(Value::Int(n)) => n,
                    Flow::Normal(_) => return Err(Error::new("整数型が必要です").at(span)),
                    other => return Ok(other),
                };
                let r = match op {
                    CmpOp::Eq => a == b,
                    CmpOp::Ne => a != b,
                    CmpOp::Lt => a < b,
                    CmpOp::Le => a <= b,
                    CmpOp::Gt => a > b,
                    CmpOp::Ge => a >= b,
                };
                Ok(Flow::Normal(Value::Bool(r)))
            }
            ExprKind::FloatCmp { op, lhs, rhs } => {
                let a = match self.eval_expr(lhs, locals, ctx)? {
                    Flow::Normal(Value::Float(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("float 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let b = match self.eval_expr(rhs, locals, ctx)? {
                    Flow::Normal(Value::Float(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("float 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let r = match op {
                    CmpOp::Eq => a == b,
                    CmpOp::Ne => a != b,
                    CmpOp::Lt => a < b,
                    CmpOp::Le => a <= b,
                    CmpOp::Gt => a > b,
                    CmpOp::Ge => a >= b,
                };
                Ok(Flow::Normal(Value::Bool(r)))
            }
            ExprKind::BoolEq { eq, lhs, rhs } => {
                let a = match self.eval_expr(lhs, locals, ctx)? {
                    Flow::Normal(Value::Bool(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("bool 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let b = match self.eval_expr(rhs, locals, ctx)? {
                    Flow::Normal(Value::Bool(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("bool 型が必要です").at(span)),
                    other => return Ok(other),
                };
                Ok(Flow::Normal(Value::Bool(if *eq { a == b } else { a != b })))
            }
            ExprKind::StrCmp { op, lhs, rhs } => {
                let a = match self.eval_expr(lhs, locals, ctx)? {
                    Flow::Normal(Value::Str(s)) => s,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let b = match self.eval_expr(rhs, locals, ctx)? {
                    Flow::Normal(Value::Str(s)) => s,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let r = match op {
                    CmpOp::Eq => a == b,
                    CmpOp::Ne => a != b,
                    CmpOp::Lt => a < b,
                    CmpOp::Le => a <= b,
                    CmpOp::Gt => a > b,
                    CmpOp::Ge => a >= b,
                };
                Ok(Flow::Normal(Value::Bool(r)))
            }
            ExprKind::DeepEq { eq, lhs, rhs } => {
                let a = match self.eval_expr(lhs, locals, ctx)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let b = match self.eval_expr(rhs, locals, ctx)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let same = values_deep_eq(&a, &b);
                Ok(Flow::Normal(Value::Bool(if *eq { same } else { !same })))
            }
            ExprKind::And(lhs, rhs) => match self.eval_expr(lhs, locals, ctx)? {
                Flow::Normal(Value::Bool(false)) => Ok(Flow::Normal(Value::Bool(false))),
                Flow::Normal(Value::Bool(true)) => self.eval_expr(rhs, locals, ctx),
                Flow::Normal(_) => Err(Error::new("bool 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::Or(lhs, rhs) => match self.eval_expr(lhs, locals, ctx)? {
                Flow::Normal(Value::Bool(true)) => Ok(Flow::Normal(Value::Bool(true))),
                Flow::Normal(Value::Bool(false)) => self.eval_expr(rhs, locals, ctx),
                Flow::Normal(_) => Err(Error::new("bool 型が必要です").at(span)),
                other => Ok(other),
            },
            _ => unreachable!(),
        }
    }

    #[inline(never)]
    fn eval_str_and_data(
        &mut self,
        expr: &Expr,
        locals: &mut HashMap<LocalId, Value>,
        ctx: &Option<Rc<CtxNode>>,
    ) -> R<Flow> {
        let span = expr.span;
        match &expr.kind {
            ExprKind::StrConcat(lhs, rhs) => {
                let a = match self.eval_expr(lhs, locals, ctx)? {
                    Flow::Normal(Value::Str(s)) => s,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let b = match self.eval_expr(rhs, locals, ctx)? {
                    Flow::Normal(Value::Str(s)) => s,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let mut out = String::with_capacity(a.len() + b.len());
                out.push_str(&a);
                out.push_str(&b);
                Ok(Flow::Normal(Value::Str(out.into())))
            }
            ExprKind::ToString(inner) => {
                let v = match self.eval_expr(inner, locals, ctx)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let s = match (&v, &inner.rep) {
                    (Value::Str(s), PhysicalRep::Str) => s.clone(),
                    _ => show_value(self.program, &v, &inner.rep).into(),
                };
                Ok(Flow::Normal(Value::Str(s)))
            }
            ExprKind::StrSplit { s, sep } => {
                let sv = match self.eval_expr(s, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let pv = match self.eval_expr(sep, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                Ok(Flow::Normal(str_split_val(&sv, &pv)))
            }
            ExprKind::StrSlice { s, start, end } => {
                let sv = match self.eval_expr(s, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let st = match self.eval_expr(start, locals, ctx)? {
                    Flow::Normal(Value::Int(n)) => n,
                    Flow::Normal(_) => return Err(Error::new("整数型が必要です").at(span)),
                    other => return Ok(other),
                };
                let en = match self.eval_expr(end, locals, ctx)? {
                    Flow::Normal(Value::Int(n)) => n,
                    Flow::Normal(_) => return Err(Error::new("整数型が必要です").at(span)),
                    other => return Ok(other),
                };
                Ok(Flow::Normal(str_slice_val(&sv, st, en, span)?))
            }
            ExprKind::StrStartsWith { s, prefix } => {
                let sv = match self.eval_expr(s, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let pv = match self.eval_expr(prefix, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                Ok(Flow::Normal(Value::Bool(sv.starts_with(pv.as_ref()))))
            }
            ExprKind::StrChars(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Str(sv)) => Ok(Flow::Normal(str_split_val(&sv, ""))),
                Flow::Normal(_) => Err(Error::new("String 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::StrCode(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Str(sv)) => {
                    let c = sv.chars().next().map_or(-1, |ch| ch as i64);
                    Ok(Flow::Normal(Value::Int(c)))
                }
                Flow::Normal(_) => Err(Error::new("String 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::StrParseInt { s, result_enum_id } => match self.eval_expr(s, locals, ctx)? {
                Flow::Normal(Value::Str(sv)) => {
                    Ok(Flow::Normal(parse_int_result(&sv, *result_enum_id)))
                }
                Flow::Normal(_) => Err(Error::new("String 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::FloatSqrt(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Float(x)) => {
                    Ok(Flow::Normal(Value::Float(float_sqrt_checked(x, span)?)))
                }
                Flow::Normal(_) => Err(Error::new("float 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::FloatFloor(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Float(x)) => {
                    Ok(Flow::Normal(Value::Int(float_floor_checked(x, span)?)))
                }
                Flow::Normal(_) => Err(Error::new("float 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::RefNew(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(v) => Ok(Flow::Normal(Value::Ref(Rc::new(RefCell::new(v))))),
                other => Ok(other),
            },
            ExprKind::RefGet(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Ref(cell)) => Ok(Flow::Normal(cell.borrow().clone())),
                Flow::Normal(_) => Err(Error::new("Ref 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::RefSet { cell, value } => {
                let c = match self.eval_expr(cell, locals, ctx)? {
                    Flow::Normal(Value::Ref(r)) => r,
                    Flow::Normal(_) => return Err(Error::new("Ref 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let v = match self.eval_expr(value, locals, ctx)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                *c.borrow_mut() = v;
                Ok(Flow::Normal(Value::Unit))
            }
            ExprKind::VecLit { elems, .. } => {
                let mut out = Vec::with_capacity(elems.len());
                for e in elems {
                    match self.eval_expr(e, locals, ctx)? {
                        Flow::Normal(v) => out.push(v),
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(Value::Vec(out.into())))
            }
            ExprKind::VecLen(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Vec(xs)) => Ok(Flow::Normal(Value::Int(xs.len() as i64))),
                Flow::Normal(_) => Err(Error::new("Vec 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::StrLen(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Str(s)) => {
                    Ok(Flow::Normal(Value::Int(s.chars().count() as i64)))
                }
                Flow::Normal(_) => Err(Error::new("String 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::VecGet { vec, index } => {
                let xs = match self.eval_expr(vec, locals, ctx)? {
                    Flow::Normal(Value::Vec(xs)) => xs,
                    Flow::Normal(_) => return Err(Error::new("Vec 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let idx = match self.eval_expr(index, locals, ctx)? {
                    Flow::Normal(Value::Int(i)) => i,
                    Flow::Normal(_) => return Err(Error::new("整数添字が必要です").at(span)),
                    other => return Ok(other),
                };
                let i = usize::try_from(idx)
                    .ok()
                    .filter(|&i| i < xs.len())
                    .ok_or_else(|| Error::new("配列の添字が範囲外").at(span))?;
                Ok(Flow::Normal(xs[i].clone()))
            }
            ExprKind::VecPush { vec, elem } => {
                let xs = match self.eval_expr(vec, locals, ctx)? {
                    Flow::Normal(Value::Vec(xs)) => xs,
                    Flow::Normal(_) => return Err(Error::new("Vec 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let v = match self.eval_expr(elem, locals, ctx)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let mut next = Vec::with_capacity(xs.len() + 1);
                next.extend_from_slice(&xs);
                next.push(v);
                Ok(Flow::Normal(Value::Vec(next.into())))
            }
            ExprKind::VecSet { vec, index, elem } => {
                let xs = match self.eval_expr(vec, locals, ctx)? {
                    Flow::Normal(Value::Vec(xs)) => xs,
                    Flow::Normal(_) => return Err(Error::new("Vec 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let idx = match self.eval_expr(index, locals, ctx)? {
                    Flow::Normal(Value::Int(i)) => i,
                    Flow::Normal(_) => return Err(Error::new("整数添字が必要です").at(span)),
                    other => return Ok(other),
                };
                let v = match self.eval_expr(elem, locals, ctx)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let i = usize::try_from(idx)
                    .ok()
                    .filter(|&i| i < xs.len())
                    .ok_or_else(|| Error::new("配列の添字が範囲外").at(span))?;
                let mut next = xs.to_vec();
                next[i] = v;
                Ok(Flow::Normal(Value::Vec(next.into())))
            }
            ExprKind::StructLit { struct_id, fields } => {
                let mut vals = Vec::with_capacity(fields.len());
                for f in fields {
                    match self.eval_expr(f, locals, ctx)? {
                        Flow::Normal(v) => vals.push(v),
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(Value::Struct {
                    struct_id: *struct_id,
                    fields: vals.into(),
                }))
            }
            ExprKind::FieldGet {
                base, field_index, ..
            } => match self.eval_expr(base, locals, ctx)? {
                Flow::Normal(Value::Struct { fields, .. }) => {
                    let v = fields
                        .get(*field_index)
                        .cloned()
                        .ok_or_else(|| Error::new("フィールド番号が範囲外").at(span))?;
                    Ok(Flow::Normal(v))
                }
                Flow::Normal(_) => Err(Error::new("構造体が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::EnumLit {
                enum_id,
                variant_index,
                fields,
            } => {
                let mut vals = Vec::with_capacity(fields.len());
                for f in fields {
                    match self.eval_expr(f, locals, ctx)? {
                        Flow::Normal(v) => vals.push(v),
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(Value::Enum {
                    enum_id: *enum_id,
                    variant_index: *variant_index,
                    fields: vals.into(),
                }))
            }
            _ => unreachable!(),
        }
    }

    #[inline(never)]
    fn eval_control_and_calls(
        &mut self,
        expr: &Expr,
        locals: &mut HashMap<LocalId, Value>,
        ctx: &Option<Rc<CtxNode>>,
    ) -> R<Flow> {
        let span = expr.span;
        match &expr.kind {
            ExprKind::SwitchTag {
                scrutinee,
                arms,
                default,
                ..
            } => {
                let (v_idx, v_fields) = match self.eval_expr(scrutinee, locals, ctx)? {
                    Flow::Normal(Value::Enum {
                        variant_index,
                        fields,
                        ..
                    }) => (variant_index, fields),
                    Flow::Normal(_) => return Err(Error::new("列挙型が必要です").at(span)),
                    other => return Ok(other),
                };
                if let Some(arm) = arms.iter().find(|a| a.variant_index == v_idx) {
                    for ((bind_opt, _), fval) in arm.bindings.iter().zip(v_fields.iter()) {
                        if let Some(bid) = bind_opt {
                            locals.insert(*bid, fval.clone());
                        }
                    }
                    self.eval_block(&arm.body, locals, ctx)
                } else if let Some(def_blk) = default {
                    self.eval_block(def_blk, locals, ctx)
                } else {
                    Err(Error::new("一致する match の腕がありません").at(span))
                }
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c = match self.eval_expr(cond, locals, ctx)? {
                    Flow::Normal(Value::Bool(b)) => b,
                    Flow::Normal(_) => return Err(Error::new("if 条件が bool でない").at(span)),
                    other => return Ok(other),
                };
                if c {
                    self.eval_block(then_branch, locals, ctx)
                } else if let Some(els) = else_branch {
                    self.eval_block(els, locals, ctx)
                } else {
                    Ok(Flow::Normal(Value::Unit))
                }
            }
            ExprKind::Block(block) => self.eval_block(block, locals, ctx),
            ExprKind::CallDirect { callee, args } => {
                let mut arg_vals = Vec::with_capacity(args.len());
                for a in args {
                    match self.eval_expr(a, locals, ctx)? {
                        Flow::Normal(v) => arg_vals.push(v),
                        other => return Ok(other),
                    }
                }
                let func = self
                    .funcs
                    .get(callee)
                    .copied()
                    .ok_or_else(|| Error::new("呼び出し先の関数が見つかりません").at(span))?;
                self.call_fn(func, arg_vals, ctx.clone(), span)
            }
            ExprKind::CallExtern { extern_id, args } => {
                let ext = self
                    .program
                    .extern_fn(*extern_id)
                    .ok_or_else(|| Error::new("未定義の extern 関数").at(span))?;
                let mut host_args = Vec::with_capacity(args.len());
                for (a, prep) in args.iter().zip(&ext.params) {
                    match self.eval_expr(a, locals, ctx)? {
                        Flow::Normal(v) => {
                            host_args.push(value_to_host(self.program, &v, prep, a.span)?);
                        }
                        other => return Ok(other),
                    }
                }
                let Some(host) = self.host else {
                    let label = if ext.module.is_empty() {
                        ext.name.clone()
                    } else {
                        format!("{}::{}", ext.module, ext.name)
                    };
                    return Err(Error::new(format!(
                        "外部関数 {label} のホスト実装が登録されていません"
                    ))
                    .at(span));
                };
                let hres = host.call(&ext.module, &ext.name, &host_args, span)?;
                let val = host_to_value(self.program, hres, &ext.ret, span)?;
                Ok(Flow::Normal(val))
            }
            ExprKind::AsyncSleep(ms_expr) => match self.eval_expr(ms_expr, locals, ctx)? {
                Flow::Normal(Value::Int(ms)) => {
                    if ms < 0 {
                        return Err(Error::new("sleep_ms の引数が負").at(span));
                    }
                    Ok(Flow::Normal(Value::Unit))
                }
                Flow::Normal(_) => Err(Error::new("整数型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::AsyncYield => Ok(Flow::Normal(Value::Unit)),
            ExprKind::ParallelAll { jobs, .. } => {
                let xs = match self.eval_expr(jobs, locals, ctx)? {
                    Flow::Normal(Value::Vec(xs)) => xs,
                    Flow::Normal(_) => return Err(Error::new("Vec 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let mut results = Vec::with_capacity(xs.len());
                for item in xs.iter() {
                    let Value::Closure(clos) = item else {
                        return Err(Error::new("all の要素は関数値が必要です").at(span));
                    };
                    match self.invoke_closure(clos, Vec::new(), ctx, span)? {
                        Flow::Normal(v) => results.push(v),
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(Value::Vec(results.into())))
            }
            ExprKind::ParallelJoin {
                left,
                right,
                combine,
            } => {
                let l_clos = match self.eval_expr(left, locals, ctx)? {
                    Flow::Normal(Value::Closure(c)) => c,
                    Flow::Normal(_) => return Err(Error::new("関数値が必要です").at(span)),
                    other => return Ok(other),
                };
                let r_clos = match self.eval_expr(right, locals, ctx)? {
                    Flow::Normal(Value::Closure(c)) => c,
                    Flow::Normal(_) => return Err(Error::new("関数値が必要です").at(span)),
                    other => return Ok(other),
                };
                let c_clos = match self.eval_expr(combine, locals, ctx)? {
                    Flow::Normal(Value::Closure(c)) => c,
                    Flow::Normal(_) => return Err(Error::new("関数値が必要です").at(span)),
                    other => return Ok(other),
                };
                let lv = match self.invoke_closure(&l_clos, Vec::new(), ctx, span)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let rv = match self.invoke_closure(&r_clos, Vec::new(), ctx, span)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                self.invoke_closure(&c_clos, vec![lv, rv], ctx, span)
            }
            ExprKind::Closure {
                captures,
                params,
                takes_ctx,
                body,
                ..
            } => {
                let mut captured = Vec::with_capacity(captures.len());
                for (id, _, _, cap_expr) in captures {
                    match self.eval_expr(cap_expr, locals, ctx)? {
                        Flow::Normal(v) => captured.push((*id, v)),
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(Value::Closure(Rc::new(ClosureVal {
                    captured,
                    params: params.iter().map(|p| p.id).collect(),
                    takes_ctx: *takes_ctx,
                    body: body.clone(),
                }))))
            }
            ExprKind::CallIndirect { callee, args } => {
                let clos = match self.eval_expr(callee, locals, ctx)? {
                    Flow::Normal(Value::Closure(c)) => c,
                    Flow::Normal(_) => return Err(Error::new("関数値が必要です").at(span)),
                    other => return Ok(other),
                };
                let mut arg_vals = Vec::with_capacity(args.len());
                for a in args {
                    match self.eval_expr(a, locals, ctx)? {
                        Flow::Normal(v) => arg_vals.push(v),
                        other => return Ok(other),
                    }
                }
                self.invoke_closure(&clos, arg_vals, ctx, span)
            }
            ExprKind::Perform { op, args } => {
                let mut arg_vals = Vec::with_capacity(args.len());
                for a in args {
                    match self.eval_expr(a, locals, ctx)? {
                        Flow::Normal(v) => arg_vals.push((v, a.rep.clone())),
                        other => return Ok(other),
                    }
                }
                self.perform_op(op, arg_vals, &expr.rep, ctx, span)
            }
            ExprKind::Handle {
                handler_id,
                arms,
                body,
            } => {
                let outer_ctx = ctx.clone();
                let mut inner_ctx = outer_ctx.clone();
                for arm in arms {
                    let node = self.build_arm_node(arm, locals, &outer_ctx)?;
                    match node {
                        Ok(arm_rc) => {
                            inner_ctx = Some(Rc::new(CtxNode::Link {
                                head: arm_rc,
                                tail: inner_ctx,
                            }));
                        }
                        Err(flow) => return Ok(flow),
                    }
                }
                match self.eval_block(body, locals, &inner_ctx)? {
                    Flow::Exit(hid, v) if hid == *handler_id => Ok(Flow::Normal(v)),
                    other => Ok(other),
                }
            }
            ExprKind::Exit { handler_id, value } => match self.eval_expr(value, locals, ctx)? {
                Flow::Normal(v) => Ok(Flow::Exit(*handler_id, v)),
                other => Ok(other),
            },
            ExprKind::Panic(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Str(msg)) => Err(Error::new(msg.as_ref()).at(span)),
                Flow::Normal(v) => {
                    Err(Error::new(show_value(self.program, &v, &inner.rep)).at(span))
                }
                other => Ok(other),
            },
            _ => unreachable!(),
        }
    }
}
