//! IDE インデックス構築のための HIR 型・パターン・ブロック・式ウォーカーと軽量型推論。

use crate::decl::GlobalCtx;
use crate::ide::{IdeAnalysis, IdeOccurrence, IdeScopeLocal};
use crate::ide_fmt::{
    TypePrintNames, format_alias_hover, format_enum_hover, format_struct_hover, module_origin_note,
    trait_name_in_hir, try_compute_rep_display,
};
use hibana_hir::{
    BuiltinCall, HirBlock, HirEnumId, HirExpr, HirExprKind, HirFnId, HirLocalId, HirPat,
    HirPatKind, HirStmt, HirStructId, HirType, HirTypeKind,
};
use hibana_span::Span;
use std::collections::HashMap;

pub(crate) struct LocalInfo {
    pub def_span: Span,
    pub name: String,
    pub mutable: bool,
    pub hir_ty: Option<HirType>,
    pub ty_display: String,
    pub rep_display: Option<String>,
}

pub(crate) fn index_hir_type(
    cx: &GlobalCtx<'_>,
    tp: &TypePrintNames<'_>,
    ty: &HirType,
    out: &mut IdeAnalysis,
) {
    if ty.span.start.line == 0 {
        return;
    }
    match &ty.kind {
        HirTypeKind::Struct(sid, args) => {
            if let Some(&s) = cx.structs_hir.get(sid) {
                let mut md = format!("```hibana\n{}\n```", format_struct_hover(cx.hir, s));
                if let Some(note) = module_origin_note(cx.hir, s.module) {
                    md.push_str(&format!("\n{note}"));
                }
                out.occurrences.push(IdeOccurrence {
                    span: ty.span,
                    def_span: s.span,
                    hover_markdown: md,
                    is_def: false,
                });
            }
            for a in args {
                index_hir_type(cx, tp, a, out);
            }
        }
        HirTypeKind::Enum(eid, args) => {
            if let Some(&e) = cx.enums_hir.get(eid) {
                out.occurrences.push(IdeOccurrence {
                    span: ty.span,
                    def_span: e.span,
                    hover_markdown: format!("```hibana\n{}\n```", format_enum_hover(cx.hir, e)),
                    is_def: false,
                });
            }
            for a in args {
                index_hir_type(cx, tp, a, out);
            }
        }
        HirTypeKind::Alias(aid, args) => {
            if let Some(&a) = cx.aliases.get(aid) {
                out.occurrences.push(IdeOccurrence {
                    span: ty.span,
                    def_span: a.span,
                    hover_markdown: format!("```hibana\n{}\n```", format_alias_hover(cx.hir, a)),
                    is_def: false,
                });
            }
            for ar in args {
                index_hir_type(cx, tp, ar, out);
            }
        }
        HirTypeKind::Vec(inner) | HirTypeKind::Ref(inner) => index_hir_type(cx, tp, inner, out),
        HirTypeKind::Fn { params, ret, .. } => {
            for p in params {
                index_hir_type(cx, tp, p, out);
            }
            index_hir_type(cx, tp, ret, out);
        }
        HirTypeKind::Refine { base, .. } => index_hir_type(cx, tp, base, out),
        _ => {}
    }
    let _ = tp;
}

