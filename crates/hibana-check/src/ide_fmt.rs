//! IDE / LSP ホバー・補完向けの HIR 型・細分化述語・物理表現フォーマッタ。

use crate::decl::GlobalCtx;
use crate::ty::{EffectInst, SubstEnv};
use hibana_core::{IntRep, PhysicalRep};
use hibana_hir::{
    AssocOwner, BinaryOp, BuiltinCall, EffectParamId, HirEffectItem, HirEffectParam, HirEnum,
    HirExpr, HirExprKind, HirFn, HirLocalId, HirProgram, HirStruct, HirTrait, HirType,
    HirTypeAlias, HirTypeKind, HirTypeParam, HirVerify, HirWithReq, ModuleId, TypeParamId, UnaryOp,
};
use std::collections::{BTreeSet, HashMap};

pub(crate) fn format_physical_rep(rep: &PhysicalRep) -> String {
    match rep {
        PhysicalRep::Unit => "unit".into(),
        PhysicalRep::Bool => "bool (1bit)".into(),
        PhysicalRep::Int(IntRep::UInt8) => "uint8 (JS Number / Vec 時は Uint8Array)".into(),
        PhysicalRep::Int(IntRep::Int32) => "int32 (JS Number / Vec 時は Int32Array)".into(),
        PhysicalRep::Int(IntRep::Int53) => "int53 (JS SafeInt Number / Native i64)".into(),
        PhysicalRep::Int(IntRep::Int64) => "int64 (JS BigInt / Native i64)".into(),
        PhysicalRep::Float64 => "float64 (IEEE 754)".into(),
        PhysicalRep::Str => "String (UTF-8)".into(),
        PhysicalRep::Vec(inner) => match inner.as_ref() {
            PhysicalRep::Int(IntRep::UInt8) => "Vec<uint8> (JS Uint8Array / 連続バイト列)".into(),
            PhysicalRep::Int(IntRep::Int32) => "Vec<int32> (JS Int32Array)".into(),
            other => format!("Vec<{}>", format_physical_rep_short(other)),
        },
        PhysicalRep::Ref(inner) => format!("Ref<{}>", format_physical_rep_short(inner)),
        PhysicalRep::Struct(_) => "struct (単相化レコード)".into(),
        PhysicalRep::Enum(_) => "enum (タグ付き直和)".into(),
        PhysicalRep::Fn { takes_ctx, .. } => {
            if *takes_ctx {
                "closure (効果ハンドラ文脈あり)".into()
            } else {
                "fn (純粋/直接呼び出し)".into()
            }
        }
        PhysicalRep::Never => "never".into(),
    }
}

fn format_physical_rep_short(rep: &PhysicalRep) -> String {
    match rep {
        PhysicalRep::Unit => "unit".into(),
        PhysicalRep::Bool => "bool".into(),
        PhysicalRep::Int(IntRep::UInt8) => "uint8".into(),
        PhysicalRep::Int(IntRep::Int32) => "int32".into(),
        PhysicalRep::Int(IntRep::Int53) => "int53".into(),
        PhysicalRep::Int(IntRep::Int64) => "int64".into(),
        PhysicalRep::Float64 => "float64".into(),
        PhysicalRep::Str => "String".into(),
        PhysicalRep::Vec(inner) => format!("Vec<{}>", format_physical_rep_short(inner)),
        PhysicalRep::Ref(inner) => format!("Ref<{}>", format_physical_rep_short(inner)),
        PhysicalRep::Struct(_) => "struct".into(),
        PhysicalRep::Enum(_) => "enum".into(),
        PhysicalRep::Fn { .. } => "fn".into(),
        PhysicalRep::Never => "never".into(),
    }
}

pub(crate) fn try_compute_rep_display(cx: &mut GlobalCtx<'_>, hty: &HirType) -> Option<String> {
    try_compute_rep_display_with_syms(cx, hty, &HashMap::new())
}

