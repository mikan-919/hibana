//! シンボリック実行用の構造化記号値（`SymVal`）とパラメータ初期展開・反例値復元。

use crate::decl::GlobalCtx;
use crate::smt::{SymTerm, SymVar};
use crate::ty::{Ty, collect_type_facts};
use hibana_core::CmpOp;
use hibana_hir::{HirEnumId, HirStructId};
use hibana_span::R;
use std::collections::HashMap;
use std::rc::Rc;

/// パス感度付きシンボリック証明エンジンが保持する 1 級の記号値。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SymVal {
    Unit,
    Int(SymTerm),
    Float(SymTerm),
    Bool(SymTerm),
    Str(StrSym),
    Struct {
        struct_id: HirStructId,
        type_args: Vec<Ty>,
        fields: Vec<(String, SymVal)>,
    },
    EnumConcrete {
        enum_id: HirEnumId,
        type_args: Vec<Ty>,
        variant_index: usize,
        fields: Vec<SymVal>,
    },
    EnumSym {
        enum_id: HirEnumId,
        type_args: Vec<Ty>,
        tag_var: SymVar,
        /// 各バリアント `v_idx` ごとの遅延確保フィールド群
        variants: Vec<Vec<SymVal>>,
    },
    Vec(VecSym),
    Opaque(Ty, SymTerm),
}

/// 文字列の記号表現（具体リテラルまたは長さ項 + 等値トークン）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum StrSym {
    Lit(String),
    Sym { token: SymTerm, len: SymTerm },
}

impl StrSym {
    pub(crate) fn len_term(&self) -> SymTerm {
        match self {
            Self::Lit(s) => SymTerm::Int(s.chars().count() as i128),
            Self::Sym { len, .. } => len.clone(),
        }
    }

    pub(crate) fn token_term(&self) -> SymTerm {
        match self {
            Self::Lit(s) => SymTerm::App("$str_lit".into(), vec![str_hash_term(s)]),
            Self::Sym { token, .. } => token.clone(),
        }
    }
}

