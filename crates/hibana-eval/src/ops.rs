//! 評価器の純粋値演算・文字列化・構造等値ヘルパ。

use crate::Value;
use hibana_core::EnumId;
use hibana_span::{Error, R, Span};
use std::rc::Rc;

pub(crate) fn values_deep_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Unit, Value::Unit) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Ref(x), Value::Ref(y)) => Rc::ptr_eq(x, y),
        (Value::Vec(xs), Value::Vec(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| values_deep_eq(x, y))
        }
        (
            Value::Struct {
                struct_id: s1,
                fields: f1,
            },
            Value::Struct {
                struct_id: s2,
                fields: f2,
            },
        ) => {
            s1 == s2
                && f1.len() == f2.len()
                && f1.iter().zip(f2.iter()).all(|(x, y)| values_deep_eq(x, y))
        }
        (
            Value::Enum {
                enum_id: e1,
                variant_index: v1,
                fields: f1,
            },
            Value::Enum {
                enum_id: e2,
                variant_index: v2,
                fields: f2,
            },
        ) => {
            e1 == e2
                && v1 == v2
                && f1.len() == f2.len()
                && f1.iter().zip(f2.iter()).all(|(x, y)| values_deep_eq(x, y))
        }
        _ => false,
    }
}

/// 64bit 境界検査付き整数べき乗（大指数 `1 ** N`, `-1 ** N`, `0 ** N` も O(1) で処理）。
pub(crate) fn ipow64(base: i64, exp: i64, span: Span) -> R<i64> {
    if exp < 0 {
        return Err(Error::new("負の指数").at(span));
    }
    if exp == 0 || base == 1 {
        return Ok(1);
    }
    if base == -1 {
        return Ok(if exp % 2 == 0 { 1 } else { -1 });
    }
    if base == 0 {
        return Ok(0);
    }
    let mut acc: i64 = 1;
    let mut b: i64 = base;
    let mut e: u64 = exp as u64;
    while e > 0 {
        if (e & 1) == 1 {
            acc = acc
                .checked_mul(b)
                .ok_or_else(|| Error::new("オーバーフロー").at(span))?;
        }
        e >>= 1;
        if e > 0 {
            b = b
                .checked_mul(b)
                .ok_or_else(|| Error::new("オーバーフロー").at(span))?;
        }
    }
    Ok(acc)
}

pub(crate) fn str_split_val(s: &str, sep: &str) -> Value {
    let parts: Vec<Value> = if sep.is_empty() {
        s.chars()
            .map(|c| Value::Str(c.to_string().into()))
            .collect()
    } else {
        s.split(sep).map(|p| Value::Str(p.into())).collect()
    };
    Value::Vec(parts.into())
}

pub(crate) fn str_slice_val(s: &str, start: i64, end: i64, span: Span) -> R<Value> {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len() as i64;
    if start < 0 || end < start || end > len {
        return Err(Error::new("slice の範囲外").at(span));
    }
    let sub: String = chars[start as usize..end as usize].iter().collect();
    Ok(Value::Str(sub.into()))
}

pub(crate) fn parse_int_result(s: &str, result_enum_id: EnumId) -> Value {
    let parsed = parse_strict_i64(s);
    match parsed {
        Some(n) => Value::Enum {
            enum_id: result_enum_id,
            variant_index: 0,
            fields: vec![Value::Int(n)].into(),
        },
        None => Value::Enum {
            enum_id: result_enum_id,
            variant_index: 1,
            fields: vec![Value::Str("整数として読めない".into())].into(),
        },
    }
}

fn parse_strict_i64(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s == "-0" || digits.bytes().all(|b| b == b'0') {
        return Some(0);
    }
    s.parse::<i64>().ok()
}

pub(crate) fn float_sqrt_checked(x: f64, span: Span) -> R<f64> {
    if x < 0.0 {
        return Err(Error::new("sqrt の引数が負").at(span));
    }
    let r = x.sqrt();
    if !r.is_finite() {
        return Err(Error::new("float の演算結果が有限でない").at(span));
    }
    Ok(r)
}

pub(crate) fn float_floor_checked(x: f64, span: Span) -> R<i64> {
    let f = x.floor();
    if !f.is_finite() || f < -9_223_372_036_854_775_808.0 || f >= 9_223_372_036_854_775_808.0 {
        return Err(Error::new("オーバーフロー").at(span));
    }
    Ok(f as i64)
}

/// JS の `$numstr` と 100% 同一の十進表記（指数表記なし、`-0.0` は `"-0"`）。
pub fn format_float(v: f64) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    let s = format!("{v}");
    if !s.contains('e') && !s.contains('E') {
        return s;
    }
    let lower = s.to_ascii_lowercase();
    let (mantissa, exp_str) = lower.split_once('e').unwrap_or((&lower, "0"));
    let exp: isize = exp_str.parse().unwrap_or(0);
    let sign = if v < 0.0 { "-" } else { "" };
    let unsigned = mantissa.strip_prefix('-').unwrap_or(mantissa);
    let dot_idx = unsigned.find('.').unwrap_or(unsigned.len());
    let digits: String = unsigned.chars().filter(|&c| c != '.').collect();
    let point = dot_idx as isize + exp;
    if point <= 0 {
        format!("{sign}0.{}{digits}", "0".repeat((-point) as usize))
    } else if point as usize >= digits.len() {
        format!(
            "{sign}{digits}{}",
            "0".repeat(point as usize - digits.len())
        )
    } else {
        let p = point as usize;
        format!("{sign}{}.{}", &digits[..p], &digits[p..])
    }
}

/// 配列や構造体の内部要素として表示する二重引用符付き文字列エスケープ。
pub(crate) fn quote_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{000c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) <= 0x1f || (0x7f..=0x9f).contains(&(c as u32)) => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
