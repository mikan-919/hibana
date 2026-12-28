//! `std::json` エンコーダ・デコーダ共通の型検証・正規化キャッシュキー・Core IR 構築ヘルパー。

use crate::decl::GlobalCtx;
use crate::smt::{SymTerm, SymVar};
use crate::ty::{CanonTy, MonoTypeKey, SubstEnv, Ty};
use hibana_core::{
    CmpOp, EnumId, Expr, ExprKind, IntBinOp, IntRep, Lit, LocalId, OverflowMode, PhysicalRep, Stmt,
    StructId,
};
use hibana_hir::{HirEnumId, HirType, HirTypeKind};
use hibana_span::{Error, R, Span};
use std::collections::HashSet;

#[derive(Clone)]
pub(crate) struct JsonCoreMeta {
    pub jv_hir_id: HirEnumId,
    pub jv_core_id: EnumId,
    pub jv_rep: PhysicalRep,
    pub pair_core_id: StructId,
    pub pair_rep: PhysicalRep,
}

pub(crate) fn i64_rep() -> PhysicalRep {
    PhysicalRep::Int(IntRep::Int64)
}

pub(crate) fn ir_local(id: LocalId, rep: PhysicalRep, span: Span) -> Expr {
    Expr::new(ExprKind::Local(id), rep, span)
}

pub(crate) fn ir_int(n: i64, span: Span) -> Expr {
    Expr::new(ExprKind::Lit(Lit::Int(n)), i64_rep(), span)
}

pub(crate) fn ir_str(s: impl Into<String>, span: Span) -> Expr {
    Expr::new(ExprKind::Lit(Lit::Str(s.into())), PhysicalRep::Str, span)
}

pub(crate) fn ir_bool(b: bool, span: Span) -> Expr {
    Expr::new(ExprKind::Lit(Lit::Bool(b)), PhysicalRep::Bool, span)
}

pub(crate) fn ir_cat(a: Expr, b: Expr, span: Span) -> Expr {
    Expr::new(
        ExprKind::StrConcat(Box::new(a), Box::new(b)),
        PhysicalRep::Str,
        span,
    )
}

pub(crate) fn ir_cats(mut parts: Vec<Expr>, span: Span) -> Expr {
    if parts.is_empty() {
        return ir_str("", span);
    }
    let first = parts.remove(0);
    parts
        .into_iter()
        .fold(first, |acc, next| ir_cat(acc, next, span))
}

pub(crate) fn ir_to_str(e: Expr, span: Span) -> Expr {
    Expr::new(ExprKind::ToString(Box::new(e)), PhysicalRep::Str, span)
}

pub(crate) fn ir_let(
    id: LocalId,
    name: &str,
    mutable: bool,
    rep: PhysicalRep,
    init: Expr,
    span: Span,
) -> Stmt {
    Stmt::Let {
        id,
        name: name.into(),
        mutable,
        rep,
        init,
        span,
    }
}

pub(crate) fn ir_assign(target: LocalId, value: Expr, span: Span) -> Stmt {
    Stmt::Assign {
        target,
        value,
        span,
    }
}

pub(crate) fn ir_lt(lhs: Expr, rhs: Expr, span: Span) -> Expr {
    Expr::new(
        ExprKind::IntCmp {
            op: CmpOp::Lt,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            operand_rep: IntRep::Int64,
        },
        PhysicalRep::Bool,
        span,
    )
}

pub(crate) fn ir_ne_int(lhs: Expr, rhs: Expr, span: Span) -> Expr {
    Expr::new(
        ExprKind::IntCmp {
            op: CmpOp::Ne,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            operand_rep: IntRep::Int64,
        },
        PhysicalRep::Bool,
        span,
    )
}