fn str_hash_term(s: &str) -> SymTerm {
    // リテラル識別用の決定論 128-bit ハッシュ（同一リテラルは同一、異リテラルは `Lit` 同士の直接比較で厳密判定）
    let mut h: u128 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u128::from(*b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    SymTerm::Int((h & 0x7fff_ffff_ffff_ffff) as i128)
}

/// `Vec<T>` の記号表現（具体要素列・基底配列 + `push` / `set_at` 履歴による Read-over-Write）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VecSym {
    pub(crate) elem_ty: Ty,
    pub(crate) base: VecBase,
    pub(crate) ops: Vec<VecOp>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum VecBase {
    Empty,
    Sym { token: SymTerm, len: SymTerm },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum VecOp {
    Push(SymVal),
    SetAt(SymTerm, SymVal),
}

impl VecSym {
    pub(crate) fn empty(elem_ty: Ty) -> Self {
        Self {
            elem_ty,
            base: VecBase::Empty,
            ops: Vec::new(),
        }
    }

    pub(crate) fn from_elems(elem_ty: Ty, elems: Vec<SymVal>) -> Self {
        let mut ops = Vec::with_capacity(elems.len());
        for e in elems {
            ops.push(VecOp::Push(e));
        }
        Self {
            elem_ty,
            base: VecBase::Empty,
            ops,
        }
    }

    pub(crate) fn len_term(&self) -> SymTerm {
        let mut cur = match &self.base {
            VecBase::Empty => SymTerm::Int(0),
            VecBase::Sym { len, .. } => len.clone(),
        };
        for op in &self.ops {
            if matches!(op, VecOp::Push(_)) {
                cur = SymTerm::add(cur, SymTerm::Int(1));
            }
        }
        cur
    }

    pub(crate) fn push(&self, elem: SymVal) -> Self {
        let mut next = self.clone();
        next.ops.push(VecOp::Push(elem));
        next
    }

    pub(crate) fn set_at(&self, idx: SymTerm, elem: SymVal) -> Self {
        let mut next = self.clone();
        next.ops.push(VecOp::SetAt(idx, elem));
        next
    }
}

impl SymVal {
    /// 細分化述語（`T[x -> P(x)]`）の評価環境に渡せる `SymTerm` へ投影し、
    /// `Vec` / `String` の長さや `Struct` の各フィールド投影に関する等式事実を `facts` へ追加する。
    pub(crate) fn project_refinement_term(
        &self,
        g: &mut GlobalCtx<'_>,
        facts: &mut Vec<SymTerm>,
    ) -> SymTerm {
        match self {
            SymVal::Vec(vs) => {
                let proxy = SymTerm::Var(g.fresh_sym_var());
                facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(proxy.clone())),
                    vs.len_term(),
                ));
                proxy
            }
            SymVal::Str(ss) => {
                if let StrSym::Lit(lit) = ss {
                    let s_term = SymTerm::Str(lit.as_str().into());
                    facts.push(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::Len(Rc::new(s_term.clone())),
                        ss.len_term(),
                    ));
                    return s_term;
                }
                let proxy = SymTerm::Var(g.fresh_sym_var());
                facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Len(Rc::new(proxy.clone())),
                    ss.len_term(),
                ));
                proxy
            }
            SymVal::Struct {
                struct_id, fields, ..
            } => {
                let proxy = SymTerm::Var(g.fresh_sym_var());
                for (fname, fv) in fields {
                    let ft = fv.project_refinement_term(g, facts);
                    let fproj = SymTerm::Field(Rc::new(proxy.clone()), fname.clone());
                    emit_projected_field_eq(g, &fproj, fv, &ft, facts);
                }
                if let Some(bf) = g.len_collection_backing_field(*struct_id) {
                    let bproj = SymTerm::Field(Rc::new(proxy.clone()), bf.into());
                    facts.push(SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::Len(Rc::new(proxy.clone())),
                        SymTerm::Len(Rc::new(bproj)),
                    ));
                }
                proxy
            }
            SymVal::EnumConcrete {
                enum_id,
                type_args,
                variant_index,
                fields,
            } => {
                let proxy = SymTerm::Var(g.fresh_sym_var());
                let raw_vname = g.enums_hir[enum_id].variants[*variant_index].name.clone();
                facts.push(SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::VariantTag(Rc::new(proxy.clone())),
                    SymTerm::Str(raw_vname.as_str().into()),
                ));
                if let Ok(mono) = g.ensure_mono_enum(*enum_id, type_args)
                    && let Some(mv) = mono.variants.get(*variant_index)
                {
                    for ((fname, _, _), fv) in mv.fields.iter().zip(fields) {
                        let ft = fv.project_refinement_term(g, facts);
                        let fproj = SymTerm::Field(Rc::new(proxy.clone()), fname.clone());
                        emit_projected_field_eq(g, &fproj, fv, &ft, facts);
                    }
                }
                proxy
            }
            SymVal::EnumSym {
                enum_id,
                type_args,
                tag_var,
                variants,
            } => {
                let proxy = SymTerm::Var(g.fresh_sym_var());
                if let Ok(mono) = g.ensure_mono_enum(*enum_id, type_args) {
                    let mut disj = SymTerm::Bool(false);
                    for (v_idx, (vfields, mv)) in variants.iter().zip(&mono.variants).enumerate() {
                        let raw_vname = g.enums_hir[enum_id].variants[v_idx].name.clone();
                        let mut conj = SymTerm::and(
                            SymTerm::cmp(
                                CmpOp::Eq,
                                SymTerm::Var(*tag_var),
                                SymTerm::Int(v_idx as i128),
                            ),
                            SymTerm::cmp(
                                CmpOp::Eq,
                                SymTerm::VariantTag(Rc::new(proxy.clone())),
                                SymTerm::Str(raw_vname.as_str().into()),
                            ),
                        );
                        for ((fname, _, _), fv) in mv.fields.iter().zip(vfields) {
                            let ft = fv.project_refinement_term(g, facts);
                            let fproj = SymTerm::Field(Rc::new(proxy.clone()), fname.clone());
                            let mut sub_facts = Vec::new();
                            emit_projected_field_eq(g, &fproj, fv, &ft, &mut sub_facts);
                            for sf in sub_facts {
                                conj = SymTerm::and(conj, sf);
                            }
                        }
                        disj = SymTerm::or(disj, conj);
                    }
                    facts.push(disj);
                }
                proxy
            }
            other => other.to_refinement_term(g),
        }
    }

    /// 細分化述語（`T[x -> P(x)]`）の評価環境に渡せる `SymTerm` へ投影する。
    pub(crate) fn to_refinement_term(&self, g: &mut GlobalCtx<'_>) -> SymTerm {
        match self {
            SymVal::Unit => SymTerm::Int(0),
            SymVal::Int(t) | SymVal::Float(t) | SymVal::Bool(t) => t.clone(),
            SymVal::Str(s) => match s {
                StrSym::Lit(_) => {
                    // `len(t)` が文字数に一致するよう `SymTerm` ではなくプロキシを生成
                    s.token_term()
                }
                StrSym::Sym { token, .. } => token.clone(),
            },
            SymVal::Vec(v) => match (&v.base, v.ops.is_empty()) {
                (VecBase::Sym { token, .. }, true) => token.clone(),
                _ => g.fresh_opaque(),
            },
            SymVal::Struct { .. } | SymVal::EnumConcrete { .. } | SymVal::EnumSym { .. } => {
                g.fresh_opaque()
            }
            SymVal::Opaque(_, t) => t.clone(),
        }
    }
}

