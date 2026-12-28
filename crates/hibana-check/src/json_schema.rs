//! `std::json::schema<T>()` / `schema_str<T>()` のコンパイル時 JSON Schema (Draft 2020-12) 自動導出。
//!
//! 単相化済みの型 `T` の構造（プリミティブ・`Option`・`Vec`・`Set`・`Map`・`struct`・`enum`・再帰 ADT）と
//! 細分化述語（数値区間・浮動小数点区間・文字列長・配列長・有限リテラル `enum`/`const`・構造体横断不変条件）から、
//! `JsonValue` を構築する純粋な Typed Core IR 式をコンパイル時に直接合成する。

use crate::decl::GlobalCtx;
use crate::json_ir::{JsonCoreMeta, ir_bool, ir_int, ir_str};
use crate::json_schema_pred::{
    extract_finite_int_domain, extract_finite_str_domain, extract_float_bounds, format_sym_pred,
    refinement_mentions_field,
};
use crate::mono::{CheckedExpr, FnChecker};
use crate::refine::expr_to_block;
use crate::smt::{SymTerm, SymVar};
use crate::solver::infer_interval;
use crate::ty::{Ty, collect_type_facts};
use hibana_core::{CmpOp, Expr, ExprKind, FnId, Function, Lit, PhysicalRep};
use hibana_hir::{HirEnumId, HirStructId, HirType};
use hibana_span::{R, Span};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// コンパイル時に確定した JSON 値の中間表現（`JsonValue` の Core IR 定数式へ一括変換される）。
#[derive(Clone, Debug, PartialEq)]
enum SchemaVal {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Arr(Vec<SchemaVal>),
    Obj(Vec<(String, SchemaVal)>),
}

impl SchemaVal {
    fn to_core_expr(&self, meta: &JsonCoreMeta, span: Span) -> Expr {
        let jv_var = |v_idx: usize, fields: Vec<Expr>| {
            Expr::new(
                ExprKind::EnumLit {
                    enum_id: meta.jv_core_id,
                    variant_index: v_idx,
                    fields,
                },
                meta.jv_rep.clone(),
                span,
            )
        };
        match self {
            Self::Bool(b) => jv_var(1, vec![ir_bool(*b, span)]),
            Self::Int(n) => jv_var(2, vec![ir_int(*n, span)]),
            Self::Float(x) => jv_var(
                3,
                vec![Expr::new(
                    ExprKind::Lit(Lit::Float(*x)),
                    PhysicalRep::Float64,
                    span,
                )],
            ),
            Self::Str(s) => jv_var(4, vec![ir_str(s.clone(), span)]),
            Self::Arr(items) => {
                let elems = items.iter().map(|it| it.to_core_expr(meta, span)).collect();
                let vec_lit = Expr::new(
                    ExprKind::VecLit {
                        elem_rep: meta.jv_rep.clone(),
                        elems,
                    },
                    PhysicalRep::Vec(Box::new(meta.jv_rep.clone())),
                    span,
                );
                jv_var(5, vec![vec_lit])
            }
            Self::Obj(entries) => {
                let pairs = entries
                    .iter()
                    .map(|(k, v)| {
                        Expr::new(
                            ExprKind::StructLit {
                                struct_id: meta.pair_core_id,
                                fields: vec![ir_str(k.clone(), span), v.to_core_expr(meta, span)],
                            },
                            meta.pair_rep.clone(),
                            span,
                        )
                    })
                    .collect();
                let vec_lit = Expr::new(
                    ExprKind::VecLit {
                        elem_rep: meta.pair_rep.clone(),
                        elems: pairs,
                    },
                    PhysicalRep::Vec(Box::new(meta.pair_rep.clone())),
                    span,
                );
                jv_var(6, vec![vec_lit])
            }
        }
    }

    fn to_json_string(&self) -> String {
        match self {
            Self::Bool(b) => if *b { "true" } else { "false" }.into(),
            Self::Int(n) => n.to_string(),
            Self::Float(x) => x.to_string(),
            Self::Str(s) => quote_json_str(s),
            Self::Arr(items) => {
                let ps: Vec<String> = items.iter().map(Self::to_json_string).collect();
                format!("[{}]", ps.join(","))
            }
            Self::Obj(entries) => {
                let ps: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| format!("{}:{}", quote_json_str(k), v.to_json_string()))
                    .collect();
                format!("{{{}}}", ps.join(","))
            }
        }
    }
}

