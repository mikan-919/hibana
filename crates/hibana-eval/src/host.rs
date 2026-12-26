//! 外部ホスト関数（`extern`）との値変換と決定論ホストモックレジストリ。

use crate::value::{Value, VecVal};
use hibana_core::{IntRep, PhysicalRep, Program};
use hibana_span::{Error, R, Span};
use std::collections::HashMap;

/// `hibana-eval` とホスト環境（Rust テスト／埋め込みホスト）の間で受け渡す境界値。
#[derive(Debug, Clone, PartialEq)]
pub enum HostValue {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Vec(Vec<HostValue>),
    Struct(Vec<(String, HostValue)>),
    Enum {
        variant_index: usize,
        fields: Vec<HostValue>,
    },
}

/// ホスト提供効果操作の完了状態（通常値または `Env::exit` によるプロセス終了要求）。
#[derive(Debug, Clone, PartialEq)]
pub enum HostEffectOutcome {
    Value(HostValue),
    Exit(i32),
}

type HostFn = Box<dyn Fn(&[HostValue]) -> Result<HostValue, String>>;
type HostEffectFn = Box<dyn Fn(&[HostValue]) -> Result<HostEffectOutcome, String>>;

/// `extern '<module>' { fn <name>(...) }` およびホスト提供ケイパビリティ（`Build::*`, `Fs::*`, `Env::*`）の実装テーブル。
#[derive(Default)]
pub struct HostExterns {
    handlers: HashMap<(String, String), HostFn>,
    effect_handlers: HashMap<String, HostEffectFn>,
}

impl HostExterns {
    pub fn new() -> Self {
        Self::default()
    }

    /// `(module_spec, fn_name)` に対応するホスト関数を登録する。
    pub fn register<F>(
        &mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        handler: F,
    ) -> &mut Self
    where
        F: Fn(&[HostValue]) -> Result<HostValue, String> + 'static,
    {
        self.handlers
            .insert((module.into(), name.into()), Box::new(handler));
        self
    }

    /// `"Trait::method"` 形式の効果操作（`Build::compile`, `Fs::write_bytes` 等）に対する基底ホスト実装を登録する。
    /// ユーザが `with Trait { ... }` で動的ハンドラを被せた場合はそちらが優先される。
    pub fn register_effect<F>(&mut self, op: impl Into<String>, handler: F) -> &mut Self
    where
        F: Fn(&[HostValue]) -> Result<HostValue, String> + 'static,
    {
        self.effect_handlers.insert(
            op.into(),
            Box::new(move |args| handler(args).map(HostEffectOutcome::Value)),
        );
        self
    }

    /// `HostEffectOutcome`（通常値または `Exit(code)`）を返せる効果操作ハンドラを登録する。
    pub fn register_effect_outcome<F>(&mut self, op: impl Into<String>, handler: F) -> &mut Self
    where
        F: Fn(&[HostValue]) -> Result<HostEffectOutcome, String> + 'static,
    {
        self.effect_handlers.insert(op.into(), Box::new(handler));
        self
    }

    pub(crate) fn call_effect(
        &self,
        op: &str,
        args: &[HostValue],
        span: Span,
    ) -> Option<R<HostEffectOutcome>> {
        let f = self.effect_handlers.get(op)?;
        Some(f(args).map_err(|msg| Error::new(msg).at(span)))
    }

    pub(crate) fn call(
        &self,
        module: &str,
        name: &str,
        args: &[HostValue],
        span: Span,
    ) -> R<HostValue> {
        let Some(f) = self.handlers.get(&(module.to_string(), name.to_string())) else {
            let label = if module.is_empty() {
                name.to_string()
            } else {
                format!("{module}::{name}")
            };
            return Err(
                Error::new(format!("外部関数 {label} のホスト実装が登録されていません")).at(span),
            );
        };
        f(args).map_err(|msg| Error::new(msg).at(span))
    }
}