fn emit_projected_field_eq(
    g: &GlobalCtx<'_>,
    fproj: &SymTerm,
    fv: &SymVal,
    ft: &SymTerm,
    facts: &mut Vec<SymTerm>,
) {
    facts.push(SymTerm::cmp(CmpOp::Eq, fproj.clone(), ft.clone()));
    if matches!(fv, SymVal::Str(_) | SymVal::Vec(_))
        || matches!(fv, SymVal::Struct { struct_id, .. } if g.is_len_collection_struct(*struct_id))
    {
        facts.push(SymTerm::cmp(
            CmpOp::Eq,
            SymTerm::Len(Rc::new(fproj.clone())),
            SymTerm::Len(Rc::new(ft.clone())),
        ));
    }
    if matches!(fv, SymVal::EnumConcrete { .. } | SymVal::EnumSym { .. }) {
        facts.push(SymTerm::cmp(
            CmpOp::Eq,
            SymTerm::VariantTag(Rc::new(fproj.clone())),
            SymTerm::VariantTag(Rc::new(ft.clone())),
        ));
    }
}

/// パラメータ 1 個分の反例復元メタデータ。
#[derive(Clone)]
pub(crate) struct ParamModelSpec {
    pub(crate) name: String,
    pub(crate) val: SymVal,
}

