//! 意味論上の型表現 `Ty`、型変数・単相化キー、および記号置換。

use crate::smt::{SymTerm, SymVar};
use hibana_core::{IntRep, PhysicalRep};
use hibana_hir::{EffectParamId, HirEnumId, HirStructId, TypeParamId};
use std::collections::{BTreeSet, HashMap};

/// トレイト要求インスタンス（例: `Logger`, `Fail<String>`, `Ask<int>`）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EffectInst {
    pub trait_id: u32,
    pub type_args: Vec<CanonTy>,
}

/// 細分化述語をすべて剥がした正規化構造型キー（`EffectOpId` や `EffectInst` の単相化ディスパッチ識別用）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CanonTy {
    Unit,
    Bool,
    Int,
    Float,
    Str,
    Never,
    Param(u32),
    Vec(Box<CanonTy>),
    Ref(Box<CanonTy>),
    Struct(u32, Vec<CanonTy>),
    Enum(u32, Vec<CanonTy>),
    Fn {
        params: Vec<CanonTy>,
        ret: Box<CanonTy>,
        effects: BTreeSet<EffectInst>,
        effect_params: BTreeSet<u32>,
    },
}

impl CanonTy {
    pub fn from_ty(ty: &Ty) -> Self {
        match ty.unrefine() {
            Ty::Unit => Self::Unit,
            Ty::Bool => Self::Bool,
            Ty::Int => Self::Int,
            Ty::Float => Self::Float,
            Ty::Str => Self::Str,
            Ty::Never => Self::Never,
            Ty::Param(tp) => Self::Param(tp.0),
            Ty::Vec(inner) => Self::Vec(Box::new(Self::from_ty(inner))),
            Ty::Ref(inner) => Self::Ref(Box::new(Self::from_ty(inner))),
            Ty::Struct(sid, args) => Self::Struct(sid.0, args.iter().map(Self::from_ty).collect()),
            Ty::Enum(eid, args) => Self::Enum(eid.0, args.iter().map(Self::from_ty).collect()),
            Ty::Fn {
                params,
                ret,
                effects,
                effect_params,
            } => Self::Fn {
                params: params.iter().map(Self::from_ty).collect(),
                ret: Box::new(Self::from_ty(ret)),
                effects: effects.clone(),
                effect_params: effect_params.clone(),
            },
            Ty::Refine { .. } => unreachable!(),
        }
    }

    pub fn to_ty(&self) -> Ty {
        match self {
            Self::Unit => Ty::Unit,
            Self::Bool => Ty::Bool,
            Self::Int => Ty::Int,
            Self::Float => Ty::Float,
            Self::Str => Ty::Str,
            Self::Never => Ty::Never,
            Self::Param(tp) => Ty::Param(TypeParamId(*tp)),
            Self::Vec(inner) => Ty::Vec(Box::new(inner.to_ty())),
            Self::Ref(inner) => Ty::Ref(Box::new(inner.to_ty())),
            Self::Struct(sid, args) => {
                Ty::Struct(HirStructId(*sid), args.iter().map(Self::to_ty).collect())
            }
            Self::Enum(eid, args) => {
                Ty::Enum(HirEnumId(*eid), args.iter().map(Self::to_ty).collect())
            }
            Self::Fn {
                params,
                ret,
                effects,
                effect_params,
            } => Ty::Fn {
                params: params.iter().map(Self::to_ty).collect(),
                ret: Box::new(ret.to_ty()),
                effects: effects.clone(),
                effect_params: effect_params.clone(),
            },
        }
    }

    pub fn canonical_key(&self) -> String {
        match self {
            Self::Unit => "unit".into(),
            Self::Bool => "bool".into(),
            Self::Int => "int".into(),
            Self::Float => "float".into(),
            Self::Str => "String".into(),
            Self::Never => "never".into(),
            Self::Param(tp) => format!("T#{tp}"),
            Self::Vec(inner) => format!("Vec<{}>", inner.canonical_key()),
            Self::Ref(inner) => format!("Ref<{}>", inner.canonical_key()),
            Self::Struct(sid, args) => {
                if args.is_empty() {
                    format!("S#{sid}")
                } else {
                    let ks: Vec<String> = args.iter().map(Self::canonical_key).collect();
                    format!("S#{sid}<{}>", ks.join(","))
                }
            }
            Self::Enum(eid, args) => {
                if args.is_empty() {
                    format!("E#{eid}")
                } else {
                    let ks: Vec<String> = args.iter().map(Self::canonical_key).collect();
                    format!("E#{eid}<{}>", ks.join(","))
                }
            }
            Self::Fn {
                params,
                ret,
                effects,
                ..
            } => {
                let ps: Vec<String> = params.iter().map(Self::canonical_key).collect();
                if effects.is_empty() {
                    format!("fn({})->{}", ps.join(","), ret.canonical_key())
                } else {
                    let es: Vec<String> = effects
                        .iter()
                        .map(|e| {
                            if e.type_args.is_empty() {
                                format!("{}", e.trait_id)
                            } else {
                                let eks: Vec<String> =
                                    e.type_args.iter().map(Self::canonical_key).collect();
                                format!("{}<{}>", e.trait_id, eks.join(","))
                            }
                        })
                        .collect();
                    format!(
                        "fn({})->{}[{}]",
                        ps.join(","),
                        ret.canonical_key(),
                        es.join("+")
                    )
                }
            }
        }
    }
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

