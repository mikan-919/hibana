//! Core IR 文字列・UTF-8・数値変換・参照セル・永続配列・構造体・列挙型の評価。

use crate::Evaluator;
use crate::ops::{
    char_from_code_result, float_abs_norm, float_ceil_checked, float_floor_checked,
    float_round_checked, float_sqrt_checked, parse_float_result, parse_int_result,
    str_from_utf8_bytes_result, str_index_of_result, str_slice_val, str_split_val,
    str_to_utf8_bytes_val,
};
use crate::value::{CtxNode, Flow, Value, VecVal, show_value};
use hibana_core::{Expr, ExprKind, LocalId, PhysicalRep};
use hibana_span::{Error, R};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

impl<'a> Evaluator<'a> {
    #[inline(never)]
    pub(crate) fn eval_str_and_data(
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
            ExprKind::StrEndsWith { s, suffix } => {
                let sv = match self.eval_expr(s, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let pv = match self.eval_expr(suffix, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                Ok(Flow::Normal(Value::Bool(sv.ends_with(pv.as_ref()))))
            }
            ExprKind::StrContains { s, needle } => {
                let sv = match self.eval_expr(s, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let nv = match self.eval_expr(needle, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                Ok(Flow::Normal(Value::Bool(sv.contains(nv.as_ref()))))
            }
            ExprKind::StrIndexOf {
                s,
                needle,
                option_enum_id,
            } => {
                let sv = match self.eval_expr(s, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let nv = match self.eval_expr(needle, locals, ctx)? {
                    Flow::Normal(Value::Str(x)) => x,
                    Flow::Normal(_) => return Err(Error::new("String 型が必要です").at(span)),
                    other => return Ok(other),
                };
                Ok(Flow::Normal(str_index_of_result(&sv, &nv, *option_enum_id)))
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
            ExprKind::StrCharFromCode {
                code,
                result_enum_id,
            } => match self.eval_expr(code, locals, ctx)? {
                Flow::Normal(Value::Int(cp)) => {
                    Ok(Flow::Normal(char_from_code_result(cp, *result_enum_id)))
                }
                Flow::Normal(_) => Err(Error::new("整数型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::StrParseInt { s, result_enum_id } => match self.eval_expr(s, locals, ctx)? {
                Flow::Normal(Value::Str(sv)) => {
                    Ok(Flow::Normal(parse_int_result(&sv, *result_enum_id)))
                }
                Flow::Normal(_) => Err(Error::new("String 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::StrParseFloat { s, result_enum_id } => {
                match self.eval_expr(s, locals, ctx)? {
                    Flow::Normal(Value::Str(sv)) => {
                        Ok(Flow::Normal(parse_float_result(&sv, *result_enum_id)))
                    }
                    Flow::Normal(_) => Err(Error::new("String 型が必要です").at(span)),
                    other => Ok(other),
                }
            }
            ExprKind::StrToUtf8Bytes(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Str(sv)) => Ok(Flow::Normal(str_to_utf8_bytes_val(&sv))),
                Flow::Normal(_) => Err(Error::new("String 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::StrFromUtf8Bytes {
                bytes,
                result_enum_id,
            } => match self.eval_expr(bytes, locals, ctx)? {
                Flow::Normal(Value::Vec(xs)) => Ok(Flow::Normal(str_from_utf8_bytes_result(
                    &xs,
                    *result_enum_id,
                ))),
                Flow::Normal(_) => Err(Error::new("Vec 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::IntToFloat(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Int(n)) => Ok(Flow::Normal(Value::Float(n as f64))),
                Flow::Normal(_) => Err(Error::new("整数型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::FloatAbs(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Float(x)) => Ok(Flow::Normal(Value::Float(float_abs_norm(x)))),
                Flow::Normal(_) => Err(Error::new("float 型が必要です").at(span)),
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
            ExprKind::FloatCeil(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Float(x)) => {
                    Ok(Flow::Normal(Value::Int(float_ceil_checked(x, span)?)))
                }
                Flow::Normal(_) => Err(Error::new("float 型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::FloatRound(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Float(x)) => {
                    Ok(Flow::Normal(Value::Int(float_round_checked(x, span)?)))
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
                Ok(Flow::Normal(Value::Vec(VecVal::from_vec(out))))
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
            ExprKind::VecGet { vec, index, .. } => {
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
                let val = usize::try_from(idx)
                    .ok()
                    .and_then(|i| xs.get(i))
                    .ok_or_else(|| Error::new("配列の添字が範囲外").at(span))?;
                Ok(Flow::Normal(val))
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
                Ok(Flow::Normal(Value::Vec(xs.push(v))))
            }
            ExprKind::VecSet {
                vec, index, elem, ..
            } => {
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
                let next = usize::try_from(idx)
                    .ok()
                    .and_then(|i| xs.set_at(i, v))
                    .ok_or_else(|| Error::new("配列の添字が範囲外").at(span))?;
                Ok(Flow::Normal(Value::Vec(next)))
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
}