/// `verify` パラメータの型 `ty` から新鮮な記号値 `SymVal` を生成し、細分化条件を `facts` に追加する。
/// 再帰 ADT での無限展開を避けるため、`adt_depth` が上限に達した場合は `Opaque` にフォールバックする。
pub(crate) fn make_symbolic_input(
    g: &mut GlobalCtx<'_>,
    ty: &Ty,
    facts: &mut Vec<SymTerm>,
    model_vars: &mut Vec<SymVar>,
    adt_depth: usize,
) -> R<SymVal> {
    match ty {
        Ty::Refine { base, binder, pred } => {
            let inner = make_symbolic_input(g, base, facts, model_vars, adt_depth)?;
            let term_for_pred = inner.project_refinement_term(g, facts);
            facts.push(pred.subst(*binder, &term_for_pred));
            Ok(inner)
        }
        Ty::Unit => Ok(SymVal::Unit),
        Ty::Int => {
            let sv = g.fresh_sym_var();
            model_vars.push(sv);
            Ok(SymVal::Int(SymTerm::Var(sv)))
        }
        Ty::Float => {
            let sv = g.fresh_sym_var();
            model_vars.push(sv);
            Ok(SymVal::Float(SymTerm::FloatVar(sv)))
        }
        Ty::Bool => {
            let sv = g.fresh_sym_var();
            model_vars.push(sv);
            Ok(SymVal::Bool(SymTerm::Var(sv)))
        }
        Ty::Str => {
            let tok_sv = g.fresh_sym_var();
            model_vars.push(tok_sv);
            let tok = SymTerm::Var(tok_sv);
            let len = SymTerm::Len(Rc::new(tok.clone()));
            facts.push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), len.clone()));
            Ok(SymVal::Str(StrSym::Sym { token: tok, len }))
        }
        Ty::Vec(elem_ty) => {
            let tok_sv = g.fresh_sym_var();
            model_vars.push(tok_sv);
            let tok = SymTerm::Var(tok_sv);
            let len = SymTerm::Len(Rc::new(tok.clone()));
            facts.push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), len.clone()));
            Ok(SymVal::Vec(VecSym {
                elem_ty: (**elem_ty).clone(),
                base: VecBase::Sym { token: tok, len },
                ops: Vec::new(),
            }))
        }
        Ty::Struct(sid, targs) => {
            if adt_depth >= 3 {
                let sv = g.fresh_sym_var();
                return Ok(SymVal::Opaque(ty.clone(), SymTerm::Var(sv)));
            }
            let info = g.ensure_mono_struct(*sid, targs)?;
            let mut fields = Vec::with_capacity(info.fields.len());
            for (fname, fty, _) in &info.fields {
                let fv = make_symbolic_input(g, fty, facts, model_vars, adt_depth + 1)?;
                fields.push((fname.clone(), fv));
            }
            Ok(SymVal::Struct {
                struct_id: *sid,
                type_args: targs.clone(),
                fields,
            })
        }
        Ty::Enum(eid, targs) => {
            let info = g.ensure_mono_enum(*eid, targs)?;
            let vcount = info.variants.len();
            if adt_depth >= 2 || vcount == 0 {
                let sv = g.fresh_sym_var();
                return Ok(SymVal::Opaque(ty.clone(), SymTerm::Var(sv)));
            }
            let tag_sv = g.fresh_sym_var();
            model_vars.push(tag_sv);
            let tag_term = SymTerm::Var(tag_sv);
            facts.push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), tag_term.clone()));
            facts.push(SymTerm::cmp(
                CmpOp::Lt,
                tag_term,
                SymTerm::Int(vcount as i128),
            ));
            let mut variants = Vec::with_capacity(vcount);
            for vinfo in &info.variants {
                let mut vfields = Vec::with_capacity(vinfo.fields.len());
                for (_, fty, _) in &vinfo.fields {
                    // 自己再帰バリアントによる非有界展開を防ぐため深さを進める
                    let is_self_rec = matches!(fty.unrefine(), Ty::Enum(feid, _) if feid == eid);
                    let next_depth = if is_self_rec {
                        adt_depth + 2
                    } else {
                        adt_depth + 1
                    };
                    let fv = make_symbolic_input(g, fty, facts, model_vars, next_depth)?;
                    vfields.push(fv);
                }
                variants.push(vfields);
            }
            Ok(SymVal::EnumSym {
                enum_id: *eid,
                type_args: targs.clone(),
                tag_var: tag_sv,
                variants,
            })
        }
        other => {
            let sv = g.fresh_sym_var();
            let t = SymTerm::Var(sv);
            collect_type_facts(other, &t, facts);
            Ok(SymVal::Opaque(other.clone(), t))
        }
    }
}

