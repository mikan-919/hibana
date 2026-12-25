//! 評価器の実行時値 (`Value`)、容量末尾予約付き永続配列 (`VecVal`)、`with` 文脈 (`CtxNode`)。

use crate::ops::{format_float, quote_str};
use hibana_core::{
    Block, CONSOLE_PRINTLN_OP, EffectOpId, EnumId, HandlerId, IntRep, LocalId, PhysicalRep,
    Program, STDERR_EPRINTLN_OP, StructId,
};
use std::cell::RefCell;
use std::rc::Rc;

/// 容量末尾予約（Capacity Tail-Claim）付きの値意味論・永続配列。
///
/// 共有バッファ `buf` の確定長 `buf.borrow().len()` が自身の `len` と一致するとき、
/// まだどの分岐も `len` 番目以降のスロットを使用していないため、再確保・コピーなしで
/// `O(1)` 償却追記できる。古い `VecVal` は自身の `len` スライスのみを参照するため不変性が保たれる。
#[derive(Debug, Clone)]
pub(crate) struct VecVal {
    buf: Rc<RefCell<Vec<Value>>>,
    len: usize,
}

impl VecVal {
    pub(crate) fn from_vec(items: Vec<Value>) -> Self {
        let len = items.len();
        Self {
            buf: Rc::new(RefCell::new(items)),
            len,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn get(&self, idx: usize) -> Option<Value> {
        if idx >= self.len {
            return None;
        }
        Some(self.buf.borrow()[idx].clone())
    }

    pub(crate) fn to_vec_slice(&self) -> Vec<Value> {
        self.buf.borrow()[..self.len].to_vec()
    }

    pub(crate) fn with_slice<T>(&self, f: impl FnOnce(&[Value]) -> T) -> T {
        let guard = self.buf.borrow();
        f(&guard[..self.len])
    }

    pub(crate) fn push(&self, elem: Value) -> Self {
        {
            let mut guard = self.buf.borrow_mut();
            if guard.len() == self.len {
                if guard.capacity() == self.len {
                    let target_cap = self.len.saturating_mul(2).max(8);
                    guard.reserve(target_cap - self.len);
                }
                guard.push(elem);
                return Self {
                    buf: Rc::clone(&self.buf),
                    len: self.len + 1,
                };
            }
        }
        let target_cap = (self.len + 1).saturating_mul(2).max(8);
        let mut next = Vec::with_capacity(target_cap);
        next.extend_from_slice(&self.buf.borrow()[..self.len]);
        next.push(elem);
        Self {
            buf: Rc::new(RefCell::new(next)),
            len: self.len + 1,
        }
    }

    pub(crate) fn set_at(&self, idx: usize, elem: Value) -> Option<Self> {
        if idx >= self.len {
            return None;
        }
        let mut next = self.to_vec_slice();
        next[idx] = elem;
        Some(Self::from_vec(next))
    }
}

/// 実行時の値。
#[derive(Debug, Clone)]
pub(crate) enum Value {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Rc<str>),
    Vec(VecVal),
    Ref(Rc<RefCell<Value>>),
    Struct {
        struct_id: StructId,
        fields: Rc<[Value]>,
    },
    Enum {
        enum_id: EnumId,
        variant_index: usize,
        fields: Rc<[Value]>,
    },
    Closure(Rc<ClosureVal>),
}

#[derive(Debug, Clone)]
pub(crate) struct ClosureVal {
    pub(crate) captured: Vec<(LocalId, Value)>,
    pub(crate) params: Vec<LocalId>,
    pub(crate) takes_ctx: bool,
    pub(crate) body: Block,
}

/// `with` ハンドラ文脈の 1 ノード（内側から外側の連結リスト）。
#[derive(Debug, Clone)]
pub(crate) enum CtxNode {
    RootConsole,
    Arm {
        op: EffectOpId,
        outer_ctx: Option<Rc<CtxNode>>,
        captured: Vec<(LocalId, Value)>,
        params: Vec<LocalId>,
        body: Block,
    },
    Link {
        head: Rc<CtxNode>,
        tail: Option<Rc<CtxNode>>,
    },
}

/// 制御フローの伝播状態。
pub(crate) enum Flow {
    Normal(Value),
    Return(Value),
    Break,
    Continue,
    Exit(HandlerId, Value),
    ProcessExit(i32),
}

pub(crate) fn lookup_ctx(ctx: &Option<Rc<CtxNode>>, target: &EffectOpId) -> Option<Rc<CtxNode>> {
    let mut cur = ctx.clone();
    while let Some(node) = cur {
        match node.as_ref() {
            CtxNode::Link { head, tail } => {
                if let Some(hit) = match_single_ctx(head, target) {
                    return Some(hit);
                }
                cur = tail.clone();
            }
            _ => return match_single_ctx(&node, target),
        }
    }
    None
}

fn match_single_ctx(node: &Rc<CtxNode>, target: &EffectOpId) -> Option<Rc<CtxNode>> {
    match node.as_ref() {
        CtxNode::RootConsole
            if target.0 == CONSOLE_PRINTLN_OP || target.0 == STDERR_EPRINTLN_OP =>
        {
            Some(node.clone())
        }
        CtxNode::Arm { op, .. } if op == target => Some(node.clone()),
        _ => None,
    }
}

pub(crate) fn show_value(program: &Program, val: &Value, rep: &PhysicalRep) -> String {
    match (val, rep) {
        (Value::Unit, _) => "()".into(),
        (Value::Bool(b), _) => b.to_string(),
        (Value::Int(n), _) => n.to_string(),
        (Value::Float(x), _) => format_float(*x),
        (Value::Str(s), _) => quote_str(s),
        (Value::Closure(_), _) => "<fn>".into(),
        (Value::Ref(_), _) => "<ref>".into(),
        (Value::Vec(items), PhysicalRep::Vec(elem_rep)) => items.with_slice(|slice| {
            let parts: Vec<String> = slice
                .iter()
                .map(|item| show_value(program, item, elem_rep))
                .collect();
            format!("[{}]", parts.join(", "))
        }),
        (Value::Vec(items), _) => items.with_slice(|slice| {
            let parts: Vec<String> = slice
                .iter()
                .map(|item| show_value(program, item, &PhysicalRep::Int(IntRep::Int64)))
                .collect();
            format!("[{}]", parts.join(", "))
        }),
        (Value::Struct { struct_id, fields }, _) => {
            let Some(def) = program.struct_def(*struct_id) else {
                return "<struct>".into();
            };
            if def.is_tuple {
                let parts: Vec<String> = fields
                    .iter()
                    .zip(&def.fields)
                    .map(|(v, (_, f_rep))| show_value(program, v, f_rep))
                    .collect();
                format!("{}({})", def.name, parts.join(", "))
            } else if def.fields.is_empty() {
                format!("{} {{}}", def.name)
            } else {
                let parts: Vec<String> = fields
                    .iter()
                    .zip(&def.fields)
                    .map(|(v, (fname, f_rep))| {
                        format!("{fname}: {}", show_value(program, v, f_rep))
                    })
                    .collect();
                format!("{} {{ {} }}", def.name, parts.join(", "))
            }
        }
        (
            Value::Enum {
                enum_id,
                variant_index,
                fields,
            },
            _,
        ) => {
            let Some(edef) = program.enum_def(*enum_id) else {
                return "<enum>".into();
            };
            let Some(vdef) = edef.variants.get(*variant_index) else {
                return "<enum-variant>".into();
            };
            if vdef.fields.is_empty() {
                vdef.name.clone()
            } else {
                let parts: Vec<String> = fields
                    .iter()
                    .zip(&vdef.fields)
                    .map(|(v, frep)| show_value(program, v, frep))
                    .collect();
                format!("{}({})", vdef.name, parts.join(", "))
            }
        }
    }
}
