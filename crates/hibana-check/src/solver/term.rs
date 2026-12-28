//! 無限精度の記号整数・浮動小数点・論理項 (`SymTerm`) と代数的簡約。

use hibana_core::CmpOp;
use std::rc::Rc;

/// 記号変数の識別子（SSA バージョン管理済み）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymVar(pub u32);

/// 細分化型と区間証明のための無限精度記号項。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SymTerm {
    Int(i128),
    /// IEEE 754 `f64` のビット列を保持する浮動小数点定数（`Eq`/`Hash` のため `u64` ビット表現）。
    FloatBits(u64),
    Bool(bool),
    Str(Rc<str>),
    Var(SymVar),
    /// `float` ソートを持つ記号変数（有理数ソルバで実数線形制約として検証）。
    FloatVar(SymVar),
    /// 配列・文字列・コレクションの長さ（常に `0 <= len(x)`）。
    Len(Rc<SymTerm>),
    /// 列挙型値のバリアント名タグ（`x.tag()`）。
    VariantTag(Rc<SymTerm>),
    Field(Rc<SymTerm>, String),
    /// 未解釈純粋関数適用（同一引数に対する合同性 `a == b => f(a) == f(b)` を保持）。
    App(String, Vec<SymTerm>),
    Neg(Rc<SymTerm>),
    Not(Rc<SymTerm>),
    Add(Rc<SymTerm>, Rc<SymTerm>),
    Sub(Rc<SymTerm>, Rc<SymTerm>),
    Mul(Rc<SymTerm>, Rc<SymTerm>),
    Cmp(CmpOp, Rc<SymTerm>, Rc<SymTerm>),
    And(Rc<SymTerm>, Rc<SymTerm>),
    Or(Rc<SymTerm>, Rc<SymTerm>),
    /// 静的に追跡しない実行時呼び出し等（呼び出しごとに一意）。
    Opaque(u32),
}

impl SymTerm {
    pub fn float(x: f64) -> SymTerm {
        let norm = if x == 0.0 { 0.0 } else { x };
        SymTerm::FloatBits(norm.to_bits())
    }