pub(crate) fn try_compute_rep_display_with_syms(
    cx: &mut GlobalCtx<'_>,
    hty: &HirType,
    syms: &HashMap<HirLocalId, crate::smt::SymTerm>,
) -> Option<String> {
    let subst = SubstEnv::default();
    let ty = cx.resolve_type(hty, &subst, None, syms).ok()?;
    let mut facts = Vec::new();
    if let crate::ty::Ty::Refine { pred, .. } = &ty {
        facts.push(pred.clone());
    }
    let rep = cx.physical_rep_of_ty(&ty, &facts).ok()?;
    Some(format_physical_rep(&rep))
}

pub(crate) struct TypePrintNames<'a> {
    pub hir: &'a HirProgram,
    pub tparams: HashMap<TypeParamId, String>,
    pub eparams: HashMap<EffectParamId, String>,
    pub locals: HashMap<HirLocalId, String>,
}

impl<'a> TypePrintNames<'a> {
    pub fn from_hir(hir: &'a HirProgram) -> Self {
        Self {
            hir,
            tparams: HashMap::new(),
            eparams: HashMap::new(),
            locals: HashMap::new(),
        }
    }

    pub fn with_generics(
        hir: &'a HirProgram,
        tps: &[HirTypeParam],
        eps: &[HirEffectParam],
    ) -> Self {
        let mut s = Self::from_hir(hir);
        for tp in tps {
            s.tparams.insert(tp.id, tp.name.clone());
        }
        for ep in eps {
            s.eparams.insert(ep.id, ep.name.clone());
        }
        s
    }

    pub fn fmt_type(&self, ty: &HirType) -> String {
        match &ty.kind {
            HirTypeKind::Unit => "()".into(),
            HirTypeKind::Int => "int".into(),
            HirTypeKind::Float => "float".into(),
            HirTypeKind::Bool => "bool".into(),
            HirTypeKind::Str => "String".into(),
            HirTypeKind::Never => "!".into(),
            HirTypeKind::SelfTy => "Self".into(),
            HirTypeKind::Param(id) => self
                .tparams
                .get(id)
                .cloned()
                .unwrap_or_else(|| format!("T{}", id.0)),
            HirTypeKind::Vec(inner) => format!("Vec<{}>", self.fmt_type(inner)),
            HirTypeKind::Ref(inner) => format!("Ref<{}>", self.fmt_type(inner)),
            HirTypeKind::Struct(sid, args) => {
                let name = self
                    .hir
                    .structs
                    .iter()
                    .find(|s| s.id == *sid)
                    .map(|s| s.name.as_str())
                    .unwrap_or("Struct");
                self.fmt_applied(name, args)
            }
            HirTypeKind::Enum(eid, args) => {
                let name = self
                    .hir
                    .enums
                    .iter()
                    .find(|e| e.id == *eid)
                    .map(|e| e.name.as_str())
                    .unwrap_or("Enum");
                self.fmt_applied(name, args)
            }
            HirTypeKind::Alias(aid, args) => {
                let name = self
                    .hir
                    .type_aliases
                    .iter()
                    .find(|a| a.id == *aid)
                    .map(|a| a.name.as_str())
                    .unwrap_or("Alias");
                self.fmt_applied(name, args)
            }
            HirTypeKind::Fn {
                params,
                ret,
                effects,
            } => {
                let ps: Vec<String> = params.iter().map(|p| self.fmt_type(p)).collect();
                let eff = if effects.is_empty() {
                    String::new()
                } else {
                    format!(" with {}", self.fmt_with_reqs(effects))
                };
                format!("fn({}) -> {}{}", ps.join(", "), self.fmt_type(ret), eff)
            }
            HirTypeKind::Refine {
                base,
                binder,
                binder_name,
                pred,
            } => {
                let mut sub = TypePrintNames {
                    hir: self.hir,
                    tparams: self.tparams.clone(),
                    eparams: self.eparams.clone(),
                    locals: self.locals.clone(),
                };
                sub.locals.insert(*binder, binder_name.clone());
                format!(
                    "{}[{} -> {}]",
                    self.fmt_type(base),
                    binder_name,
                    sub.fmt_pred_expr(pred)
                )
            }
        }
    }