/// ソルバのモデル割り当て（`SymVar -> SymTerm`）と事実集合から、`SymVal` を人間可読な Hibana 値文字列へ整形する。
pub(crate) fn render_counterexample_val(
    g: &GlobalCtx<'_>,
    val: &SymVal,
    model: &HashMap<SymVar, SymTerm>,
    facts: &[SymTerm],
) -> String {
    match val {
        SymVal::Unit => "()".into(),
        SymVal::Int(t) => eval_int_in_model(t, model).to_string(),
        SymVal::Float(t) => match t {
            SymTerm::FloatBits(b) => format!("{}", f64::from_bits(*b)),
            SymTerm::FloatVar(v) => match model.get(v) {
                Some(SymTerm::Int(n)) => format!("{n}.0"),
                _ => "0.0".into(),
            },
            _ => "0.0".into(),
        },
        SymVal::Bool(t) => eval_bool_in_model(t, model).to_string(),
        SymVal::Str(s) => match s {
            StrSym::Lit(lit) => format!("'{lit}'"),
            StrSym::Sym { len, .. } => {
                let n = eval_len_in_model(len, model, facts).clamp(0, 8) as usize;
                format!("'{}'", "a".repeat(n))
            }
        },
        SymVal::Struct {
            struct_id, fields, ..
        } => {
            let hst = g.structs_hir[struct_id];
            if hst.is_tuple {
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(_, fv)| render_counterexample_val(g, fv, model, facts))
                    .collect();
                format!("{}({})", hst.name, parts.join(", "))
            } else {
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(fnm, fv)| {
                        format!("{fnm}: {}", render_counterexample_val(g, fv, model, facts))
                    })
                    .collect();
                format!("{} {{ {} }}", hst.name, parts.join(", "))
            }
        }
        SymVal::EnumConcrete {
            enum_id,
            variant_index,
            fields,
            ..
        } => render_enum_variant(g, *enum_id, *variant_index, fields, model, facts),
        SymVal::EnumSym {
            enum_id,
            tag_var,
            variants,
            ..
        } => {
            let idx = match model.get(tag_var) {
                Some(SymTerm::Int(n)) if *n >= 0 && (*n as usize) < variants.len() => *n as usize,
                _ => 0,
            };
            render_enum_variant(g, *enum_id, idx, &variants[idx], model, facts)
        }
        SymVal::Vec(vs) => {
            let n = eval_len_in_model(&vs.len_term(), model, facts).clamp(0, 6) as usize;
            let mut items = Vec::with_capacity(n);
            for i in 0..n {
                items.push(format!("{i}"));
            }
            format!("[{}]", items.join(", "))
        }
        SymVal::Opaque(_, _) => "<opaque>".into(),
    }
}

fn render_enum_variant(
    g: &GlobalCtx<'_>,
    enum_id: HirEnumId,
    variant_index: usize,
    fields: &[SymVal],
    model: &HashMap<SymVar, SymTerm>,
    facts: &[SymTerm],
) -> String {
    let hen = g.enums_hir[&enum_id];
    let hv = &hen.variants[variant_index];
    let vname = &hv.name;
    if fields.is_empty() {
        vname.clone()
    } else if hv.is_record {
        let parts: Vec<String> = hv
            .fields
            .iter()
            .zip(fields)
            .map(|((fnm, _), fv)| {
                format!("{fnm}: {}", render_counterexample_val(g, fv, model, facts))
            })
            .collect();
        format!("{vname} {{ {} }}", parts.join(", "))
    } else {
        let args: Vec<String> = fields
            .iter()
            .map(|fv| render_counterexample_val(g, fv, model, facts))
            .collect();
        format!("{vname}({})", args.join(", "))
    }
}

fn eval_int_in_model(t: &SymTerm, model: &HashMap<SymVar, SymTerm>) -> i128 {
    match t {
        SymTerm::Int(n) => *n,
        SymTerm::Var(v) => match model.get(v) {
            Some(SymTerm::Int(n)) => *n,
            Some(SymTerm::Bool(b)) => i128::from(*b),
            _ => 0,
        },
        SymTerm::Neg(x) => -eval_int_in_model(x, model),
        SymTerm::Add(a, b) => {
            eval_int_in_model(a, model).saturating_add(eval_int_in_model(b, model))
        }
        SymTerm::Sub(a, b) => {
            eval_int_in_model(a, model).saturating_sub(eval_int_in_model(b, model))
        }
        SymTerm::Mul(a, b) => {
            eval_int_in_model(a, model).saturating_mul(eval_int_in_model(b, model))
        }
        _ => 0,
    }
}