fn quote_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        let cp = ch as u32;
        match cp {
            34 => out.push_str("\\\""),
            92 => out.push_str("\\\\"),
            8 => out.push_str("\\b"),
            12 => out.push_str("\\f"),
            10 => out.push_str("\\n"),
            13 => out.push_str("\\r"),
            9 => out.push_str("\\t"),
            0..=31 => out.push_str(&format!("\\u{cp:04x}")),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

struct SchemaBuilder<'g, 'a> {
    g: &'g mut GlobalCtx<'a>,
    active_adts: Vec<String>,
    used_refs: HashSet<String>,
    building_defs: HashSet<String>,
    defs: Vec<(String, SchemaVal)>,
    adt_def_names: HashMap<String, String>,
    used_def_names: HashSet<String>,
}

impl<'g, 'a> SchemaBuilder<'g, 'a> {
    fn new(g: &'g mut GlobalCtx<'a>) -> Self {
        Self {
            g,
            active_adts: Vec::new(),
            used_refs: HashSet::new(),
            building_defs: HashSet::new(),
            defs: Vec::new(),
            adt_def_names: HashMap::new(),
            used_def_names: HashSet::new(),
        }
    }

    fn build_root(&mut self, ty: &Ty) -> R<SchemaVal> {
        let root = self.build_ty(ty)?;
        let mut out = vec![(
            "$schema".to_string(),
            SchemaVal::Str("https://json-schema.org/draft/2020-12/schema".to_string()),
        )];
        if !self.defs.is_empty() {
            out.push(("$defs".to_string(), SchemaVal::Obj(self.defs.clone())));
        }
        if let SchemaVal::Obj(entries) = root {
            for (k, v) in entries {
                if k != "$schema" && k != "$defs" {
                    out.push((k, v));
                }
            }
        } else {
            out.push(("allOf".to_string(), SchemaVal::Arr(vec![root])));
        }
        Ok(SchemaVal::Obj(out))
    }

    fn alloc_def_name(&mut self, adt_key: &str, raw_base: &str) -> String {
        if let Some(existing) = self.adt_def_names.get(adt_key) {
            return existing.clone();
        }
        let clean: String = raw_base
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let mut cand = if clean.is_empty() {
            "Type".to_string()
        } else {
            clean.clone()
        };
        let mut seq = 2usize;
        while self.used_def_names.contains(&cand) {
            cand = format!("{clean}_{seq}");
            seq += 1;
        }
        self.used_def_names.insert(cand.clone());
        self.adt_def_names.insert(adt_key.to_string(), cand.clone());
        cand
    }

    fn build_ty(&mut self, ty: &Ty) -> R<SchemaVal> {
        let base = ty.unrefine();
        match base {
            Ty::Unit => Ok(SchemaVal::Obj(vec![(
                "type".into(),
                SchemaVal::Str("null".into()),
            )])),
            Ty::Bool => Ok(self.build_bool_schema(ty)),
            Ty::Int => Ok(self.build_int_schema(ty)),
            Ty::Float => Ok(self.build_float_schema(ty)),
            Ty::Str => Ok(self.build_str_schema(ty)),
            Ty::Vec(elem_ty) => {
                let mut entries = vec![
                    ("type".into(), SchemaVal::Str("array".into())),
                    ("items".into(), self.build_ty(elem_ty)?),
                ];
                self.append_len_bounds(ty, "minItems", "maxItems", &mut entries);
                Ok(SchemaVal::Obj(entries))
            }
            Ty::Enum(eid, _) if Some(*eid) == self.g.hir.json_value_enum => {
                Ok(SchemaVal::Obj(Vec::new()))
            }
            Ty::Enum(eid, targs) if *eid == self.g.hir.option_enum && targs.len() == 1 => {
                let inner = self.build_ty(&targs[0])?;
                if !matches!(ty, Ty::Refine { .. }) {
                    return Ok(wrap_nullable_schema(inner));
                }
                let st = SymTerm::Var(self.g.fresh_sym_var());
                let mut facts = Vec::new();
                collect_type_facts(ty, &st, &mut facts);
                let tag = SymTerm::VariantTag(Rc::new(st.clone()));
                let none_ok = {
                    let mut f = facts.clone();
                    f.push(SymTerm::cmp(
                        CmpOp::Eq,
                        tag.clone(),
                        SymTerm::Str("None".into()),
                    ));
                    !self.g.prover.is_unsat(&f)
                };
                let some_ok = {
                    let mut f = facts;
                    f.push(SymTerm::cmp(CmpOp::Eq, tag, SymTerm::Str("Some".into())));
                    let vf = SymTerm::Field(Rc::new(st), "value".into());
                    collect_type_facts(&targs[0], &vf, &mut f);
                    !self.g.prover.is_unsat(&f)
                };
                match (none_ok, some_ok) {
                    (false, true) => Ok(if refinement_mentions_field(ty) {
                        attach_struct_refinement_meta(ty, inner)
                    } else {
                        inner
                    }),
                    (true, false) => Ok(SchemaVal::Obj(vec![(
                        "type".into(),
                        SchemaVal::Str("null".into()),
                    )])),
                    _ => Ok(attach_struct_refinement_meta(
                        ty,
                        wrap_nullable_schema(inner),
                    )),
                }
            }
            Ty::Struct(sid, targs) if Some(*sid) == self.g.hir.set_struct && targs.len() == 1 => {
                let mut entries = vec![
                    ("type".into(), SchemaVal::Str("array".into())),
                    ("items".into(), self.build_ty(&targs[0])?),
                    ("uniqueItems".into(), SchemaVal::Bool(true)),
                ];
                self.append_len_bounds(ty, "minItems", "maxItems", &mut entries);
                Ok(SchemaVal::Obj(entries))
            }
            Ty::Struct(sid, targs) if Some(*sid) == self.g.hir.map_struct && targs.len() == 2 => {
                self.build_map_schema(ty, &targs[0], &targs[1])
            }
            Ty::Struct(sid, targs) => {
                let mut base_schema = self.build_struct_with_cycle_guard(*sid, targs)?;
                if matches!(ty, Ty::Refine { .. }) {
                    base_schema = attach_struct_refinement_meta(ty, base_schema);
                }
                Ok(base_schema)
            }
            Ty::Enum(eid, targs) => {
                if matches!(ty, Ty::Refine { .. }) {
                    self.build_refined_enum_schema(ty, *eid, targs)
                } else {
                    self.build_enum_with_cycle_guard(*eid, targs)
                }
            }
            _ => self
                .g
                .err("std::json::schema に対応していない型です", Span::default()),
        }
    }

    fn build_bool_schema(&mut self, ty: &Ty) -> SchemaVal {
        let mut entries = vec![("type".into(), SchemaVal::Str("boolean".into()))];
        if matches!(ty, Ty::Refine { .. }) {
            let sv = self.g.fresh_sym_var();
            let st = SymTerm::Var(sv);
            let mut facts = Vec::new();
            collect_type_facts(ty, &st, &mut facts);
            let t_ok = {
                let mut f = facts.clone();
                f.push(SymTerm::cmp(CmpOp::Eq, st.clone(), SymTerm::Bool(true)));
                !self.g.prover.is_unsat(&f)
            };
            let f_ok = {
                let mut f = facts;
                f.push(SymTerm::cmp(CmpOp::Eq, st, SymTerm::Bool(false)));
                !self.g.prover.is_unsat(&f)
            };
            match (t_ok, f_ok) {
                (true, false) => entries.push(("const".into(), SchemaVal::Bool(true))),
                (false, true) => entries.push(("const".into(), SchemaVal::Bool(false))),
                _ => {}
            }
        }
        SchemaVal::Obj(entries)
    }

    fn build_int_schema(&mut self, ty: &Ty) -> SchemaVal {
        let mut entries = vec![("type".into(), SchemaVal::Str("integer".into()))];
        if !matches!(ty, Ty::Refine { .. }) {
            return SchemaVal::Obj(entries);
        }
        let sv = self.g.fresh_sym_var();
        let st = SymTerm::Var(sv);
        let mut facts = Vec::new();
        collect_type_facts(ty, &st, &mut facts);
        if let Some(vals) = extract_finite_int_domain(&facts, &st) {
            if vals.len() == 1 {
                entries.push(("const".into(), SchemaVal::Int(vals[0])));
            } else {
                entries.push((
                    "enum".into(),
                    SchemaVal::Arr(vals.into_iter().map(SchemaVal::Int).collect()),
                ));
            }
            return SchemaVal::Obj(entries);
        }
        let iv = infer_interval(&facts, &st);
        if let Some(lo) = iv.lo
            && let Ok(lo64) = i64::try_from(lo)
        {
            if let Some(hi) = iv.hi
                && lo == hi
            {
                entries.push(("const".into(), SchemaVal::Int(lo64)));
                return SchemaVal::Obj(entries);
            }
            entries.push(("minimum".into(), SchemaVal::Int(lo64)));
        }
        if let Some(hi) = iv.hi
            && let Ok(hi64) = i64::try_from(hi)
        {
            entries.push(("maximum".into(), SchemaVal::Int(hi64)));
        }
        SchemaVal::Obj(entries)
    }

    fn build_float_schema(&mut self, ty: &Ty) -> SchemaVal {
        let mut entries = vec![("type".into(), SchemaVal::Str("number".into()))];
        if !matches!(ty, Ty::Refine { .. }) {
            return SchemaVal::Obj(entries);
        }
        let sv = self.g.fresh_sym_var();
        let st = SymTerm::FloatVar(sv);
        let mut facts = Vec::new();
        collect_type_facts(ty, &st, &mut facts);
        let bounds = extract_float_bounds(&facts, &st);
        if let Some(cv) = bounds.const_val {
            entries.push(("const".into(), SchemaVal::Float(cv)));
            return SchemaVal::Obj(entries);
        }
        if let Some((lo, strict)) = bounds.lower {
            let key = if strict {
                "exclusiveMinimum"
            } else {
                "minimum"
            };
            entries.push((key.into(), SchemaVal::Float(lo)));
        }
        if let Some((hi, strict)) = bounds.upper {
            let key = if strict {
                "exclusiveMaximum"
            } else {
                "maximum"
            };
            entries.push((key.into(), SchemaVal::Float(hi)));
        }
        SchemaVal::Obj(entries)
    }

    fn build_str_schema(&mut self, ty: &Ty) -> SchemaVal {
        let mut entries = vec![("type".into(), SchemaVal::Str("string".into()))];
        if !matches!(ty, Ty::Refine { .. }) {
            return SchemaVal::Obj(entries);
        }
        let sv = self.g.fresh_sym_var();
        let st = SymTerm::Var(sv);
        let mut facts = Vec::new();
        collect_type_facts(ty, &st, &mut facts);
        if let Some(vals) = extract_finite_str_domain(&facts, &st) {
            if vals.len() == 1 {
                entries.push((
                    "const".into(),
                    SchemaVal::Str(vals.into_iter().next().unwrap()),
                ));
            } else {
                entries.push((
                    "enum".into(),
                    SchemaVal::Arr(vals.into_iter().map(SchemaVal::Str).collect()),
                ));
            }
            return SchemaVal::Obj(entries);
        }
        self.append_len_bounds(ty, "minLength", "maxLength", &mut entries);
        SchemaVal::Obj(entries)
    }

    fn append_len_bounds(
        &mut self,
        ty: &Ty,
        min_key: &str,
        max_key: &str,
        entries: &mut Vec<(String, SchemaVal)>,
    ) {
        if !matches!(ty, Ty::Refine { .. }) {
            return;
        }
        let sv = self.g.fresh_sym_var();
        let st = SymTerm::Var(sv);
        let len_term = SymTerm::Len(Rc::new(st.clone()));
        let mut facts = vec![SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), len_term.clone())];
        if let Ty::Struct(sid, _) = ty.unrefine()
            && let Some(bf) = self.g.len_collection_backing_field(*sid)
        {
            let b_len = SymTerm::Len(Rc::new(SymTerm::Field(Rc::new(st.clone()), bf.into())));
            facts.push(SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), b_len.clone()));
            facts.push(SymTerm::cmp(CmpOp::Eq, len_term.clone(), b_len));
        }
        collect_type_facts(ty, &st, &mut facts);
        let iv = infer_interval(&facts, &len_term);
        if let Some(lo) = iv.lo
            && lo > 0
            && let Ok(lo64) = i64::try_from(lo)
        {
            entries.push((min_key.into(), SchemaVal::Int(lo64)));
        }
        if let Some(hi) = iv.hi
            && let Ok(hi64) = i64::try_from(hi)
        {
            entries.push((max_key.into(), SchemaVal::Int(hi64)));
        }
    }

    fn build_map_schema(&mut self, map_ty: &Ty, k_ty: &Ty, v_ty: &Ty) -> R<SchemaVal> {
        let v_schema = self.build_ty(v_ty)?;
        if *k_ty.unrefine() == Ty::Str {
            let mut entries = vec![
                ("type".into(), SchemaVal::Str("object".into())),
                ("additionalProperties".into(), v_schema),
            ];
            if matches!(k_ty, Ty::Refine { .. }) {
                entries.push(("propertyNames".into(), self.build_str_schema(k_ty)));
            }
            self.append_len_bounds(map_ty, "minProperties", "maxProperties", &mut entries);
            Ok(SchemaVal::Obj(entries))
        } else {
            let k_schema = self.build_ty(k_ty)?;
            let pair_item = SchemaVal::Obj(vec![
                ("type".into(), SchemaVal::Str("array".into())),
                (
                    "prefixItems".into(),
                    SchemaVal::Arr(vec![k_schema, v_schema]),
                ),
                ("items".into(), SchemaVal::Bool(false)),
                ("minItems".into(), SchemaVal::Int(2)),
                ("maxItems".into(), SchemaVal::Int(2)),
            ]);
            let mut entries = vec![
                ("type".into(), SchemaVal::Str("array".into())),
                ("items".into(), pair_item),
            ];
            self.append_len_bounds(map_ty, "minItems", "maxItems", &mut entries);
            Ok(SchemaVal::Obj(entries))
        }
    }

    fn build_struct_with_cycle_guard(&mut self, sid: HirStructId, targs: &[Ty]) -> R<SchemaVal> {
        let adt_key = format!("S:{}:{targs:?}", sid.0);
        let raw_name = self.g.structs_hir[&sid].name.clone();
        if self.active_adts.contains(&adt_key) {
            self.used_refs.insert(adt_key.clone());
            let dname = self.alloc_def_name(&adt_key, &raw_name);
            return Ok(SchemaVal::Obj(vec![(
                "$ref".into(),
                SchemaVal::Str(format!("#/$defs/{dname}")),
            )]));
        }
        self.active_adts.push(adt_key.clone());
        let built = self.build_struct_inner(sid, targs)?;
        self.active_adts.pop();
        if self.used_refs.contains(&adt_key) {
            let dname = self.alloc_def_name(&adt_key, &raw_name);
            if self.building_defs.insert(adt_key) {
                self.defs.push((dname.clone(), built));
            }
            return Ok(SchemaVal::Obj(vec![(
                "$ref".into(),
                SchemaVal::Str(format!("#/$defs/{dname}")),
            )]));
        }
        Ok(built)
    }

    fn build_struct_inner(&mut self, sid: HirStructId, targs: &[Ty]) -> R<SchemaVal> {
        let hst = self.g.structs_hir[&sid];
        let mono_st = self.g.ensure_mono_struct(sid, targs)?;
        if hst.is_tuple && mono_st.fields.len() == 1 {
            return self.build_ty(&mono_st.fields[0].1);
        }
        if hst.is_tuple {
            let mut prefix = Vec::with_capacity(mono_st.fields.len());
            for (_, fty, _) in &mono_st.fields {
                prefix.push(self.build_ty(fty)?);
            }
            let n = mono_st.fields.len() as i64;
            return Ok(SchemaVal::Obj(vec![
                ("type".into(), SchemaVal::Str("array".into())),
                ("prefixItems".into(), SchemaVal::Arr(prefix)),
                ("items".into(), SchemaVal::Bool(false)),
                ("minItems".into(), SchemaVal::Int(n)),
                ("maxItems".into(), SchemaVal::Int(n)),
            ]));
        }
        let mut props = Vec::with_capacity(mono_st.fields.len());
        let mut required = Vec::new();
        for (fname, fty, _) in &mono_st.fields {
            props.push((fname.clone(), self.build_ty(fty)?));
            let is_optional = matches!(
                fty,
                Ty::Enum(eid, args) if *eid == self.g.hir.option_enum && args.len() == 1
            );
            if !is_optional {
                required.push(SchemaVal::Str(fname.clone()));
            }
        }
        let mut entries = vec![
            ("type".into(), SchemaVal::Str("object".into())),
            ("properties".into(), SchemaVal::Obj(props)),
        ];
        if !required.is_empty() {
            entries.push(("required".into(), SchemaVal::Arr(required)));
        }
        entries.push(("additionalProperties".into(), SchemaVal::Bool(false)));
        Ok(SchemaVal::Obj(entries))
    }

    fn build_enum_with_cycle_guard(&mut self, eid: HirEnumId, targs: &[Ty]) -> R<SchemaVal> {
        let adt_key = format!("E:{}:{targs:?}", eid.0);
        let raw_name = self.g.enums_hir[&eid].name.clone();
        if self.active_adts.contains(&adt_key) {
            self.used_refs.insert(adt_key.clone());
            let dname = self.alloc_def_name(&adt_key, &raw_name);
            return Ok(SchemaVal::Obj(vec![(
                "$ref".into(),
                SchemaVal::Str(format!("#/$defs/{dname}")),
            )]));
        }
        self.active_adts.push(adt_key.clone());
        let built = self.build_enum_inner(eid, targs)?;
        self.active_adts.pop();
        if self.used_refs.contains(&adt_key) {
            let dname = self.alloc_def_name(&adt_key, &raw_name);
            if self.building_defs.insert(adt_key) {
                self.defs.push((dname.clone(), built));
            }
            return Ok(SchemaVal::Obj(vec![(
                "$ref".into(),
                SchemaVal::Str(format!("#/$defs/{dname}")),
            )]));
        }
        Ok(built)
    }

    fn build_enum_inner(&mut self, eid: HirEnumId, targs: &[Ty]) -> R<SchemaVal> {
        let hen = self.g.enums_hir[&eid];
        let mono_en = self.g.ensure_mono_enum(eid, targs)?;
        if hen.variants.iter().all(|v| v.fields.is_empty()) {
            let names = hen
                .variants
                .iter()
                .map(|v| SchemaVal::Str(v.name.clone()))
                .collect();
            return Ok(SchemaVal::Obj(vec![
                ("type".into(), SchemaVal::Str("string".into())),
                ("enum".into(), SchemaVal::Arr(names)),
            ]));
        }
        let mut branches = Vec::with_capacity(mono_en.variants.len());
        for v_idx in 0..mono_en.variants.len() {
            branches.push(self.build_enum_variant_branch(eid, &mono_en, v_idx)?);
        }
        Ok(SchemaVal::Obj(vec![(
            "oneOf".into(),
            SchemaVal::Arr(branches),
        )]))
    }

    fn build_refined_enum_schema(&mut self, ty: &Ty, eid: HirEnumId, targs: &[Ty]) -> R<SchemaVal> {
        let hen = self.g.enums_hir[&eid];
        let mono_en = self.g.ensure_mono_enum(eid, targs)?;
        let st = SymTerm::Var(self.g.fresh_sym_var());
        let mut base_facts = Vec::new();
        collect_type_facts(ty, &st, &mut base_facts);
        let tag_term = SymTerm::VariantTag(Rc::new(st.clone()));

        let mut reachable: Vec<usize> = Vec::new();
        for (v_idx, mv) in mono_en.variants.iter().enumerate() {
            let raw_vname = &self.g.enums_hir[&eid].variants[v_idx].name;
            let mut probe = base_facts.clone();
            probe.push(SymTerm::cmp(
                CmpOp::Eq,
                tag_term.clone(),
                SymTerm::Str(raw_vname.as_str().into()),
            ));
            for (fname, fty, _) in &mv.fields {
                let fsym = SymTerm::Field(Rc::new(st.clone()), fname.clone());
                collect_type_facts(fty, &fsym, &mut probe);
            }
            if !self.g.prover.is_unsat(&probe) {
                reachable.push(v_idx);
            }
        }
        if reachable.is_empty() {
            reachable.extend(0..mono_en.variants.len());
        }

        if hen.variants.iter().all(|v| v.fields.is_empty()) {
            if reachable.len() == 1 {
                let vname = hen.variants[reachable[0]].name.clone();
                return Ok(SchemaVal::Obj(vec![
                    ("type".into(), SchemaVal::Str("string".into())),
                    ("const".into(), SchemaVal::Str(vname)),
                ]));
            }
            let names = reachable
                .into_iter()
                .map(|idx| SchemaVal::Str(hen.variants[idx].name.clone()))
                .collect();
            return Ok(SchemaVal::Obj(vec![
                ("type".into(), SchemaVal::Str("string".into())),
                ("enum".into(), SchemaVal::Arr(names)),
            ]));
        }

        let mut branches = Vec::with_capacity(reachable.len());
        for v_idx in reachable {
            branches.push(self.build_enum_variant_branch(eid, &mono_en, v_idx)?);
        }
        let base_schema = if branches.len() == 1 {
            branches.pop().unwrap()
        } else {
            SchemaVal::Obj(vec![("oneOf".into(), SchemaVal::Arr(branches))])
        };
        Ok(attach_struct_refinement_meta(ty, base_schema))
    }

    fn build_enum_variant_branch(
        &mut self,
        eid: HirEnumId,
        mono_en: &crate::decl::MonoEnumInfo,
        v_idx: usize,
    ) -> R<SchemaVal> {
        let hen = self.g.enums_hir[&eid];
        let mv = &mono_en.variants[v_idx];
        let vname = hen.variants[v_idx].name.clone();
        let is_record = hen.variants[v_idx].is_record;
        let type_prop = (
            "type".into(),
            SchemaVal::Obj(vec![("const".into(), SchemaVal::Str(vname))]),
        );
        if mv.fields.is_empty() {
            Ok(SchemaVal::Obj(vec![
                ("type".into(), SchemaVal::Str("object".into())),
                ("properties".into(), SchemaVal::Obj(vec![type_prop])),
                (
                    "required".into(),
                    SchemaVal::Arr(vec![SchemaVal::Str("type".into())]),
                ),
                ("additionalProperties".into(), SchemaVal::Bool(false)),
            ]))
        } else if is_record {
            let mut props = Vec::with_capacity(1 + mv.fields.len());
            props.push(type_prop);
            let mut required = vec![SchemaVal::Str("type".into())];
            for (fname, fty, _) in &mv.fields {
                props.push((fname.clone(), self.build_ty(fty)?));
                let is_optional = matches!(
                    fty,
                    Ty::Enum(oeid, args) if *oeid == self.g.hir.option_enum && args.len() == 1
                );
                if !is_optional {
                    required.push(SchemaVal::Str(fname.clone()));
                }
            }
            Ok(SchemaVal::Obj(vec![
                ("type".into(), SchemaVal::Str("object".into())),
                ("properties".into(), SchemaVal::Obj(props)),
                ("required".into(), SchemaVal::Arr(required)),
                ("additionalProperties".into(), SchemaVal::Bool(false)),
            ]))
        } else if mv.fields.len() == 1 {
            let val_s = self.build_ty(&mv.fields[0].1)?;
            Ok(SchemaVal::Obj(vec![
                ("type".into(), SchemaVal::Str("object".into())),
                (
                    "properties".into(),
                    SchemaVal::Obj(vec![type_prop, ("value".into(), val_s)]),
                ),
                (
                    "required".into(),
                    SchemaVal::Arr(vec![
                        SchemaVal::Str("type".into()),
                        SchemaVal::Str("value".into()),
                    ]),
                ),
                ("additionalProperties".into(), SchemaVal::Bool(false)),
            ]))
        } else {
            let mut prefix = Vec::with_capacity(mv.fields.len());
            for (_, fty, _) in &mv.fields {
                prefix.push(self.build_ty(fty)?);
            }
            let n = mv.fields.len() as i64;
            let tuple_val = SchemaVal::Obj(vec![
                ("type".into(), SchemaVal::Str("array".into())),
                ("prefixItems".into(), SchemaVal::Arr(prefix)),
                ("items".into(), SchemaVal::Bool(false)),
                ("minItems".into(), SchemaVal::Int(n)),
                ("maxItems".into(), SchemaVal::Int(n)),
            ]);
            Ok(SchemaVal::Obj(vec![
                ("type".into(), SchemaVal::Str("object".into())),
                (
                    "properties".into(),
                    SchemaVal::Obj(vec![type_prop, ("value".into(), tuple_val)]),
                ),
                (
                    "required".into(),
                    SchemaVal::Arr(vec![
                        SchemaVal::Str("type".into()),
                        SchemaVal::Str("value".into()),
                    ]),
                ),
                ("additionalProperties".into(), SchemaVal::Bool(false)),
            ]))
        }
    }
}

