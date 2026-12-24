//! 意味論上の型表現 `Ty`、型変数・単相化キー、および記号置換。

use crate::smt::{SymTerm, SymVar};
use hibana_core::{IntRep, PhysicalRep};
use hibana_hir::{EffectParamId, HirEnumId, HirStructId, TypeParamId};
use std::collections::{BTreeSet, HashMap};

/// トレイト要求インスタンス（例: `Logger`, `Fail<String>`）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EffectInst {
    pub trait_id: u32,
    pub type_args: Vec<MonoTypeKey>,
}

/// 意味論上の具体型（または単相化前のパラメータ付き型）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Unit,
    Bool,
    Int,
    Float,
    Str,
    Never,
    /// 未束縛のジェネリック型引数（単相化時に具体 `Ty` へ置換される）。
    Param(TypeParamId),
    Vec(Box<Ty>),
    Ref(Box<Ty>),
    Struct(HirStructId, Vec<Ty>),
    Enum(HirEnumId, Vec<Ty>),
    Fn {
        params: Vec<Ty>,
        ret: Box<Ty>,
        effects: BTreeSet<EffectInst>,
        effect_params: BTreeSet<u32>,
    },
    Refine {
        base: Box<Ty>,
        binder: SymVar,
        pred: SymTerm,
    },
}

/// 単相化インスタンスの識別キー（基底型＋各整数・配列要素の確定物理表現を区別する）。
/// これにより `id<Byte>` (`UInt8`) と `id<int>` (`Int64`)、`Vec<Byte>` (`Uint8Array`) と `Vec<int>` (`Array<BigInt>`) が
/// それぞれ専用の単相化関数・構造体・列挙型へ分離される。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MonoTypeKey {
    Unit,
    Bool,
    Int(IntRep),
    Float,
    Str,
    Never,
    Vec(Box<MonoTypeKey>),
    Ref(Box<MonoTypeKey>),
    Struct(u32, Vec<MonoTypeKey>),
    Enum(u32, Vec<MonoTypeKey>),
    Fn {
        params: Vec<MonoTypeKey>,
        ret: Box<MonoTypeKey>,
        takes_ctx: bool,
    },
}

impl MonoTypeKey {
    pub fn from_ty_and_rep(ty: &Ty, rep: &PhysicalRep) -> Self {
        match (ty.unrefine(), rep) {
            (Ty::Unit, _) => Self::Unit,
            (Ty::Bool, _) => Self::Bool,
            (Ty::Int, PhysicalRep::Int(ir)) => Self::Int(*ir),
            (Ty::Int, _) => Self::Int(IntRep::Int64),
            (Ty::Float, _) => Self::Float,
            (Ty::Str, _) => Self::Str,
            (Ty::Never, _) => Self::Never,
            (Ty::Vec(elem_ty), PhysicalRep::Vec(elem_rep)) => {
                Self::Vec(Box::new(Self::from_ty_and_rep(elem_ty, elem_rep)))
            }
            (Ty::Ref(elem_ty), PhysicalRep::Ref(elem_rep)) => {
                Self::Ref(Box::new(Self::from_ty_and_rep(elem_ty, elem_rep)))
            }
            (Ty::Struct(sid, args), _) => Self::Struct(
                sid.0,
                args.iter()
                    .map(|a| Self::from_ty_and_rep(a, &PhysicalRep::Int(IntRep::Int64)))
                    .collect(),
            ),
            (Ty::Enum(eid, args), _) => Self::Enum(
                eid.0,
                args.iter()
                    .map(|a| Self::from_ty_and_rep(a, &PhysicalRep::Int(IntRep::Int64)))
                    .collect(),
            ),
            (
                Ty::Fn { params, ret, .. },
                PhysicalRep::Fn {
                    params: preps,
                    ret: rrep,
                    takes_ctx,
                },
            ) => Self::Fn {
                params: params
                    .iter()
                    .zip(preps)
                    .map(|(pt, pr)| Self::from_ty_and_rep(pt, pr))
                    .collect(),
                ret: Box::new(Self::from_ty_and_rep(ret, rrep)),
                takes_ctx: *takes_ctx,
            },
            _ => Self::Unit,
        }
    }
}