    fn fmt_applied(&self, name: &str, args: &[HirType]) -> String {
        if args.is_empty() {
            name.to_string()
        } else {
            let as_str: Vec<String> = args.iter().map(|a| self.fmt_type(a)).collect();
            format!("{name}<{}>", as_str.join(", "))
        }
    }

    pub fn fmt_with_reqs(&self, reqs: &[HirWithReq]) -> String {
        if reqs.is_empty() {
            return "{}".into();
        }
        let items: Vec<String> = reqs
            .iter()
            .map(|r| {
                let base = match &r.item {
                    HirEffectItem::Trait {
                        trait_id,
                        type_args,
                    } => {
                        let tname = trait_name_in_hir(self.hir, *trait_id);
                        self.fmt_applied(&tname, type_args)
                    }
                    HirEffectItem::Param(epid) => self
                        .eparams
                        .get(epid)
                        .cloned()
                        .unwrap_or_else(|| format!("E{}", epid.0)),
                };
                match &r.alias {
                    Some(a) => format!("{a}: {base}"),
                    None => base,
                }
            })
            .collect();
        items.join(", ")
    }

    fn fmt_pred_expr(&self, e: &HirExpr) -> String {
        match &e.kind {
            HirExprKind::Int(n) => n.to_string(),
            HirExprKind::Float(x) => format!("{x}"),
            HirExprKind::Bool(b) => b.to_string(),
            HirExprKind::Str(s) => format!("'{s}'"),
            HirExprKind::Local(id) => self
                .locals
                .get(id)
                .cloned()
                .unwrap_or_else(|| format!("v{}", id.0)),
            HirExprKind::Unary { op, expr } => {
                let op_s = match op {
                    UnaryOp::Neg => "-",
                    UnaryOp::Not => "!",
                };
                format!("{op_s}{}", self.fmt_pred_expr(expr))
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                let op_s = match op {
                    BinaryOp::Add => "+",
                    BinaryOp::Sub => "-",
                    BinaryOp::Mul => "*",
                    BinaryOp::Div => "/",
                    BinaryOp::Rem => "%",
                    BinaryOp::Pow => "**",
                    BinaryOp::Eq => "==",
                    BinaryOp::Ne => "!=",
                    BinaryOp::Lt => "<",
                    BinaryOp::Le => "<=",
                    BinaryOp::Gt => ">",
                    BinaryOp::Ge => ">=",
                    BinaryOp::And => "&&",
                    BinaryOp::Or => "||",
                };
                format!(
                    "{} {op_s} {}",
                    self.fmt_pred_expr(lhs),
                    self.fmt_pred_expr(rhs)
                )
            }
            HirExprKind::Field { base, field } => {
                format!("{}.{field}", self.fmt_pred_expr(base))
            }
            HirExprKind::CallBuiltin {
                builtin: BuiltinCall::Len,
                args,
            } if args.len() == 1 => {
                format!("{}.len()", self.fmt_pred_expr(&args[0]))
            }
            HirExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let as_s: Vec<String> = args.iter().map(|a| self.fmt_pred_expr(a)).collect();
                format!(
                    "{}.{method}({})",
                    self.fmt_pred_expr(receiver),
                    as_s.join(", ")
                )
            }
            _ => "...".into(),
        }
    }
}

pub(crate) fn trait_name_in_hir(hir: &HirProgram, id: hibana_hir::TraitId) -> String {
    if id == hibana_hir::BUILTIN_CONSOLE_TRAIT {
        return "Console".into();
    }
    if id == hibana_hir::BUILTIN_ASYNC_TRAIT {
        return "Async".into();
    }
    if id == hibana_hir::BUILTIN_FAIL_TRAIT {
        return "Fail".into();
    }
    if id == hibana_hir::BUILTIN_STDERR_TRAIT {
        return "Stderr".into();
    }
    hir.traits
        .iter()
        .find(|t| t.id == id)
        .map(|t| t.name.clone())
        .unwrap_or_else(|| format!("Cap#{}", id.0))
}