fn wrap_nullable_schema(inner: SchemaVal) -> SchemaVal {
    if let SchemaVal::Obj(entries) = &inner
        && entries.len() == 1
        && entries[0].0 == "type"
        && let SchemaVal::Str(tname) = &entries[0].1
    {
        return SchemaVal::Obj(vec![(
            "type".into(),
            SchemaVal::Arr(vec![
                SchemaVal::Str(tname.clone()),
                SchemaVal::Str("null".into()),
            ]),
        )]);
    }
    SchemaVal::Obj(vec![(
        "anyOf".into(),
        SchemaVal::Arr(vec![
            inner,
            SchemaVal::Obj(vec![("type".into(), SchemaVal::Str("null".into()))]),
        ]),
    )])
}

fn attach_struct_refinement_meta(ty: &Ty, base_schema: SchemaVal) -> SchemaVal {
    let mut preds = Vec::new();
    let mut cur = ty;
    let canon_var = SymTerm::Var(SymVar(999_999));
    while let Ty::Refine { base, binder, pred } = cur {
        let norm = pred.subst(*binder, &canon_var);
        preds.push(format_sym_pred(&norm, &canon_var));
        cur = base;
    }
    preds.reverse();
    let desc = preds.join(" && ");
    if let SchemaVal::Obj(mut entries) = base_schema {
        entries.push(("x-hibana-refinement".into(), SchemaVal::Str(desc)));
        SchemaVal::Obj(entries)
    } else {
        SchemaVal::Obj(vec![
            ("allOf".into(), SchemaVal::Arr(vec![base_schema])),
            ("x-hibana-refinement".into(), SchemaVal::Str(desc)),
        ])
    }
}