/// ジェネリック代入環境（型パラメータと効果パラメータの具体値）。
#[derive(Debug, Clone, Default)]
pub struct SubstEnv {
    pub types: HashMap<TypeParamId, Ty>,
    pub effects: HashMap<EffectParamId, BTreeSet<EffectInst>>,
}

impl Ty {
    pub fn unrefine(&self) -> &Ty {
        match self {
            Ty::Refine { base, .. } => base.unrefine(),
            other => other,
        }
    }

    pub fn display_name(
        &self,
        struct_names: &HashMap<HirStructId, String>,
        enum_names: &HashMap<HirEnumId, String>,
    ) -> String {
        match self {
            Ty::Unit => "unit".into(),
            Ty::Bool => "bool".into(),
            Ty::Int => "int".into(),
            Ty::Float => "float".into(),
            Ty::Str => "String".into(),
            Ty::Never => "never".into(),
            Ty::Param(tp) => format!("T#{}", tp.0),
            Ty::Vec(inner) => format!("Vec<{}>", inner.display_name(struct_names, enum_names)),
            Ty::Ref(inner) => format!("Ref<{}>", inner.display_name(struct_names, enum_names)),
            Ty::Struct(sid, args) => {
                let base = struct_names
                    .get(sid)
                    .cloned()
                    .unwrap_or_else(|| format!("Struct#{}", sid.0));
                if args.is_empty() {
                    base
                } else {
                    let parts: Vec<String> = args
                        .iter()
                        .map(|a| a.display_name(struct_names, enum_names))
                        .collect();
                    format!("{base}<{}>", parts.join(", "))
                }
            }
            Ty::Enum(eid, args) => {
                let base = enum_names
                    .get(eid)
                    .cloned()
                    .unwrap_or_else(|| format!("Enum#{}", eid.0));
                if args.is_empty() {
                    base
                } else {
                    let parts: Vec<String> = args
                        .iter()
                        .map(|a| a.display_name(struct_names, enum_names))
                        .collect();
                    format!("{base}<{}>", parts.join(", "))
                }
            }
            Ty::Fn { .. } => "fn".into(),
            Ty::Refine { base, .. } => {
                format!("{}[..]", base.display_name(struct_names, enum_names))
            }
        }
    }
}

/// 型の細分化条件を記号項 `term` に対する事実として収集する。
pub fn collect_type_facts(ty: &Ty, term: &SymTerm, out: &mut Vec<SymTerm>) {
    if let Ty::Refine { base, binder, pred } = ty {
        collect_type_facts(base, term, out);
        out.push(pred.subst(*binder, term));
    }
}

/// 依存細分化引数の記号置換を型内の述語に適用する。
pub fn apply_sym_subst_to_ty(ty: &Ty, substs: &[(SymVar, SymTerm)]) -> Ty {
    match ty {
        Ty::Refine { base, binder, pred } => {
            let mut p = pred.clone();
            for (sv, st) in substs {
                if *sv != *binder {
                    p = p.subst(*sv, st);
                }
            }
            Ty::Refine {
                base: Box::new(apply_sym_subst_to_ty(base, substs)),
                binder: *binder,
                pred: p,
            }
        }
        Ty::Vec(inner) => Ty::Vec(Box::new(apply_sym_subst_to_ty(inner, substs))),
        Ty::Ref(inner) => Ty::Ref(Box::new(apply_sym_subst_to_ty(inner, substs))),
        Ty::Struct(sid, args) => Ty::Struct(
            *sid,
            args.iter()
                .map(|a| apply_sym_subst_to_ty(a, substs))
                .collect(),
        ),
        Ty::Enum(eid, args) => Ty::Enum(
            *eid,
            args.iter()
                .map(|a| apply_sym_subst_to_ty(a, substs))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// 2 つの整数表現の共通最小上位幅を返す。
pub fn join_int_rep(a: IntRep, b: IntRep) -> IntRep {
    a.max(b)
}