fn eval_len_in_model(t: &SymTerm, model: &HashMap<SymVar, SymTerm>, facts: &[SymTerm]) -> i128 {
    if let SymTerm::Int(n) = t {
        return *n;
    }
    let mut sub_facts = facts.to_vec();
    for (v, val) in model {
        if let SymTerm::Int(n) = val {
            sub_facts.push(SymTerm::cmp(CmpOp::Eq, SymTerm::Var(*v), SymTerm::Int(*n)));
        }
    }
    let iv = crate::solver::infer_interval(&sub_facts, t);
    iv.lo.filter(|&l| l >= 0).unwrap_or(0)
}

fn eval_bool_in_model(t: &SymTerm, model: &HashMap<SymVar, SymTerm>) -> bool {
    match t {
        SymTerm::Bool(b) => *b,
        SymTerm::Var(v) => match model.get(v) {
            Some(SymTerm::Bool(b)) => *b,
            Some(SymTerm::Int(n)) => *n != 0,
            _ => false,
        },
        SymTerm::Not(x) => !eval_bool_in_model(x, model),
        SymTerm::And(a, b) => eval_bool_in_model(a, model) && eval_bool_in_model(b, model),
        SymTerm::Or(a, b) => eval_bool_in_model(a, model) || eval_bool_in_model(b, model),
        SymTerm::Cmp(op, a, b) => {
            let la = eval_int_in_model(a, model);
            let lb = eval_int_in_model(b, model);
            match op {
                CmpOp::Eq => la == lb,
                CmpOp::Ne => la != lb,
                CmpOp::Lt => la < lb,
                CmpOp::Le => la <= lb,
                CmpOp::Gt => la > lb,
                CmpOp::Ge => la >= lb,
            }
        }
        _ => false,
    }
}