impl<'a> GlobalCtx<'a> {
    pub(crate) fn derive_json_schema_string(&mut self, ty: &Ty, span: Span) -> R<String> {
        self.validate_json_serializable_ty(ty, span)?;
        let mut builder = SchemaBuilder::new(self);
        let val = builder.build_root(ty)?;
        Ok(val.to_json_string())
    }

    pub(crate) fn ensure_json_schema_fn(&mut self, ty: &Ty, span: Span) -> R<(FnId, PhysicalRep)> {
        self.validate_json_serializable_ty(ty, span)?;
        let meta = self.json_core_meta(span)?;
        let target_rep = self.physical_rep_of_ty(ty, &[])?;
        let cache_key = format!(
            "$schema:{}",
            crate::json_ir::codec_decode_key(ty, &target_rep, 0)
        );
        if let Some(&fid) = self.json_encoders.get(&cache_key) {
            return Ok((fid, meta.jv_rep));
        }
        let schema_val = {
            let mut builder = SchemaBuilder::new(self);
            builder.build_root(ty)?
        };
        let fn_id = self.fresh_fn_id();
        self.json_encoders.insert(cache_key, fn_id);
        let core_expr = schema_val.to_core_expr(&meta, span);
        self.core_functions.push(Function {
            id: fn_id,
            name: format!("__json_schema_{}", fn_id.0),
            params: Vec::new(),
            ret: meta.jv_rep.clone(),
            takes_ctx: false,
            body: expr_to_block(core_expr, meta.jv_rep.clone()),
            span,
        });
        Ok((fn_id, meta.jv_rep))
    }
}

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_json_schema(&mut self, target_hty: &HirType, span: Span) -> R<CheckedExpr> {
        let target_ty = self.resolve_local_type(target_hty)?;
        let jv_hir = self.g.hir.json_value_enum.ok_or_else(|| {
            hibana_span::Error::new("std::json が読み込まれていません")
                .at(span)
                .with_sources(&self.g.hir.sources)
        })?;
        let (fn_id, jv_rep) = self.g.ensure_json_schema_fn(&target_ty, span)?;
        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::CallDirect {
                    callee: fn_id,
                    args: Vec::new(),
                },
                jv_rep,
                span,
            ),
            ty: Ty::Enum(jv_hir, Vec::new()),
            sym: self.g.fresh_opaque(),
        })
    }
}