pub(crate) fn walk_block(
    cx: &mut GlobalCtx<'_>,
    tp: &mut TypePrintNames<'_>,
    locals: &mut HashMap<HirLocalId, LocalInfo>,
    fn_hovers: &HashMap<HirFnId, (String, String)>,
    block: &HirBlock,
    out: &mut IdeAnalysis,
) -> Option<HirType> {
    for stmt in &block.stmts {
        match stmt {
            HirStmt::Let {
                id,
                name,
                mutable,
                ty,
                init,
                span,
            } => {
                if let Some(hty) = ty {
                    index_hir_type(cx, tp, hty, out);
                }
                let inferred_init = walk_expr(cx, tp, locals, fn_hovers, init, out);
                let chosen_ty = ty.clone().or(inferred_init);
                tp.locals.insert(*id, name.clone());
                let ty_s = chosen_ty
                    .as_ref()
                    .map(|t| tp.fmt_type(t))
                    .unwrap_or_else(|| "_".into());
                let rep_s = chosen_ty
                    .as_ref()
                    .and_then(|t| try_compute_rep_display(cx, t));
                let kw = if *mutable { "let mut" } else { "let" };
                let mut hover = format!("```hibana\n{kw} {name}: {ty_s}\n```");
                if let Some(r) = &rep_s {
                    hover.push_str(&format!("\n物理表現: `{r}`"));
                }
                out.occurrences.push(IdeOccurrence {
                    span: *span,
                    def_span: *span,
                    hover_markdown: hover,
                    is_def: true,
                });
                locals.insert(
                    *id,
                    LocalInfo {
                        def_span: *span,
                        name: name.clone(),
                        mutable: *mutable,
                        hir_ty: chosen_ty,
                        ty_display: ty_s.clone(),
                        rep_display: rep_s.clone(),
                    },
                );
                out.scope_locals.push(IdeScopeLocal {
                    scope_span: block.span,
                    def_span: *span,
                    name: name.clone(),
                    mutable: *mutable,
                    ty_display: ty_s,
                    rep_display: rep_s,
                });
            }
            HirStmt::LetPat { pat, init, .. } => {
                let init_ty = walk_expr(cx, tp, locals, fn_hovers, init, out);
                walk_pat(cx, tp, locals, pat, init_ty.as_ref(), block.span, out);
            }
            HirStmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                if let Some(info) = locals.get(target) {
                    let kw = if info.mutable { "let mut" } else { "let" };
                    out.occurrences.push(IdeOccurrence {
                        span: *span,
                        def_span: info.def_span,
                        hover_markdown: format!(
                            "```hibana\n{kw} {}: {}\n```",
                            info.name, info.ty_display
                        ),
                        is_def: false,
                    });
                }
                walk_expr(cx, tp, locals, fn_hovers, value, out);
            }
            HirStmt::While { cond, body, .. } => {
                walk_expr(cx, tp, locals, fn_hovers, cond, out);
                walk_block(cx, tp, locals, fn_hovers, body, out);
            }
            HirStmt::Break { .. } | HirStmt::Continue { .. } => {}
            HirStmt::Return { value, .. } => {
                if let Some(v) = value {
                    walk_expr(cx, tp, locals, fn_hovers, v, out);
                }
            }
            HirStmt::Expr(e) => {
                walk_expr(cx, tp, locals, fn_hovers, e, out);
            }
        }
    }
    if let Some(tail) = &block.tail {
        walk_expr(cx, tp, locals, fn_hovers, tail, out)
    } else {
        None
    }
}

fn walk_pat(
    cx: &mut GlobalCtx<'_>,
    tp: &mut TypePrintNames<'_>,
    locals: &mut HashMap<HirLocalId, LocalInfo>,
    pat: &HirPat,
    scrut_ty: Option<&HirType>,
    scope_span: Span,
    out: &mut IdeAnalysis,
) {
    match &pat.kind {
        HirPatKind::Bind(id, name) => {
            tp.locals.insert(*id, name.clone());
            let ty_s = scrut_ty
                .map(|t| tp.fmt_type(t))
                .unwrap_or_else(|| "_".into());
            let rep_s = scrut_ty.and_then(|t| try_compute_rep_display(cx, t));
            let mut hover = format!("```hibana\nlet {name}: {ty_s}\n```");
            if let Some(r) = &rep_s {
                hover.push_str(&format!("\n物理表現: `{r}`"));
            }
            out.occurrences.push(IdeOccurrence {
                span: pat.span,
                def_span: pat.span,
                hover_markdown: hover,
                is_def: true,
            });
            locals.insert(
                *id,
                LocalInfo {
                    def_span: pat.span,
                    name: name.clone(),
                    mutable: false,
                    hir_ty: scrut_ty.cloned(),
                    ty_display: ty_s.clone(),
                    rep_display: rep_s.clone(),
                },
            );
            out.scope_locals.push(IdeScopeLocal {
                scope_span,
                def_span: pat.span,
                name: name.clone(),
                mutable: false,
                ty_display: ty_s,
                rep_display: rep_s,
            });
        }
        HirPatKind::Struct { struct_id, fields } => {
            if let Some(&s) = cx.structs_hir.get(struct_id) {
                out.occurrences.push(IdeOccurrence {
                    span: pat.span,
                    def_span: s.span,
                    hover_markdown: format!("```hibana\n{}\n```", format_struct_hover(cx.hir, s)),
                    is_def: false,
                });
                let s_fields: Vec<HirType> = s.fields.iter().map(|(_, t)| t.clone()).collect();
                for (idx, fp) in fields.iter().enumerate() {
                    walk_pat(cx, tp, locals, fp, s_fields.get(idx), scope_span, out);
                }
            }
        }
        HirPatKind::Variant {
            enum_id,
            variant_index,
            fields,
        } => {
            if let Some(&e) = cx.enums_hir.get(enum_id)
                && let Some(v) = e.variants.get(*variant_index)
            {
                let v_span = if v.span.start.line > 0 {
                    v.span
                } else {
                    e.span
                };
                out.occurrences.push(IdeOccurrence {
                    span: pat.span,
                    def_span: v_span,
                    hover_markdown: format!("```hibana\n{}::{}\n```", e.name, v.name),
                    is_def: false,
                });
                let subst_args: Vec<HirType> = match scrut_ty.map(|t| &t.kind) {
                    Some(HirTypeKind::Enum(seid, args)) if seid == enum_id => args.clone(),
                    _ => Vec::new(),
                };
                let tparam_map: HashMap<_, _> = e
                    .type_params
                    .iter()
                    .zip(subst_args.iter())
                    .map(|(p, a)| (p.id, a.clone()))
                    .collect();
                let v_tys: Vec<HirType> = v
                    .fields
                    .iter()
                    .map(|(_, ft)| subst_hir_type(ft, &tparam_map))
                    .collect();
                for (idx, fp) in fields.iter().enumerate() {
                    walk_pat(cx, tp, locals, fp, v_tys.get(idx), scope_span, out);
                }
            }
        }
        _ => {}
    }
}