    pub fn deep_unrefine(&self) -> Ty {
        CanonTy::from_ty(self).to_ty()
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

/// 構造体リテラルのフィールド値 `val_sym` から `Field(st_sym, field_name)` に関する等式事実を収集する。
pub fn emit_struct_field_facts(
    st_sym: &SymTerm,
    field_name: &str,
    field_ty: &Ty,
    val_sym: &SymTerm,
    facts: &mut Vec<SymTerm>,
) {
    use hibana_core::CmpOp;
    use std::rc::Rc;
    let field_term = SymTerm::Field(Rc::new(st_sym.clone()), field_name.to_string());
    match field_ty.unrefine() {
        Ty::Int | Ty::Float | Ty::Bool => {
            facts.push(SymTerm::cmp(CmpOp::Eq, field_term, val_sym.clone()));
        }
        Ty::Str => {
            if matches!(val_sym, SymTerm::Str(_)) {
                facts.push(SymTerm::cmp(CmpOp::Eq, field_term.clone(), val_sym.clone()));
            }
            facts.push(SymTerm::cmp(
                CmpOp::Eq,
                SymTerm::Len(Rc::new(field_term)),
                SymTerm::Len(Rc::new(val_sym.clone())),
            ));
        }
        Ty::Vec(_) => {
            facts.push(SymTerm::cmp(
                CmpOp::Eq,
                SymTerm::Len(Rc::new(field_term)),
                SymTerm::Len(Rc::new(val_sym.clone())),
            ));
        }
        _ => {}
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

impl<'a> crate::decl::GlobalCtx<'a> {
    pub fn eval_refinement_pred(
        &mut self,
        expr: &hibana_hir::HirExpr,
        syms: &std::collections::HashMap<hibana_hir::HirLocalId, SymTerm>,
    ) -> hibana_span::R<SymTerm> {
        use hibana_core::CmpOp;
        use hibana_hir::{BinaryOp, BuiltinCall, HirExprKind, UnaryOp};
        use std::rc::Rc;
        match &expr.kind {
            HirExprKind::Int(n) => Ok(SymTerm::Int(i128::from(*n))),
            HirExprKind::Float(x) => Ok(SymTerm::float(*x)),
            HirExprKind::Bool(b) => Ok(SymTerm::Bool(*b)),
            HirExprKind::Str(s) => Ok(SymTerm::Str(s.as_str().into())),
            HirExprKind::Local(id) => syms.get(id).cloned().ok_or_else(|| {
                hibana_span::Error::new("細分化型の条件内で参照できない変数です")
                    .at(expr.span)
                    .with_sources(&self.hir.sources)
            }),
            HirExprKind::Unary { op, expr: inner } => {
                let x = self.eval_refinement_pred(inner, syms)?;
                match op {
                    UnaryOp::Neg => Ok(SymTerm::neg(x)),
                    UnaryOp::Not => Ok(SymTerm::not(x)),
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                let a = self.eval_refinement_pred(lhs, syms)?;
                let b = self.eval_refinement_pred(rhs, syms)?;
                match op {
                    BinaryOp::Add => Ok(SymTerm::add(a, b)),
                    BinaryOp::Sub => Ok(SymTerm::sub(a, b)),
                    BinaryOp::Mul => Ok(SymTerm::mul(a, b)),
                    BinaryOp::Eq => Ok(SymTerm::cmp(CmpOp::Eq, a, b)),
                    BinaryOp::Ne => Ok(SymTerm::cmp(CmpOp::Ne, a, b)),
                    BinaryOp::Lt => Ok(SymTerm::cmp(CmpOp::Lt, a, b)),
                    BinaryOp::Le => Ok(SymTerm::cmp(CmpOp::Le, a, b)),
                    BinaryOp::Gt => Ok(SymTerm::cmp(CmpOp::Gt, a, b)),
                    BinaryOp::Ge => Ok(SymTerm::cmp(CmpOp::Ge, a, b)),
                    BinaryOp::And => Ok(SymTerm::and(a, b)),
                    BinaryOp::Or => Ok(SymTerm::or(a, b)),
                    BinaryOp::Div | BinaryOp::Rem | BinaryOp::Pow => {
                        self.err("細分化型の条件内では /・%・** は使えません", expr.span)
                    }
                }
            }
            HirExprKind::CallBuiltin {
                builtin: BuiltinCall::Len,
                args,
            } if args.len() == 1 => {
                let inner = self.eval_refinement_pred(&args[0], syms)?;
                Ok(match inner {
                    SymTerm::Str(s) => SymTerm::Int(s.chars().count() as i128),
                    other => SymTerm::Len(Rc::new(other)),
                })
            }
            HirExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let inner = self.eval_refinement_pred(receiver, syms)?;
                match (method.as_str(), args.as_slice()) {
                    ("len", []) => Ok(SymTerm::Len(Rc::new(inner))),
                    ("is_empty", []) => Ok(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::Len(Rc::new(inner)),
                        SymTerm::Int(0),
                    )),
                    ("tag", []) => Ok(SymTerm::VariantTag(Rc::new(inner))),
                    ("is", [arg]) => {
                        let HirExprKind::Str(vname) = &arg.kind else {
                            return self.err(
                                "細分化型の .is(...) にはバリアント名の文字列リテラルが必要です",
                                arg.span,
                            );
                        };
                        Ok(SymTerm::cmp(
                            CmpOp::Eq,
                            SymTerm::VariantTag(Rc::new(inner)),
                            SymTerm::Str(vname.as_str().into()),
                        ))
                    }
                    ("is_some", []) => Ok(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::VariantTag(Rc::new(inner)),
                        SymTerm::Str("Some".into()),
                    )),
                    ("is_none", []) => Ok(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::VariantTag(Rc::new(inner)),
                        SymTerm::Str("None".into()),
                    )),
                    ("is_ok", []) => Ok(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::VariantTag(Rc::new(inner)),
                        SymTerm::Str("Ok".into()),
                    )),
                    ("is_err", []) => Ok(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::VariantTag(Rc::new(inner)),
                        SymTerm::Str("Err".into()),
                    )),
                    _ => self.err("細分化型の条件に書けないメソッド呼び出しです", expr.span),
                }
            }
            HirExprKind::Field { base, field } => {
                let inner = self.eval_refinement_pred(base, syms)?;
                Ok(SymTerm::Field(Rc::new(inner), field.clone()))
            }
            _ => self.err("細分化型の条件に書けない式です", expr.span),
        }
    }

    /// 細分化型の束縛変数に対するバリアント名・フィールド名・メソッド参照を静的に検証する。
    pub(crate) fn validate_refinement_base_access(
        &self,
        base_ty: &Ty,
        binder: hibana_hir::HirLocalId,
        expr: &hibana_hir::HirExpr,
    ) -> hibana_span::R<()> {
        use hibana_hir::{BinaryOp, HirExprKind};
        let is_binder =
            |e: &hibana_hir::HirExpr| matches!(&e.kind, HirExprKind::Local(id) if *id == binder);
        match &expr.kind {
            HirExprKind::Field { base, field } if is_binder(base) => match base_ty {
                Ty::Struct(sid, _) => {
                    let hst = self.structs_hir[sid];
                    if !hst.fields.iter().any(|(n, _)| n == field) {
                        return self.err(
                            format!("構造体 {} にフィールド '{field}' はありません", hst.name),
                            expr.span,
                        );
                    }
                }
                Ty::Enum(eid, _) => {
                    let hen = self.enums_hir[eid];
                    if !hen
                        .variants
                        .iter()
                        .any(|v| v.fields.iter().any(|(n, _)| n == field))
                    {
                        return self.err(
                            format!(
                                "列挙型 {} のどのバリアントにもフィールド '{field}' はありません",
                                hen.name
                            ),
                            expr.span,
                        );
                    }
                }
                _ => {
                    return self.err(
                        "細分化型のフィールド参照は struct または enum にのみ使えます",
                        expr.span,
                    );
                }
            },
            HirExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } if is_binder(receiver) => match method.as_str() {
                "tag" if args.is_empty() => {
                    if !matches!(base_ty, Ty::Enum(..)) {
                        return self.err(".tag() は列挙型にのみ使えます", expr.span);
                    }
                }
                "is" if args.len() == 1 => {
                    let Ty::Enum(eid, _) = base_ty else {
                        return self.err(".is(...) は列挙型にのみ使えます", expr.span);
                    };
                    let HirExprKind::Str(vname) = &args[0].kind else {
                        return self.err(
                            "細分化型の .is(...) にはバリアント名の文字列リテラルが必要です",
                            args[0].span,
                        );
                    };
                    let hen = self.enums_hir[eid];
                    if !hen.variants.iter().any(|v| v.name == *vname) {
                        return self.err(
                            format!("列挙型 {} にバリアント '{vname}' はありません", hen.name),
                            args[0].span,
                        );
                    }
                }
                "is_some" | "is_none" if args.is_empty() => {
                    let Ty::Enum(eid, _) = base_ty else {
                        return self
                            .err(format!(".{method}() は Option にのみ使えます"), expr.span);
                    };
                    let hen = self.enums_hir[eid];
                    let want = if method == "is_some" { "Some" } else { "None" };
                    if !hen.variants.iter().any(|v| v.name == want) {
                        return self.err(
                            format!("列挙型 {} にバリアント '{want}' はありません", hen.name),
                            expr.span,
                        );
                    }
                }
                "is_ok" | "is_err" if args.is_empty() => {
                    let Ty::Enum(eid, _) = base_ty else {
                        return self
                            .err(format!(".{method}() は Result にのみ使えます"), expr.span);
                    };
                    let hen = self.enums_hir[eid];
                    let want = if method == "is_ok" { "Ok" } else { "Err" };
                    if !hen.variants.iter().any(|v| v.name == want) {
                        return self.err(
                            format!("列挙型 {} にバリアント '{want}' はありません", hen.name),
                            expr.span,
                        );
                    }
                }
                "len" | "is_empty" if args.is_empty() => {
                    let ok = matches!(base_ty, Ty::Vec(_) | Ty::Str)
                        || matches!(base_ty, Ty::Struct(sid, _) if self.is_len_collection_struct(*sid));
                    if !ok {
                        return self.err(
                            format!(
                                ".{method}() は Vec<T>, String, Set<T>, Map<K, V> にのみ使えます"
                            ),
                            expr.span,
                        );
                    }
                }
                _ => {}
            },
            HirExprKind::Binary {
                op: BinaryOp::Eq | BinaryOp::Ne,
                lhs,
                rhs,
            } => {
                if let Ty::Enum(eid, _) = base_ty {
                    let hen = self.enums_hir[eid];
                    let check_tag_cmp = |tag_side: &hibana_hir::HirExpr,
                                         lit_side: &hibana_hir::HirExpr|
                     -> hibana_span::R<()> {
                        if let HirExprKind::MethodCall {
                            receiver,
                            method,
                            args,
                            ..
                        } = &tag_side.kind
                            && method == "tag"
                            && args.is_empty()
                            && is_binder(receiver)
                            && let HirExprKind::Str(vname) = &lit_side.kind
                            && !hen.variants.iter().any(|v| v.name == *vname)
                        {
                            return self.err(
                                format!("列挙型 {} にバリアント '{vname}' はありません", hen.name),
                                lit_side.span,
                            );
                        }
                        Ok(())
                    };
                    check_tag_cmp(lhs, rhs)?;
                    check_tag_cmp(rhs, lhs)?;
                }
                self.validate_refinement_base_access(base_ty, binder, lhs)?;
                self.validate_refinement_base_access(base_ty, binder, rhs)?;
                return Ok(());
            }
            _ => {}
        }
        match &expr.kind {
            HirExprKind::Unary { expr: x, .. } | HirExprKind::Field { base: x, .. } => {
                self.validate_refinement_base_access(base_ty, binder, x)?;
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.validate_refinement_base_access(base_ty, binder, lhs)?;
                self.validate_refinement_base_access(base_ty, binder, rhs)?;
            }
            HirExprKind::CallBuiltin { args, .. } => {
                for a in args {
                    self.validate_refinement_base_access(base_ty, binder, a)?;
                }
            }
            HirExprKind::MethodCall { receiver, args, .. } => {
                self.validate_refinement_base_access(base_ty, binder, receiver)?;
                for a in args {
                    self.validate_refinement_base_access(base_ty, binder, a)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