impl<'g, 'a> super::engine::SymEngine<'g, 'a> {
    /// 構造的等値（`int`, `bool`, `String`, `Struct`, `Enum`, `Vec`, `Opaque`）を記号論理式 `SymTerm` へ変換する。
    pub(crate) fn sym_vals_eq(&mut self, a: &SymVal, b: &SymVal) -> SymTerm {
        match (a, b) {
            (SymVal::Unit, SymVal::Unit) => SymTerm::Bool(true),
            (SymVal::Int(x), SymVal::Int(y)) | (SymVal::Float(x), SymVal::Float(y)) => {
                SymTerm::cmp(CmpOp::Eq, x.clone(), y.clone())
            }
            (SymVal::Bool(x), SymVal::Bool(y)) => {
                let bx = self.as_bool_term(&SymVal::Bool(x.clone()));
                let by = self.as_bool_term(&SymVal::Bool(y.clone()));
                SymTerm::or(
                    SymTerm::and(bx.clone(), by.clone()),
                    SymTerm::and(SymTerm::not(bx), SymTerm::not(by)),
                )
            }
            (SymVal::Str(sa), SymVal::Str(sb)) => match (sa, sb) {
                (StrSym::Lit(x), StrSym::Lit(y)) => SymTerm::Bool(x == y),
                _ => SymTerm::and(
                    SymTerm::cmp(CmpOp::Eq, sa.len_term(), sb.len_term()),
                    SymTerm::cmp(CmpOp::Eq, sa.token_term(), sb.token_term()),
                ),
            },
            (SymVal::Struct { fields: fa, .. }, SymVal::Struct { fields: fb, .. }) => {
                let mut acc = SymTerm::Bool(true);
                for ((_, va), (_, vb)) in fa.iter().zip(fb) {
                    acc = SymTerm::and(acc, self.sym_vals_eq(va, vb));
                }
                acc
            }
            (
                SymVal::EnumConcrete {
                    variant_index: va,
                    fields: fa,
                    ..
                },
                SymVal::EnumConcrete {
                    variant_index: vb,
                    fields: fb,
                    ..
                },
            ) => {
                if va != vb {
                    return SymTerm::Bool(false);
                }
                let mut acc = SymTerm::Bool(true);
                for (xa, xb) in fa.iter().zip(fb) {
                    acc = SymTerm::and(acc, self.sym_vals_eq(xa, xb));
                }
                acc
            }
            (
                SymVal::EnumSym {
                    tag_var, variants, ..
                },
                SymVal::EnumConcrete {
                    variant_index,
                    fields,
                    ..
                },
            )
            | (
                SymVal::EnumConcrete {
                    variant_index,
                    fields,
                    ..
                },
                SymVal::EnumSym {
                    tag_var, variants, ..
                },
            ) => {
                let mut acc = SymTerm::cmp(
                    CmpOp::Eq,
                    SymTerm::Var(*tag_var),
                    SymTerm::Int(*variant_index as i128),
                );
                if let Some(vfields) = variants.get(*variant_index) {
                    for (xa, xb) in vfields.iter().zip(fields) {
                        acc = SymTerm::and(acc, self.sym_vals_eq(xa, xb));
                    }
                }
                acc
            }
            (
                SymVal::EnumSym {
                    tag_var: ta,
                    variants: va,
                    ..
                },
                SymVal::EnumSym {
                    tag_var: tb,
                    variants: vb,
                    ..
                },
            ) => {
                let mut disj = SymTerm::Bool(false);
                for (idx, (fa, fb)) in va.iter().zip(vb).enumerate() {
                    let mut conj = SymTerm::and(
                        SymTerm::cmp(CmpOp::Eq, SymTerm::Var(*ta), SymTerm::Int(idx as i128)),
                        SymTerm::cmp(CmpOp::Eq, SymTerm::Var(*tb), SymTerm::Int(idx as i128)),
                    );
                    for (xa, xb) in fa.iter().zip(fb) {
                        conj = SymTerm::and(conj, self.sym_vals_eq(xa, xb));
                    }
                    disj = SymTerm::or(disj, conj);
                }
                disj
            }
            (SymVal::Vec(va), SymVal::Vec(vb)) => self.vec_syms_eq(va, vb),
            (SymVal::Opaque(_, ta), SymVal::Opaque(_, tb)) => {
                SymTerm::cmp(CmpOp::Eq, ta.clone(), tb.clone())
            }
            _ => SymTerm::Bool(false),
        }
    }

    fn vec_syms_eq(&mut self, a: &VecSym, b: &VecSym) -> SymTerm {
        if a == b {
            return SymTerm::Bool(true);
        }
        if matches!(a.base, VecBase::Empty)
            && matches!(b.base, VecBase::Empty)
            && a.ops.iter().all(|o| matches!(o, VecOp::Push(_)))
            && b.ops.iter().all(|o| matches!(o, VecOp::Push(_)))
        {
            if a.ops.len() != b.ops.len() {
                return SymTerm::Bool(false);
            }
            let mut acc = SymTerm::Bool(true);
            for (oa, ob) in a.ops.iter().zip(&b.ops) {
                if let (VecOp::Push(ea), VecOp::Push(eb)) = (oa, ob) {
                    acc = SymTerm::and(acc, self.sym_vals_eq(ea, eb));
                }
            }
            return acc;
        }
        let len_eq = SymTerm::cmp(CmpOp::Eq, a.len_term(), b.len_term());
        match (&a.base, a.ops.is_empty(), &b.base, b.ops.is_empty()) {
            (VecBase::Sym { token: ta, .. }, true, VecBase::Sym { token: tb, .. }, true) => {
                SymTerm::and(len_eq, SymTerm::cmp(CmpOp::Eq, ta.clone(), tb.clone()))
            }
            _ => SymTerm::Bool(false),
        }
    }
}