pub(crate) fn ir_eq_str(lhs: Expr, rhs: Expr, span: Span) -> Expr {
    Expr::new(
        ExprKind::StrCmp {
            op: CmpOp::Eq,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
        PhysicalRep::Bool,
        span,
    )
}

pub(crate) fn ir_add1(id: LocalId, span: Span) -> Expr {
    Expr::new(
        ExprKind::IntBin {
            op: IntBinOp::Add,
            lhs: Box::new(ir_local(id, i64_rep(), span)),
            rhs: Box::new(ir_int(1, span)),
            operand_rep: IntRep::Int64,
            mode: OverflowMode::ProvenInBounds,
        },
        i64_rep(),
        span,
    )
}

pub(crate) fn ir_vec_len(vec_expr: Expr, span: Span) -> Expr {
    Expr::new(ExprKind::VecLen(Box::new(vec_expr)), i64_rep(), span)
}

pub(crate) fn ir_vec_get(
    vec_expr: Expr,
    idx_expr: Expr,
    elem_rep: PhysicalRep,
    span: Span,
) -> Expr {
    Expr::new(
        ExprKind::VecGet {
            vec: Box::new(vec_expr),
            index: Box::new(idx_expr),
            proven_in_bounds: true,
        },
        elem_rep,
        span,
    )
}

pub(crate) fn ir_vec_push(
    vec_expr: Expr,
    elem_expr: Expr,
    vec_rep: PhysicalRep,
    span: Span,
) -> Expr {
    Expr::new(
        ExprKind::VecPush {
            vec: Box::new(vec_expr),
            elem: Box::new(elem_expr),
        },
        vec_rep,
        span,
    )
}

pub(crate) fn ir_field(
    base: Expr,
    struct_id: StructId,
    field_index: usize,
    field_rep: PhysicalRep,
    span: Span,
) -> Expr {
    Expr::new(
        ExprKind::FieldGet {
            base: Box::new(base),
            struct_id,
            field_index,
        },
        field_rep,
        span,
    )
}

pub(crate) fn ir_ok(res_enum_id: EnumId, res_rep: &PhysicalRep, val: Expr, span: Span) -> Expr {
    Expr::new(
        ExprKind::EnumLit {
            enum_id: res_enum_id,
            variant_index: 0,
            fields: vec![val],
        },
        res_rep.clone(),
        span,
    )
}

pub(crate) fn ir_err(res_enum_id: EnumId, res_rep: &PhysicalRep, msg: Expr, span: Span) -> Expr {
    Expr::new(
        ExprKind::EnumLit {
            enum_id: res_enum_id,
            variant_index: 1,
            fields: vec![msg],
        },
        res_rep.clone(),
        span,
    )
}

/// α 正規化済みのデコーダ単相化キャッシュキーを構築する（細分化述語の相違を厳密に区別する）。
pub(crate) fn codec_decode_key(ty: &Ty, rep: &PhysicalRep, depth: u32) -> String {
    match ty {
        Ty::Refine { base, binder, pred } => {
            let canonical_var = if *base.unrefine() == Ty::Float {
                SymTerm::FloatVar(SymVar(900_000 + depth))
            } else {
                SymTerm::Var(SymVar(900_000 + depth))
            };
            let norm_pred = pred.subst(*binder, &canonical_var);
            format!(
                "R({norm_pred:?},{rep:?},{})",
                codec_decode_key(base, rep, depth + 1)
            )
        }
        Ty::Vec(inner) => {
            let PhysicalRep::Vec(irep) = rep else {
                return format!("V?({ty:?})");
            };
            format!("V({})", codec_decode_key(inner, irep, depth + 1))
        }
        Ty::Struct(sid, args) => {
            let ks: Vec<String> = args
                .iter()
                .map(|a| codec_decode_key_unrep(a, depth + 1))
                .collect();
            format!("S({},{rep:?},[{}])", sid.0, ks.join(","))
        }
        Ty::Enum(eid, args) => {
            let ks: Vec<String> = args
                .iter()
                .map(|a| codec_decode_key_unrep(a, depth + 1))
                .collect();
            format!("E({},{rep:?},[{}])", eid.0, ks.join(","))
        }
        _ => {
            let mk = MonoTypeKey::from_ty_and_rep(ty, rep);
            format!("P({mk:?})")
        }
    }
}

fn codec_decode_key_unrep(ty: &Ty, depth: u32) -> String {
    match ty {
        Ty::Refine { base, binder, pred } => {
            let canonical_var = if *base.unrefine() == Ty::Float {
                SymTerm::FloatVar(SymVar(900_000 + depth))
            } else {
                SymTerm::Var(SymVar(900_000 + depth))
            };
            let norm_pred = pred.subst(*binder, &canonical_var);
            format!(
                "R({norm_pred:?},{})",
                codec_decode_key_unrep(base, depth + 1)
            )
        }
        Ty::Vec(inner) => format!("V({})", codec_decode_key_unrep(inner, depth + 1)),
        Ty::Struct(sid, args) => {
            let ks: Vec<String> = args
                .iter()
                .map(|a| codec_decode_key_unrep(a, depth + 1))
                .collect();
            format!("S({},[{}])", sid.0, ks.join(","))
        }
        Ty::Enum(eid, args) => {
            let ks: Vec<String> = args
                .iter()
                .map(|a| codec_decode_key_unrep(a, depth + 1))
                .collect();
            format!("E({},[{}])", eid.0, ks.join(","))
        }
        _ => format!("{ty:?}"),
    }
}

impl<'a> GlobalCtx<'a> {
    pub(crate) fn json_core_meta(&mut self, span: Span) -> R<JsonCoreMeta> {
        let jv_hir_id = self.hir.json_value_enum.ok_or_else(|| {
            Error::new("std::json モジュールが読み込まれていません")
                .at(span)
                .with_sources(&self.hir.sources)
        })?;
        let pair_hir_id = self.hir.pair_struct.ok_or_else(|| {
            Error::new("std::Pair が見つかりません")
                .at(span)
                .with_sources(&self.hir.sources)
        })?;
        let mono_jv = self.ensure_mono_enum(jv_hir_id, &[])?;
        let jv_core_id = mono_jv.core_id;
        let jv_rep = PhysicalRep::Enum(jv_core_id);
        let jv_ty = Ty::Enum(jv_hir_id, Vec::new());
        let mono_pair = self.ensure_mono_struct(pair_hir_id, &[Ty::Str, jv_ty])?;
        let pair_core_id = mono_pair.core_id;
        let pair_rep = PhysicalRep::Struct(pair_core_id);
        Ok(JsonCoreMeta {
            jv_hir_id,
            jv_core_id,
            jv_rep,
            pair_core_id,
            pair_rep,
        })
    }

    pub(crate) fn validate_json_serializable_ty(&self, ty: &Ty, span: Span) -> R<()> {
        let mut visited = HashSet::new();
        self.validate_json_ty_rec(ty, &mut visited, span)
    }

    fn validate_json_ty_rec(
        &self,
        ty: &Ty,
        visited: &mut HashSet<(bool, u32, Vec<CanonTy>)>,
        span: Span,
    ) -> R<()> {
        match ty.unrefine() {
            Ty::Unit | Ty::Bool | Ty::Int | Ty::Float | Ty::Str => Ok(()),
            Ty::Never | Ty::Ref(_) | Ty::Fn { .. } => self.err(
                "std::json の encode / decode は関数型・Ref<T>・never 型には対応していません",
                span,
            ),
            Ty::Param(_) => self.err(
                "std::json の encode / decode には具体型を指定してください",
                span,
            ),
            Ty::Vec(inner) => self.validate_json_ty_rec(inner, visited, span),
            Ty::Struct(sid, args) => {
                let cargs: Vec<CanonTy> = args.iter().map(CanonTy::from_ty).collect();
                if !visited.insert((false, sid.0, cargs)) {
                    return Ok(());
                }
                for a in args {
                    self.validate_json_ty_rec(a, visited, span)?;
                }
                let hst = self.structs_hir[sid];
                let mut subst = SubstEnv::default();
                for (tp, a) in hst.type_params.iter().zip(args) {
                    subst.types.insert(tp.id, a.clone());
                }
                for (_, fhty) in &hst.fields {
                    self.validate_json_hir_ty(fhty, &subst, visited, span)?;
                }
                Ok(())
            }
            Ty::Enum(eid, args) => {
                if Some(*eid) == self.hir.json_value_enum {
                    return Ok(());
                }
                let cargs: Vec<CanonTy> = args.iter().map(CanonTy::from_ty).collect();
                if !visited.insert((true, eid.0, cargs)) {
                    return Ok(());
                }
                for a in args {
                    self.validate_json_ty_rec(a, visited, span)?;
                }
                let hen = self.enums_hir[eid];
                let mut subst = SubstEnv::default();
                for (tp, a) in hen.type_params.iter().zip(args) {
                    subst.types.insert(tp.id, a.clone());
                }
                for v in &hen.variants {
                    if v.is_record && v.fields.iter().any(|(n, _)| n == "type") {
                        return self.err(
                            "std::json のレコード列挙型バリアントでは予約キー 'type' をフィールド名に使用できません",
                            span,
                        );
                    }
                    for (_, fhty) in &v.fields {
                        self.validate_json_hir_ty(fhty, &subst, visited, span)?;
                    }
                }
                Ok(())
            }
            Ty::Refine { .. } => unreachable!(),
        }
    }

    fn validate_json_hir_ty(
        &self,
        hty: &HirType,
        subst: &SubstEnv,
        visited: &mut HashSet<(bool, u32, Vec<CanonTy>)>,
        span: Span,
    ) -> R<()> {
        match &hty.kind {
            HirTypeKind::Unit
            | HirTypeKind::Int
            | HirTypeKind::Float
            | HirTypeKind::Bool
            | HirTypeKind::Str => Ok(()),
            HirTypeKind::Never | HirTypeKind::Ref(_) | HirTypeKind::Fn { .. } => self.err(
                "std::json の encode / decode は関数型・Ref<T>・never 型を含む型には対応していません",
                span,
            ),
            HirTypeKind::SelfTy => self.err("Self 型はここでは使用できません", span),
            HirTypeKind::Param(tp) => {
                if let Some(t) = subst.types.get(tp) {
                    self.validate_json_ty_rec(t, visited, span)
                } else {
                    self.err("std::json の型引数が未解決です", span)
                }
            }
            HirTypeKind::Refine { base, .. } | HirTypeKind::Vec(base) => {
                self.validate_json_hir_ty(base, subst, visited, span)
            }
            HirTypeKind::Alias(aid, args) => {
                let hal = self.aliases[aid];
                let mut inner = SubstEnv::default();
                for (tp, a) in hal.type_params.iter().zip(args) {
                    if let Some(r) = self.try_subst_simple_ty(a, subst) {
                        inner.types.insert(tp.id, r);
                    }
                }
                for a in args {
                    self.validate_json_hir_ty(a, subst, visited, span)?;
                }
                self.validate_json_hir_ty(&hal.ty, &inner, visited, span)
            }
            HirTypeKind::Struct(sid, args) => {
                for a in args {
                    self.validate_json_hir_ty(a, subst, visited, span)?;
                }
                if let Some(targs) = args
                    .iter()
                    .map(|a| self.try_subst_simple_ty(a, subst))
                    .collect::<Option<Vec<_>>>()
                {
                    self.validate_json_ty_rec(&Ty::Struct(*sid, targs), visited, span)?;
                }
                Ok(())
            }
            HirTypeKind::Enum(eid, args) => {
                for a in args {
                    self.validate_json_hir_ty(a, subst, visited, span)?;
                }
                if let Some(targs) = args
                    .iter()
                    .map(|a| self.try_subst_simple_ty(a, subst))
                    .collect::<Option<Vec<_>>>()
                {
                    self.validate_json_ty_rec(&Ty::Enum(*eid, targs), visited, span)?;
                }
                Ok(())
            }
        }
    }

    fn try_subst_simple_ty(&self, hty: &HirType, subst: &SubstEnv) -> Option<Ty> {
        match &hty.kind {
            HirTypeKind::Unit => Some(Ty::Unit),
            HirTypeKind::Bool => Some(Ty::Bool),
            HirTypeKind::Int => Some(Ty::Int),
            HirTypeKind::Float => Some(Ty::Float),
            HirTypeKind::Str => Some(Ty::Str),
            HirTypeKind::Param(tp) => subst.types.get(tp).cloned(),
            HirTypeKind::Refine { base, .. } => self.try_subst_simple_ty(base, subst),
            HirTypeKind::Vec(inner) => {
                Some(Ty::Vec(Box::new(self.try_subst_simple_ty(inner, subst)?)))
            }
            HirTypeKind::Struct(sid, args) => Some(Ty::Struct(
                *sid,
                args.iter()
                    .map(|a| self.try_subst_simple_ty(a, subst))
                    .collect::<Option<Vec<_>>>()?,
            )),
            HirTypeKind::Enum(eid, args) => Some(Ty::Enum(
                *eid,
                args.iter()
                    .map(|a| self.try_subst_simple_ty(a, subst))
                    .collect::<Option<Vec<_>>>()?,
            )),
            HirTypeKind::Alias(aid, args) => {
                let hal = self.aliases.get(aid)?;
                let mut inner = SubstEnv::default();
                for (tp, a) in hal.type_params.iter().zip(args) {
                    inner
                        .types
                        .insert(tp.id, self.try_subst_simple_ty(a, subst)?);
                }
                self.try_subst_simple_ty(&hal.ty, &inner)
            }
            _ => None,
        }
    }
}