    #[allow(clippy::should_implement_trait)]
    pub fn neg(x: SymTerm) -> SymTerm {
        match x {
            SymTerm::Int(n) => match n.checked_neg() {
                Some(v) => SymTerm::Int(v),
                None => SymTerm::Neg(Rc::new(SymTerm::Int(n))),
            },
            SymTerm::FloatBits(bits) => SymTerm::float(-f64::from_bits(bits)),
            SymTerm::Neg(inner) => (*inner).clone(),
            other => SymTerm::Neg(Rc::new(other)),
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn not(x: SymTerm) -> SymTerm {
        match x {
            SymTerm::Bool(b) => SymTerm::Bool(!b),
            SymTerm::Not(inner) => (*inner).clone(),
            SymTerm::Cmp(op, a, b) => {
                let flipped = match op {
                    CmpOp::Eq => CmpOp::Ne,
                    CmpOp::Ne => CmpOp::Eq,
                    CmpOp::Lt => CmpOp::Ge,
                    CmpOp::Le => CmpOp::Gt,
                    CmpOp::Gt => CmpOp::Le,
                    CmpOp::Ge => CmpOp::Lt,
                };
                SymTerm::cmp(flipped, (*a).clone(), (*b).clone())
            }
            other => SymTerm::Not(Rc::new(other)),
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn add(a: SymTerm, b: SymTerm) -> SymTerm {
        match (&a, &b) {
            (SymTerm::Int(x), SymTerm::Int(y)) => {
                if let Some(s) = x.checked_add(*y) {
                    return SymTerm::Int(s);
                }
            }
            (_, SymTerm::Int(0)) => return a,
            (SymTerm::Int(0), _) => return b,
            _ => {}
        }
        SymTerm::Add(Rc::new(a), Rc::new(b))
    }

    #[allow(clippy::should_implement_trait)]
    pub fn sub(a: SymTerm, b: SymTerm) -> SymTerm {
        match (&a, &b) {
            (SymTerm::Int(x), SymTerm::Int(y)) => {
                if let Some(d) = x.checked_sub(*y) {
                    return SymTerm::Int(d);
                }
            }
            (_, SymTerm::Int(0)) => return a,
            _ if a == b => return SymTerm::Int(0),
            _ => {}
        }
        SymTerm::Sub(Rc::new(a), Rc::new(b))
    }

    #[allow(clippy::should_implement_trait)]
    pub fn mul(a: SymTerm, b: SymTerm) -> SymTerm {
        match (&a, &b) {
            (SymTerm::Int(x), SymTerm::Int(y)) => {
                if let Some(p) = x.checked_mul(*y) {
                    return SymTerm::Int(p);
                }
            }
            (SymTerm::Int(0), _) | (_, SymTerm::Int(0)) => return SymTerm::Int(0),
            (_, SymTerm::Int(1)) => return a,
            (SymTerm::Int(1), _) => return b,
            _ => {}
        }
        SymTerm::Mul(Rc::new(a), Rc::new(b))
    }

    /// 比較は `Gt` / `Ge` を `Lt` / `Le` に正規化する。
    pub fn cmp(op: CmpOp, a: SymTerm, b: SymTerm) -> SymTerm {
        match (op, &a, &b) {
            (op, SymTerm::Int(x), SymTerm::Int(y)) => {
                let r = match op {
                    CmpOp::Eq => x == y,
                    CmpOp::Ne => x != y,
                    CmpOp::Lt => x < y,
                    CmpOp::Le => x <= y,
                    CmpOp::Gt => x > y,
                    CmpOp::Ge => x >= y,
                };
                return SymTerm::Bool(r);
            }
            (op, SymTerm::FloatBits(bx), SymTerm::FloatBits(by)) => {
                let x = f64::from_bits(*bx);
                let y = f64::from_bits(*by);
                let r = match op {
                    CmpOp::Eq => x == y,
                    CmpOp::Ne => x != y,
                    CmpOp::Lt => x < y,
                    CmpOp::Le => x <= y,
                    CmpOp::Gt => x > y,
                    CmpOp::Ge => x >= y,
                };
                return SymTerm::Bool(r);
            }
            (op, SymTerm::Str(x), SymTerm::Str(y)) => {
                let r = match op {
                    CmpOp::Eq => x == y,
                    CmpOp::Ne => x != y,
                    CmpOp::Lt => x < y,
                    CmpOp::Le => x <= y,
                    CmpOp::Gt => x > y,
                    CmpOp::Ge => x >= y,
                };
                return SymTerm::Bool(r);
            }
            (CmpOp::Eq | CmpOp::Le | CmpOp::Ge, _, _) if a == b => return SymTerm::Bool(true),
            (CmpOp::Ne | CmpOp::Lt | CmpOp::Gt, _, _) if a == b => return SymTerm::Bool(false),
            _ => {}
        }
        match op {
            CmpOp::Gt => SymTerm::Cmp(CmpOp::Lt, Rc::new(b), Rc::new(a)),
            CmpOp::Ge => SymTerm::Cmp(CmpOp::Le, Rc::new(b), Rc::new(a)),
            _ => SymTerm::Cmp(op, Rc::new(a), Rc::new(b)),
        }
    }

    pub fn and(a: SymTerm, b: SymTerm) -> SymTerm {
        match (&a, &b) {
            (SymTerm::Bool(false), _) | (_, SymTerm::Bool(false)) => SymTerm::Bool(false),
            (SymTerm::Bool(true), _) => b,
            (_, SymTerm::Bool(true)) => a,
            _ if a == b => a,
            _ => SymTerm::And(Rc::new(a), Rc::new(b)),
        }
    }

    pub fn or(a: SymTerm, b: SymTerm) -> SymTerm {
        match (&a, &b) {
            (SymTerm::Bool(true), _) | (_, SymTerm::Bool(true)) => SymTerm::Bool(true),
            (SymTerm::Bool(false), _) => b,
            (_, SymTerm::Bool(false)) => a,
            _ if a == b => a,
            _ => SymTerm::Or(Rc::new(a), Rc::new(b)),
        }
    }

    /// 項中の `target` 記号変数を `replacement` で置換し簡約する。
    pub fn subst(&self, target: SymVar, replacement: &SymTerm) -> SymTerm {
        match self {
            SymTerm::Var(v) | SymTerm::FloatVar(v) if *v == target => replacement.clone(),
            SymTerm::Int(_)
            | SymTerm::FloatBits(_)
            | SymTerm::Bool(_)
            | SymTerm::Str(_)
            | SymTerm::Var(_)
            | SymTerm::FloatVar(_)
            | SymTerm::Opaque(_) => self.clone(),
            SymTerm::Len(x) => match x.subst(target, replacement) {
                SymTerm::Str(s) => SymTerm::Int(s.chars().count() as i128),
                other => SymTerm::Len(Rc::new(other)),
            },
            SymTerm::VariantTag(x) => SymTerm::VariantTag(Rc::new(x.subst(target, replacement))),
            SymTerm::Field(x, f) => {
                SymTerm::Field(Rc::new(x.subst(target, replacement)), f.clone())
            }
            SymTerm::App(name, args) => SymTerm::App(
                name.clone(),
                args.iter().map(|a| a.subst(target, replacement)).collect(),
            ),
            SymTerm::Neg(x) => SymTerm::neg(x.subst(target, replacement)),
            SymTerm::Not(x) => SymTerm::not(x.subst(target, replacement)),
            SymTerm::Add(a, b) => {
                SymTerm::add(a.subst(target, replacement), b.subst(target, replacement))
            }
            SymTerm::Sub(a, b) => {
                SymTerm::sub(a.subst(target, replacement), b.subst(target, replacement))
            }
            SymTerm::Mul(a, b) => {
                SymTerm::mul(a.subst(target, replacement), b.subst(target, replacement))
            }
            SymTerm::Cmp(op, a, b) => SymTerm::cmp(
                *op,
                a.subst(target, replacement),
                b.subst(target, replacement),
            ),
            SymTerm::And(a, b) => {
                SymTerm::and(a.subst(target, replacement), b.subst(target, replacement))
            }
            SymTerm::Or(a, b) => {
                SymTerm::or(a.subst(target, replacement), b.subst(target, replacement))
            }
        }
    }

    /// 項に含まれるすべての `Len(...)` 部分項を収集する（`0 <= len(x)` 公理注入用）。
    pub(crate) fn collect_lens(&self, out: &mut Vec<SymTerm>) {
        match self {
            SymTerm::Len(x) => {
                if !out.contains(self) {
                    out.push(self.clone());
                }
                x.collect_lens(out);
            }
            SymTerm::VariantTag(x) | SymTerm::Field(x, _) | SymTerm::Neg(x) | SymTerm::Not(x) => {
                x.collect_lens(out);
            }
            SymTerm::App(_, args) => {
                for a in args {
                    a.collect_lens(out);
                }
            }
            SymTerm::Add(a, b)
            | SymTerm::Sub(a, b)
            | SymTerm::Mul(a, b)
            | SymTerm::Cmp(_, a, b)
            | SymTerm::And(a, b)
            | SymTerm::Or(a, b) => {
                a.collect_lens(out);
                b.collect_lens(out);
            }
            SymTerm::Int(_)
            | SymTerm::FloatBits(_)
            | SymTerm::Bool(_)
            | SymTerm::Str(_)
            | SymTerm::Var(_)
            | SymTerm::FloatVar(_)
            | SymTerm::Opaque(_) => {}
        }
    }
}

pub(crate) fn is_str_term(t: &SymTerm) -> bool {
    matches!(t, SymTerm::Str(_) | SymTerm::VariantTag(_))
}

pub(crate) fn is_real_term(t: &SymTerm) -> bool {
    match t {
        SymTerm::FloatBits(_) | SymTerm::FloatVar(_) => true,
        SymTerm::Neg(x) => is_real_term(x),
        SymTerm::Add(a, b) | SymTerm::Sub(a, b) | SymTerm::Mul(a, b) => {
            is_real_term(a) || is_real_term(b)
        }
        _ => false,
    }
}

pub(crate) fn is_bool_term(t: &SymTerm) -> bool {
    matches!(
        t,
        SymTerm::Bool(_) | SymTerm::Not(_) | SymTerm::And(..) | SymTerm::Or(..) | SymTerm::Cmp(..)
    )
}