pub(crate) fn format_fn_signature(
    cx: &GlobalCtx<'_>,
    f: &HirFn,
    inferred: Option<&BTreeSet<EffectInst>>,
) -> String {
    let mut tp = TypePrintNames::with_generics(cx.hir, &f.type_params, &f.effect_params);
    for p in &f.params {
        tp.locals.insert(p.id, p.name.clone());
    }
    let vis = if f.is_pub { "pub " } else { "" };
    let owner_prefix = match &f.owner {
        Some(AssocOwner::Int) => "int::".to_string(),
        Some(AssocOwner::Float) => "float::".to_string(),
        Some(AssocOwner::Bool) => "bool::".to_string(),
        Some(AssocOwner::Str) => "String::".to_string(),
        Some(AssocOwner::Vec) => "Vec::".to_string(),
        Some(AssocOwner::Ref) => "Ref::".to_string(),
        Some(AssocOwner::Struct(sid)) => cx
            .struct_names
            .get(sid)
            .map(|n| format!("{n}::"))
            .unwrap_or_default(),
        Some(AssocOwner::Enum(eid)) => cx
            .enum_names
            .get(eid)
            .map(|n| format!("{n}::"))
            .unwrap_or_default(),
        None => String::new(),
    };
    let mut gparts: Vec<String> = f.type_params.iter().map(|t| t.name.clone()).collect();
    for ep in &f.effect_params {
        gparts.push(format!("with {}", ep.name));
    }
    let gen_str = if gparts.is_empty() {
        String::new()
    } else {
        format!("<{}>", gparts.join(", "))
    };
    let params_str: Vec<String> = f
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, tp.fmt_type(&p.ty)))
        .collect();
    let ret_str = tp.fmt_type(&f.ret);
    let eff_str = if let Some(reqs) = &f.effects {
        if reqs.is_empty() {
            String::new()
        } else {
            format!(" with {}", tp.fmt_with_reqs(reqs))
        }
    } else if let Some(inf) = inferred
        && !inf.is_empty()
    {
        let names: Vec<String> = inf.iter().map(|e| cx.effect_inst_display(e)).collect();
        format!(" with {}", names.join(", "))
    } else {
        String::new()
    };
    format!(
        "{vis}fn {owner_prefix}{}{gen_str}({}) -> {ret_str}{eff_str}",
        f.name,
        params_str.join(", ")
    )
}

pub(crate) fn format_struct_hover(hir: &HirProgram, s: &HirStruct) -> String {
    let tp = TypePrintNames::with_generics(hir, &s.type_params, &[]);
    let vis = if s.is_pub { "pub " } else { "" };
    let gen_params = if s.type_params.is_empty() {
        String::new()
    } else {
        let gs: Vec<String> = s.type_params.iter().map(|g| g.name.clone()).collect();
        format!("<{}>", gs.join(", "))
    };
    let mut out = format!("{vis}struct {}{gen_params} {{\n", s.name);
    for (fname, fty) in &s.fields {
        out.push_str(&format!("    {fname}: {},\n", tp.fmt_type(fty)));
    }
    out.push('}');
    out
}

pub(crate) fn format_enum_hover(hir: &HirProgram, e: &HirEnum) -> String {
    let tp = TypePrintNames::with_generics(hir, &e.type_params, &[]);
    let vis = if e.is_pub { "pub " } else { "" };
    let gen_params = if e.type_params.is_empty() {
        String::new()
    } else {
        let gs: Vec<String> = e.type_params.iter().map(|g| g.name.clone()).collect();
        format!("<{}>", gs.join(", "))
    };
    let mut out = format!("{vis}enum {}{gen_params} {{\n", e.name);
    for v in &e.variants {
        if v.fields.is_empty() {
            out.push_str(&format!("    {},\n", v.name));
        } else if v.is_record {
            let fs: Vec<String> = v
                .fields
                .iter()
                .map(|(n, t)| format!("{n}: {}", tp.fmt_type(t)))
                .collect();
            out.push_str(&format!("    {} {{ {} }},\n", v.name, fs.join(", ")));
        } else {
            let fs: Vec<String> = v.fields.iter().map(|(_, t)| tp.fmt_type(t)).collect();
            out.push_str(&format!("    {}({}),\n", v.name, fs.join(", ")));
        }
    }
    out.push('}');
    out
}