fn subst_hir_type(ty: &HirType, map: &HashMap<hibana_hir::TypeParamId, HirType>) -> HirType {
    if map.is_empty() {
        return ty.clone();
    }
    let kind = match &ty.kind {
        HirTypeKind::Param(id) => {
            if let Some(rep) = map.get(id) {
                return rep.clone();
            }
            HirTypeKind::Param(*id)
        }
        HirTypeKind::Vec(inner) => HirTypeKind::Vec(Box::new(subst_hir_type(inner, map))),
        HirTypeKind::Ref(inner) => HirTypeKind::Ref(Box::new(subst_hir_type(inner, map))),
        HirTypeKind::Struct(sid, args) => {
            HirTypeKind::Struct(*sid, args.iter().map(|a| subst_hir_type(a, map)).collect())
        }
        HirTypeKind::Enum(eid, args) => {
            HirTypeKind::Enum(*eid, args.iter().map(|a| subst_hir_type(a, map)).collect())
        }
        HirTypeKind::Alias(aid, args) => {
            HirTypeKind::Alias(*aid, args.iter().map(|a| subst_hir_type(a, map)).collect())
        }
        other => other.clone(),
    };
    HirType {
        kind,
        span: ty.span,
    }
}

fn unwrap_base_type<'a>(cx: &'a GlobalCtx<'_>, mut ty: &'a HirType) -> &'a HirType {
    loop {
        match &ty.kind {
            HirTypeKind::Refine { base, .. } => ty = base,
            HirTypeKind::Alias(aid, args) if args.is_empty() => {
                if let Some(&al) = cx.aliases.get(aid) {
                    ty = &al.ty;
                } else {
                    return ty;
                }
            }
            _ => return ty,
        }
    }
}