pub(crate) fn value_to_host(
    program: &Program,
    val: &Value,
    rep: &PhysicalRep,
    span: Span,
) -> R<HostValue> {
    match (val, rep) {
        (Value::Unit, PhysicalRep::Unit) => Ok(HostValue::Unit),
        (Value::Bool(b), PhysicalRep::Bool) => Ok(HostValue::Bool(*b)),
        (Value::Int(n), PhysicalRep::Int(_)) => Ok(HostValue::Int(*n)),
        (Value::Float(x), PhysicalRep::Float64) => Ok(HostValue::Float(*x)),
        (Value::Str(s), PhysicalRep::Str) => Ok(HostValue::Str(s.to_string())),
        (Value::Vec(items), PhysicalRep::Vec(elem_rep)) => items.with_slice(|slice| {
            let mut out = Vec::with_capacity(slice.len());
            for item in slice {
                out.push(value_to_host(program, item, elem_rep, span)?);
            }
            Ok(HostValue::Vec(out))
        }),
        (Value::Struct { struct_id, fields }, PhysicalRep::Struct(_)) => {
            let def = program
                .struct_def(*struct_id)
                .ok_or_else(|| Error::new("未定義の構造体 ID").at(span))?;
            let mut out = Vec::with_capacity(fields.len());
            for (v, (fname, frep)) in fields.iter().zip(&def.fields) {
                out.push((fname.clone(), value_to_host(program, v, frep, span)?));
            }
            Ok(HostValue::Struct(out))
        }
        (
            Value::Enum {
                enum_id,
                variant_index,
                fields,
            },
            PhysicalRep::Enum(_),
        ) => {
            let def = program
                .enum_def(*enum_id)
                .ok_or_else(|| Error::new("未定義の列挙型 ID").at(span))?;
            let vdef = def
                .variants
                .get(*variant_index)
                .ok_or_else(|| Error::new("バリアント番号が範囲外です").at(span))?;
            let mut out = Vec::with_capacity(fields.len());
            for (v, frep) in fields.iter().zip(&vdef.fields) {
                out.push(value_to_host(program, v, frep, span)?);
            }
            Ok(HostValue::Enum {
                variant_index: *variant_index,
                fields: out,
            })
        }
        _ => Err(Error::new("extern 境界で未対応の引数型です").at(span)),
    }
}

pub(crate) fn host_to_value(
    program: &Program,
    hval: HostValue,
    rep: &PhysicalRep,
    span: Span,
) -> R<Value> {
    match (hval, rep) {
        (HostValue::Unit, PhysicalRep::Unit) => Ok(Value::Unit),
        (HostValue::Bool(b), PhysicalRep::Bool) => Ok(Value::Bool(b)),
        (HostValue::Int(n), PhysicalRep::Int(irep)) => {
            if !irep.contains(n) {
                return Err(Error::new("オーバーフロー").at(span));
            }
            Ok(Value::Int(n))
        }
        (HostValue::Float(x), PhysicalRep::Float64) => {
            if !x.is_finite() {
                return Err(Error::new("float の演算結果が有限でない").at(span));
            }
            Ok(Value::Float(x))
        }
        (HostValue::Str(s), PhysicalRep::Str) => Ok(Value::Str(s.into())),
        (HostValue::Vec(items), PhysicalRep::Vec(elem_rep)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(host_to_value(program, item, elem_rep, span)?);
            }
            Ok(Value::Vec(VecVal::from_vec(out)))
        }
        (HostValue::Struct(entries), PhysicalRep::Struct(sid)) => {
            let def = program
                .struct_def(*sid)
                .ok_or_else(|| Error::new("未定義の構造体 ID").at(span))?;
            if entries.len() != def.fields.len() {
                return Err(
                    Error::new("外部関数の戻り値構造体のフィールド数が一致しません").at(span),
                );
            }
            let mut vals = Vec::with_capacity(def.fields.len());
            for (fname, frep) in &def.fields {
                let Some((_, fv)) = entries.iter().find(|(k, _)| k == fname) else {
                    return Err(Error::new(format!(
                        "外部関数の戻り値にフィールド {fname} がありません"
                    ))
                    .at(span));
                };
                vals.push(host_to_value(program, fv.clone(), frep, span)?);
            }
            Ok(Value::Struct {
                struct_id: *sid,
                fields: vals.into(),
            })
        }
        (
            HostValue::Enum {
                variant_index,
                fields,
            },
            PhysicalRep::Enum(eid),
        ) => {
            let def = program
                .enum_def(*eid)
                .ok_or_else(|| Error::new("未定義の列挙型 ID").at(span))?;
            let Some(vdef) = def.variants.get(variant_index) else {
                return Err(Error::new("外部関数の戻り値バリアント番号が範囲外です").at(span));
            };
            if fields.len() != vdef.fields.len() {
                return Err(
                    Error::new("外部関数の戻り値バリアントのフィールド数が一致しません").at(span),
                );
            }
            let mut vals = Vec::with_capacity(fields.len());
            for (fv, frep) in fields.into_iter().zip(&vdef.fields) {
                vals.push(host_to_value(program, fv, frep, span)?);
            }
            Ok(Value::Enum {
                enum_id: *eid,
                variant_index,
                fields: vals.into(),
            })
        }
        (_, PhysicalRep::Int(IntRep::Int64)) => {
            Err(Error::new("外部関数の戻り値が int ではありません").at(span))
        }
        _ => Err(Error::new("外部関数の戻り値型が宣言と一致しません").at(span)),
    }
}