pub(crate) fn format_alias_hover(hir: &HirProgram, a: &HirTypeAlias) -> String {
    let tp = TypePrintNames::with_generics(hir, &a.type_params, &[]);
    let vis = if a.is_pub { "pub " } else { "" };
    format!("{vis}type {} = {}", a.name, tp.fmt_type(&a.ty))
}

pub(crate) fn format_trait_hover(hir: &HirProgram, t: &HirTrait) -> String {
    let kw = if t.is_capability {
        "capability"
    } else {
        "trait"
    };
    let vis = if t.is_pub { "pub " } else { "" };
    let mut out = format!("{vis}{kw} {} {{\n", t.name);
    let tp = TypePrintNames::with_generics(hir, &t.type_params, &[]);
    for m in &t.methods {
        let mut ps = Vec::new();
        if m.self_local.is_some() {
            ps.push("self".to_string());
        }
        for (_, pn, pt) in &m.params {
            ps.push(format!("{pn}: {}", tp.fmt_type(pt)));
        }
        out.push_str(&format!(
            "    fn {}({}) -> {}\n",
            m.name,
            ps.join(", "),
            tp.fmt_type(&m.ret)
        ));
    }
    out.push('}');
    out
}

pub(crate) fn format_verify_hover(hir: &HirProgram, v: &HirVerify, proved: bool) -> String {
    let mut tp = TypePrintNames::from_hir(hir);
    for p in &v.params {
        tp.locals.insert(p.id, p.name.clone());
    }
    let ps: Vec<String> = v
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, tp.fmt_type(&p.ty)))
        .collect();
    let status = if proved {
        "証明済み (全入力パス検証完了)"
    } else {
        "未証明または反例あり"
    };
    format!(
        "```hibana\nverify {}({})\n```\n形式検証ステータス: **{status}**",
        v.name,
        ps.join(", ")
    )
}

pub(crate) fn module_origin_note(hir: &HirProgram, mod_id: ModuleId) -> Option<String> {
    let minfo = hir.modules.iter().find(|m| m.id == mod_id)?;
    let sf = hir.sources.iter().find(|s| s.id == minfo.source_id)?;
    if minfo.is_sql_module {
        Some(format!("SQL モジュール定義元: `{}`", sf.name))
    } else if minfo.is_spec_only {
        Some(format!("仕様モジュール: `{}`", sf.name))
    } else if !sf.name.is_empty() && !minfo.is_builtin_lib {
        Some(format!("モジュール: `{}`", sf.name))
    } else {
        None
    }
}

/// 不変ローカル束縛・`for` ループ変数に対する定数値・有限要素ドメイン情報。
#[derive(Debug, Default, Clone)]
pub(crate) struct LocalDomain {
    pub const_int: Option<i64>,
    pub const_lit: Option<String>,
    pub const_elems: Option<Vec<String>>,
    pub value_note: Option<String>,
}

fn md_code_span(s: &str) -> String {
    if s.contains('`') {
        format!("`` {s} ``")
    } else {
        format!("`{s}`")
    }
}

fn escape_single_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn format_local_hover(
    mutable: bool,
    name: &str,
    ty_display: &str,
    value_note: Option<&str>,
    rep_display: Option<&str>,
) -> String {
    let kw = if mutable { "let mut" } else { "let" };
    let mut md = format!("```hibana\n{kw} {name}: {ty_display}\n```");
    if let Some(vn) = value_note {
        md.push_str(&format!("\n{vn}"));
        if let Some(r) = rep_display {
            md.push_str(&format!("  \n物理表現: `{r}`"));
        }
    } else if let Some(r) = rep_display {
        md.push_str(&format!("\n物理表現: `{r}`"));
    }
    md
}

