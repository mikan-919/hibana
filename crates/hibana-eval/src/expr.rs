//! Core IR 式の直接評価ディスパッチと算術・比較演算。

use crate::Evaluator;
use crate::ops::{ipow64, values_deep_eq};
use crate::value::{CtxNode, Flow, Value};
use hibana_core::{
    CmpOp, Expr, ExprKind, FloatBinOp, IntBinOp, IntBitOp, Lit, LocalId, OverflowMode,
};
use hibana_span::{Error, R};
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
            | ExprKind::IntBitNot(_)
            | ExprKind::IntU8Mask(_)
            | ExprKind::FloatNeg(_)
            | ExprKind::Not(_)
            | ExprKind::IntBin { .. }
            | ExprKind::IntBitBin { .. }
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
            | ExprKind::StrEndsWith { .. }
            | ExprKind::StrContains { .. }
            | ExprKind::StrIndexOf { .. }
            | ExprKind::StrChars(_)
            | ExprKind::StrCode(_)
            | ExprKind::StrCharFromCode { .. }
            | ExprKind::StrParseInt { .. }
            | ExprKind::StrParseFloat { .. }
            | ExprKind::StrToUtf8Bytes(_)
            | ExprKind::StrFromUtf8Bytes { .. }
            | ExprKind::IntToFloat(_)
            | ExprKind::FloatAbs(_)
            | ExprKind::FloatSqrt(_)
            | ExprKind::FloatFloor(_)
            | ExprKind::FloatCeil(_)
            | ExprKind::FloatRound(_)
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
            ExprKind::IntBitNot(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Int(n)) => Ok(Flow::Normal(Value::Int(!n))),
                Flow::Normal(_) => Err(Error::new("整数型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::IntU8Mask(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Int(n)) => Ok(Flow::Normal(Value::Int(n & 0xFF))),
                Flow::Normal(_) => Err(Error::new("整数型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::IntBitBin { op, lhs, rhs } => {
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
                let sh = (b as u32) & 63;
                let r = match op {
                    IntBitOp::And => a & b,
                    IntBitOp::Or => a | b,
                    IntBitOp::Xor => a ^ b,
                    IntBitOp::Shl => ((a as u64).wrapping_shl(sh)) as i64,
                    IntBitOp::ShrU => ((a as u64).wrapping_shr(sh)) as i64,
                    IntBitOp::Sar => a.wrapping_shr(sh),
                    IntBitOp::WrappingAdd => a.wrapping_add(b),
                    IntBitOp::WrappingSub => a.wrapping_sub(b),
                    IntBitOp::WrappingMul => a.wrapping_mul(b),
                };
                Ok(Flow::Normal(Value::Int(r)))
            }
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
}