fn walk_expr(
    cx: &mut GlobalCtx<'_>,
    tp: &mut TypePrintNames<'_>,
    locals: &mut HashMap<HirLocalId, LocalInfo>,
    fn_hovers: &HashMap<HirFnId, (String, String)>,
    expr: &HirExpr,
    out: &mut IdeAnalysis,
) -> Option<HirType> {
    let mk_prim = |kind: HirTypeKind| {
        Some(HirType {
            kind,
            span: expr.span,
        })
    };
    match &expr.kind {
        HirExprKind::Unit => mk_prim(HirTypeKind::Unit),
        HirExprKind::Int(_) => mk_prim(HirTypeKind::Int),
        HirExprKind::Float(_) => mk_prim(HirTypeKind::Float),
        HirExprKind::Bool(_) => mk_prim(HirTypeKind::Bool),
        HirExprKind::Str(_) => mk_prim(HirTypeKind::Str),
        HirExprKind::Local(id) => {
            if let Some(info) = locals.get(id) {
                let kw = if info.mutable { "let mut" } else { "let" };
                let mut md = format!("```hibana\n{kw} {}: {}\n```", info.name, info.ty_display);
                if let Some(r) = &info.rep_display {
                    md.push_str(&format!("\n物理表現: `{r}`"));
                }
                out.occurrences.push(IdeOccurrence {
                    span: expr.span,
                    def_span: info.def_span,
                    hover_markdown: md,
                    is_def: false,
                });
                info.hir_ty.clone()
            } else {
                None
            }
        }
        HirExprKind::FnRef(fid) => {
            if let Some(&hfn) = cx.fns_hir.get(fid)
                && let Some((_, md)) = fn_hovers.get(fid)
            {
                out.occurrences.push(IdeOccurrence {
                    span: expr.span,
                    def_span: hfn.span,
                    hover_markdown: md.clone(),
                    is_def: false,
                });
                Some(hfn.ret.clone())
            } else {
                None
            }
        }
        HirExprKind::CallFn {
            callee,
            type_args,
            args,
        } => {
            for ta in type_args {
                index_hir_type(cx, tp, ta, out);
            }
            for a in args {
                walk_expr(cx, tp, locals, fn_hovers, a, out);
            }
            if let Some(&hfn) = cx.fns_hir.get(callee) {
                if let Some((_, md)) = fn_hovers.get(callee) {
                    out.occurrences.push(IdeOccurrence {
                        span: expr.span,
                        def_span: hfn.span,
                        hover_markdown: md.clone(),
                        is_def: false,
                    });
                }
                let tmap: HashMap<_, _> = hfn
                    .type_params
                    .iter()
                    .zip(type_args.iter())
                    .map(|(p, a)| (p.id, a.clone()))
                    .collect();
                Some(subst_hir_type(&hfn.ret, &tmap))
            } else {
                None
            }
        }
        HirExprKind::Field { base, field } => {
            let base_ty = walk_expr(cx, tp, locals, fn_hovers, base, out)?;
            if let HirTypeKind::Struct(sid, sargs) = &unwrap_base_type(cx, &base_ty).kind
                && let Some(&s) = cx.structs_hir.get(sid)
                && let Some((_, fty)) = s.fields.iter().find(|(fnm, _)| fnm == field)
            {
                let tmap: HashMap<_, _> = s
                    .type_params
                    .iter()
                    .zip(sargs.iter())
                    .map(|(p, a)| (p.id, a.clone()))
                    .collect();
                let resolved_fty = subst_hir_type(fty, &tmap);
                let fty_s = tp.fmt_type(&resolved_fty);
                let def_sp = if fty.span.start.line > 0 {
                    fty.span
                } else {
                    s.span
                };
                let mut md = format!("```hibana\n{}.{field}: {fty_s}\n```", s.name);
                if let Some(r) = try_compute_rep_display(cx, &resolved_fty) {
                    md.push_str(&format!("\n物理表現: `{r}`"));
                }
                if let Some(note) = module_origin_note(cx.hir, s.module) {
                    md.push_str(&format!("\n{note}"));
                }
                out.occurrences.push(IdeOccurrence {
                    span: expr.span,
                    def_span: def_sp,
                    hover_markdown: md,
                    is_def: false,
                });
                return Some(resolved_fty);
            }
            None
        }
        HirExprKind::MethodCall {
            from_mod,
            receiver,
            method,
            type_args,
            args,
        } => {
            let _recv_ty = walk_expr(cx, tp, locals, fn_hovers, receiver, out);
            for ta in type_args {
                index_hir_type(cx, tp, ta, out);
            }
            for a in args {
                walk_expr(cx, tp, locals, fn_hovers, a, out);
            }
            if let Some(fids) = cx.visible_fns.get(&(*from_mod, method.clone()))
                && let Some(&fid) = fids.first()
                && let Some(&hfn) = cx.fns_hir.get(&fid)
            {
                if let Some((_, md)) = fn_hovers.get(&fid) {
                    out.occurrences.push(IdeOccurrence {
                        span: expr.span,
                        def_span: hfn.span,
                        hover_markdown: md.clone(),
                        is_def: false,
                    });
                }
                return Some(hfn.ret.clone());
            }
            None
        }
        HirExprKind::StructLit {
            struct_id: HirStructId(sid_raw),
            type_args,
            fields,
        } => {
            let sid = HirStructId(*sid_raw);
            for ta in type_args {
                index_hir_type(cx, tp, ta, out);
            }
            for (_, fe) in fields {
                walk_expr(cx, tp, locals, fn_hovers, fe, out);
            }
            if let Some(&s) = cx.structs_hir.get(&sid) {
                let mut md = format!("```hibana\n{}\n```", format_struct_hover(cx.hir, s));
                if let Some(note) = module_origin_note(cx.hir, s.module) {
                    md.push_str(&format!("\n{note}"));
                }
                out.occurrences.push(IdeOccurrence {
                    span: expr.span,
                    def_span: s.span,
                    hover_markdown: md,
                    is_def: false,
                });
            }
            Some(HirType {
                kind: HirTypeKind::Struct(sid, type_args.clone()),
                span: expr.span,
            })
        }
        HirExprKind::EnumLit {
            enum_id: HirEnumId(eid_raw),
            variant_index,
            type_args,
            fields,
        } => {
            let eid = HirEnumId(*eid_raw);
            for ta in type_args {
                index_hir_type(cx, tp, ta, out);
            }
            for fe in fields {
                walk_expr(cx, tp, locals, fn_hovers, fe, out);
            }
            if let Some(&e) = cx.enums_hir.get(&eid)
                && let Some(v) = e.variants.get(*variant_index)
            {
                let def_sp = if v.span.start.line > 0 {
                    v.span
                } else {
                    e.span
                };
                out.occurrences.push(IdeOccurrence {
                    span: expr.span,
                    def_span: def_sp,
                    hover_markdown: format!("```hibana\n{}::{}\n```", e.name, v.name),
                    is_def: false,
                });
            }
            Some(HirType {
                kind: HirTypeKind::Enum(eid, type_args.clone()),
                span: expr.span,
            })
        }
        HirExprKind::CallEffect {
            trait_id,
            type_args,
            method,
            args,
            ..
        } => {
            for ta in type_args {
                index_hir_type(cx, tp, ta, out);
            }
            for a in args {
                walk_expr(cx, tp, locals, fn_hovers, a, out);
            }
            let tname = trait_name_in_hir(cx.hir, *trait_id);
            let mut def_sp = Span::default();
            let mut ret_ty = None;
            if let Some(&tr) = cx.traits_hir.get(trait_id) {
                def_sp = tr.span;
                if let Some(m) = tr.methods.iter().find(|m| m.name == *method) {
                    if m.span.start.line > 0 {
                        def_sp = m.span;
                    }
                    ret_ty = Some(m.ret.clone());
                }
            }
            out.occurrences.push(IdeOccurrence {
                span: expr.span,
                def_span: def_sp,
                hover_markdown: format!("```hibana\ncapability {tname}::{method}\n```"),
                is_def: false,
            });
            ret_ty
        }
        HirExprKind::CallBuiltin { builtin, args } => {
            if let BuiltinCall::Refine(target_ty) = builtin {
                index_hir_type(cx, tp, target_ty, out);
            }
            for a in args {
                walk_expr(cx, tp, locals, fn_hovers, a, out);
            }
            match builtin {
                BuiltinCall::Len => mk_prim(HirTypeKind::Int),
                BuiltinCall::Refine(target_ty) => Some(HirType {
                    kind: HirTypeKind::Enum(
                        cx.hir.result_enum,
                        vec![
                            (**target_ty).clone(),
                            HirType {
                                kind: HirTypeKind::Str,
                                span: expr.span,
                            },
                        ],
                    ),
                    span: expr.span,
                }),
                _ => None,
            }
        }
        HirExprKind::Propagate {
            expr: inner,
            err_map,
        } => {
            let inner_ty = walk_expr(cx, tp, locals, fn_hovers, inner, out);
            if let Some(em) = err_map {
                if let Some((bid, bname)) = &em.binder {
                    tp.locals.insert(*bid, bname.clone());
                }
                walk_block(cx, tp, locals, fn_hovers, &em.body, out);
            }
            if let Some(ity) = inner_ty
                && let HirTypeKind::Enum(eid, eargs) = &unwrap_base_type(cx, &ity).kind
                && (*eid == cx.hir.result_enum || *eid == cx.hir.option_enum)
                && let Some(ok_ty) = eargs.first()
            {
                return Some(ok_ty.clone());
            }
            None
        }
        HirExprKind::Unary { expr: sub, .. } => walk_expr(cx, tp, locals, fn_hovers, sub, out),
        HirExprKind::Binary { op, lhs, rhs } => {
            let lty = walk_expr(cx, tp, locals, fn_hovers, lhs, out);
            let _ = walk_expr(cx, tp, locals, fn_hovers, rhs, out);
            match op {
                hibana_hir::BinaryOp::Eq
                | hibana_hir::BinaryOp::Ne
                | hibana_hir::BinaryOp::Lt
                | hibana_hir::BinaryOp::Le
                | hibana_hir::BinaryOp::Gt
                | hibana_hir::BinaryOp::Ge
                | hibana_hir::BinaryOp::And
                | hibana_hir::BinaryOp::Or => mk_prim(HirTypeKind::Bool),
                _ => lty,
            }
        }
        HirExprKind::TryBlock(b) | HirExprKind::Block(b) => {
            walk_block(cx, tp, locals, fn_hovers, b, out)
        }
        HirExprKind::Array(items) => {
            let mut first_ty = None;
            for it in items {
                let t = walk_expr(cx, tp, locals, fn_hovers, it, out);
                if first_ty.is_none() {
                    first_ty = t;
                }
            }
            first_ty.map(|inner| HirType {
                kind: HirTypeKind::Vec(Box::new(inner)),
                span: expr.span,
            })
        }
        HirExprKind::Index { base, index } => {
            let bty = walk_expr(cx, tp, locals, fn_hovers, base, out);
            let _ = walk_expr(cx, tp, locals, fn_hovers, index, out);
            if let Some(bt) = bty
                && let HirTypeKind::Vec(elem) = &unwrap_base_type(cx, &bt).kind
            {
                return Some((**elem).clone());
            }
            None
        }
        HirExprKind::CallIndirect { callee, args } => {
            let _ = walk_expr(cx, tp, locals, fn_hovers, callee, out);
            for a in args {
                walk_expr(cx, tp, locals, fn_hovers, a, out);
            }
            None
        }
        HirExprKind::Lambda { params, ret, body } => {
            for p in params {
                tp.locals.insert(p.id, p.name.clone());
                if let Some(pty) = &p.ty {
                    index_hir_type(cx, tp, pty, out);
                }
                let ty_s =
                    p.ty.as_ref()
                        .map(|t| tp.fmt_type(t))
                        .unwrap_or_else(|| "_".into());
                locals.insert(
                    p.id,
                    LocalInfo {
                        def_span: p.span,
                        name: p.name.clone(),
                        mutable: false,
                        hir_ty: p.ty.clone(),
                        ty_display: ty_s.clone(),
                        rep_display: None,
                    },
                );
                out.scope_locals.push(IdeScopeLocal {
                    scope_span: body.span,
                    def_span: p.span,
                    name: p.name.clone(),
                    mutable: false,
                    ty_display: ty_s,
                    rep_display: None,
                });
            }
            if let Some(r) = ret {
                index_hir_type(cx, tp, r, out);
            }
            walk_block(cx, tp, locals, fn_hovers, body, out)
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            let _ = walk_expr(cx, tp, locals, fn_hovers, cond, out);
            let t1 = walk_block(cx, tp, locals, fn_hovers, then_branch, out);
            if let Some(eb) = else_branch {
                let _ = walk_expr(cx, tp, locals, fn_hovers, eb, out);
            }
            t1
        }
        HirExprKind::Match { scrutinee, arms } => {
            let sty = walk_expr(cx, tp, locals, fn_hovers, scrutinee, out);
            let mut arm_ty = None;
            for arm in arms {
                walk_pat(cx, tp, locals, &arm.pat, sty.as_ref(), arm.body.span, out);
                let t = walk_expr(cx, tp, locals, fn_hovers, &arm.body, out);
                if arm_ty.is_none() {
                    arm_ty = t;
                }
            }
            arm_ty
        }
        HirExprKind::With { provisions, body } => {
            for prov in provisions {
                for ta in &prov.type_args {
                    index_hir_type(cx, tp, ta, out);
                }
                for arm in &prov.arms {
                    for p in &arm.params {
                        tp.locals.insert(p.id, p.name.clone());
                        locals.insert(
                            p.id,
                            LocalInfo {
                                def_span: p.span,
                                name: p.name.clone(),
                                mutable: false,
                                hir_ty: p.ty.clone(),
                                ty_display: "_".into(),
                                rep_display: None,
                            },
                        );
                    }
                    walk_block(cx, tp, locals, fn_hovers, &arm.body, out);
                }
            }
            walk_block(cx, tp, locals, fn_hovers, body, out)
        }
        HirExprKind::Exit(sub) => {
            let _ = walk_expr(cx, tp, locals, fn_hovers, sub, out);
            mk_prim(HirTypeKind::Never)
        }
    }
}