pub(crate) fn extract_const_int(e: &HirExpr) -> Option<i64> {
    match &e.kind {
        HirExprKind::Int(n) => Some(*n),
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            expr,
        } => match &expr.kind {
            HirExprKind::Int(n) => n.checked_neg(),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn format_const_elem(
    tp: &TypePrintNames<'_>,
    domains: &HashMap<HirLocalId, LocalDomain>,
    e: &HirExpr,
) -> Option<String> {
    match &e.kind {
        HirExprKind::Int(n) => Some(n.to_string()),
        HirExprKind::Float(x) => Some(format!("{x}")),
        HirExprKind::Bool(b) => Some(b.to_string()),
        HirExprKind::Str(s) => Some(format!("'{}'", escape_single_quoted(s))),
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            expr,
        } if matches!(expr.kind, HirExprKind::Int(_) | HirExprKind::Float(_)) => {
            format_const_elem(tp, domains, expr).map(|v| format!("-{v}"))
        }
        HirExprKind::Local(id) => domains.get(id).and_then(|d| d.const_lit.clone()),
        HirExprKind::EnumLit {
            enum_id,
            variant_index,
            fields,
            ..
        } => {
            let en = tp.hir.enums.iter().find(|x| x.id == *enum_id)?;
            let var = en.variants.get(*variant_index)?;
            if fields.is_empty() {
                Some(var.name.clone())
            } else if var.is_record {
                let fs: Option<Vec<String>> = var
                    .fields
                    .iter()
                    .zip(fields)
                    .map(|((n, _), f)| {
                        format_const_elem(tp, domains, f).map(|v| format!("{n}: {v}"))
                    })
                    .collect();
                Some(format!("{} {{ {} }}", var.name, fs?.join(", ")))
            } else {
                let fs: Option<Vec<String>> = fields
                    .iter()
                    .map(|f| format_const_elem(tp, domains, f))
                    .collect();
                Some(format!("{}({})", var.name, fs?.join(", ")))
            }
        }
        HirExprKind::StructLit {
            struct_id, fields, ..
        } => {
            let st = tp.hir.structs.iter().find(|x| x.id == *struct_id)?;
            if st.is_tuple {
                let fs: Option<Vec<String>> = fields
                    .iter()
                    .map(|(_, f)| format_const_elem(tp, domains, f))
                    .collect();
                Some(format!("{}({})", st.name, fs?.join(", ")))
            } else if fields.len() <= 4 {
                let fs: Option<Vec<String>> = fields
                    .iter()
                    .map(|(n, f)| format_const_elem(tp, domains, f).map(|v| format!("{n}: {v}")))
                    .collect();
                Some(format!("{} {{ {} }}", st.name, fs?.join(", ")))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn format_list_preview(items: &[String], cap: usize, dedup: bool) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut truncated = false;
    for it in items {
        if dedup && out.contains(&it.as_str()) {
            continue;
        }
        if out.len() >= cap {
            truncated = true;
            break;
        }
        out.push(it.as_str());
    }
    if truncated {
        format!("{}, ...", out.join(", "))
    } else {
        out.join(", ")
    }
}

fn extract_range_bound_locals(ty: &HirType) -> Option<(HirLocalId, HirLocalId)> {
    let HirTypeKind::Refine { binder, pred, .. } = &ty.kind else {
        return None;
    };
    let HirExprKind::Binary {
        op: BinaryOp::And,
        lhs,
        rhs,
    } = &pred.kind
    else {
        return None;
    };
    let (
        HirExprKind::Binary {
            op: BinaryOp::Ge,
            lhs: ge_l,
            rhs: ge_r,
        },
        HirExprKind::Binary {
            op: BinaryOp::Lt,
            lhs: lt_l,
            rhs: lt_r,
        },
    ) = (&lhs.kind, &rhs.kind)
    else {
        return None;
    };
    match (&ge_l.kind, &ge_r.kind, &lt_l.kind, &lt_r.kind) {
        (
            HirExprKind::Local(b1),
            HirExprKind::Local(start_id),
            HirExprKind::Local(b2),
            HirExprKind::Local(end_id),
        ) if b1 == binder && b2 == binder => Some((*start_id, *end_id)),
        _ => None,
    }
}

pub(crate) fn infer_let_domain(
    tp: &TypePrintNames<'_>,
    domains: &HashMap<HirLocalId, LocalDomain>,
    name: &str,
    mutable: bool,
    ty: Option<&HirType>,
    init: &HirExpr,
) -> (LocalDomain, Option<String>) {
    if mutable {
        return (LocalDomain::default(), None);
    }
    let const_int = match &init.kind {
        HirExprKind::Local(id) => domains.get(id).and_then(|d| d.const_int),
        _ => extract_const_int(init),
    };
    let const_lit = format_const_elem(tp, domains, init);
    let synthetic_print = if name.starts_with("$for_") {
        const_lit.clone().or_else(|| {
            if let HirExprKind::Local(id) = &init.kind {
                tp.locals.get(id).cloned()
            } else {
                None
            }
        })
    } else {
        None
    };
    let const_elems = match &init.kind {
        HirExprKind::Array(items) if !items.is_empty() && items.len() <= 64 => items
            .iter()
            .map(|it| format_const_elem(tp, domains, it))
            .collect(),
        HirExprKind::Local(src_id) => domains.get(src_id).and_then(|d| d.const_elems.clone()),
        _ => None,
    };

    let value_note = if let HirExprKind::Index { base, index } = &init.kind {
        let base_elems = match &base.kind {
            HirExprKind::Local(vec_id) => domains.get(vec_id).and_then(|d| d.const_elems.clone()),
            HirExprKind::Array(items) if !items.is_empty() && items.len() <= 64 => items
                .iter()
                .map(|it| format_const_elem(tp, domains, it))
                .collect(),
            _ => None,
        };
        if let Some(elems) = base_elems
            && !elems.is_empty()
        {
            let idx_const = match &index.kind {
                HirExprKind::Local(iid) => domains.get(iid).and_then(|d| d.const_int),
                _ => extract_const_int(index),
            };
            if let Some(k) = idx_const
                && k >= 0
                && (k as usize) < elems.len()
            {
                Some(format!("値: {}", md_code_span(&elems[k as usize])))
            } else {
                let joined = format_list_preview(&elems, 12, true);
                Some(format!("値: {}", md_code_span(&joined)))
            }
        } else {
            None
        }
    } else if let Some(hty) = ty
        && let Some((start_id, end_id)) = extract_range_bound_locals(hty)
        && let (Some(lo), Some(hi)) = (
            domains.get(&start_id).and_then(|d| d.const_int),
            domains.get(&end_id).and_then(|d| d.const_int),
        )
        && lo < hi
    {
        if (i128::from(hi) - i128::from(lo)) <= 12 {
            let vals: Vec<String> = (lo..hi).map(|n| n.to_string()).collect();
            Some(format!("値: `{}`", vals.join(", ")))
        } else {
            Some(format!("値: `{lo}..{hi}`"))
        }
    } else if !name.starts_with('$')
        && let Some(elems) = &const_elems
        && !elems.is_empty()
    {
        let joined = format_list_preview(elems, 12, false);
        Some(format!("要素: {}", md_code_span(&format!("[{joined}]"))))
    } else {
        None
    };

    (
        LocalDomain {
            const_int,
            const_lit,
            const_elems,
            value_note,
        },
        synthetic_print,
    )
}

pub(crate) fn format_variant_hover_head(
    e: &hibana_hir::HirEnum,
    v: &hibana_hir::HirVariant,
    tp: &TypePrintNames<'_>,
) -> String {
    if v.is_record && !v.fields.is_empty() {
        let fs: Vec<String> = v
            .fields
            .iter()
            .map(|(n, t)| format!("{n}: {}", tp.fmt_type(t)))
            .collect();
        format!("{}::{} {{ {} }}", e.name, v.name, fs.join(", "))
    } else {
        format!("{}::{}", e.name, v.name)
    }
}
