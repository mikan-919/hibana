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
    let subst = SubstEnv::default();
    let syms = HashMap::new();
    let ty = cx.resolve_type(hty, &subst, None, &syms).ok()?;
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
