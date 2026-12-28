//! IDE / LSP 向けの精密識別子スパン解決・`///` docstring 統合・`macro` / `syntax` / `impl` 索引。

use crate::decl::GlobalCtx;
use crate::ide::{
    IdeAnalysis, IdeCompletionItem, IdeDocSymbol, IdeOccurrence, IdeScopeLocal, IdeSymbolKind,
};
use crate::ide_fmt::{
    LocalDomain, TypePrintNames, format_alias_hover, format_enum_hover, format_struct_hover,
    format_trait_hover, module_origin_note, trait_name_in_hir, try_compute_rep_display,
};
use crate::ide_walk::{LocalInfo, unwrap_base_type, walk_block};
use hibana_hir::{HirFnId, HirLocalId, HirProgram, HirType, HirTypeKind, ModuleId};
use hibana_span::Span;
use hibana_syntax::doc::{
    extract_leading_doc_comment, find_ident_span_in_source, find_last_ident_span_in_source,
    sub_span_at,
};
use std::collections::{HashMap, HashSet};

pub(crate) fn source_for(hir: &HirProgram, span: Span) -> Option<&str> {
    hir.source_texts.get(&span.source).map(String::as_str)
}

pub(crate) fn doc_for_span(hir: &HirProgram, decl_span: Span) -> Option<String> {
    if decl_span.start.line == 0 {
        return None;
    }
    let src = source_for(hir, decl_span)?;
    extract_leading_doc_comment(src, decl_span.start.offset)
}

pub(crate) fn append_doc_md(md: &mut String, doc: Option<&str>) {
    if let Some(d) = doc {
        let trimmed = d.trim();
        if !trimmed.is_empty() {
            md.push_str("\n\n");
            md.push_str(trimmed);
        }
    }
}

fn header_prefix_span(src: &str, outer: Span) -> Span {
    let start = (outer.start.offset as usize).min(src.len());
    let end = (outer.end.offset as usize).min(src.len());
    if start >= end {
        return outer;
    }
    let slice = &src[start..end];
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &slice[i..];
        if rest.starts_with("//") {
            i += rest.find('\n').map(|n| n + 1).unwrap_or(rest.len());
            continue;
        }
        if rest.starts_with("/*") {
            i += rest.find("*/").map(|n| n + 2).unwrap_or(rest.len());
            continue;
        }
        if matches!(bytes[i], b'\'' | b'`' | b'"') {
            let q = bytes[i];
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == q {
                    i += 1;
                    break;
                } else {
                    let ch = slice[i..].chars().next().unwrap();
                    i += ch.len_utf8();
                }
            }
            continue;
        }
        if matches!(bytes[i], b'(' | b'{' | b'<' | b'=') {
            break;
        }
        let ch = rest.chars().next().unwrap();
        i += ch.len_utf8();
    }
    let trimmed_len = slice[..i].trim_end().len();
    if trimmed_len == 0 {
        outer
    } else {
        sub_span_at(src, outer, start, trimmed_len)
    }
}

/// 宣言全体スパンから宣言名の識別子スパンだけを抽出する（`.sql` 等ソース未保持時はそのまま返す）。
pub(crate) fn decl_name_span(
    hir: &HirProgram,
    decl_span: Span,
    name: &str,
    find_last_in_head: bool,
) -> Span {
    let Some(src) = source_for(hir, decl_span) else {
        return decl_span;
    };
    let head = header_prefix_span(src, decl_span);
    if find_last_in_head {
        find_last_ident_span_in_source(src, head, name)
    } else {
        find_ident_span_in_source(src, head, name)
    }
}

/// `verify 'name' (...) { ... }` の先頭 `verify 'name'` 部分だけのスパンを返す。
pub(crate) fn verify_header_span(hir: &HirProgram, verify_span: Span) -> Span {
    let Some(src) = source_for(hir, verify_span) else {
        return verify_span;
    };
    header_prefix_span(src, verify_span)
}

/// 関数・メソッド・`verify` 引数の束縛名スパンを型注釈の直前区間から抽出する。
pub(crate) fn param_name_span(
    hir: &HirProgram,
    enclosing_span: Span,
    min_start_off: u32,
    param_name: &str,
    ty_span: Span,
) -> Span {
    let Some(src) = source_for(hir, enclosing_span) else {
        return ty_span;
    };
    let lo = (min_start_off.max(enclosing_span.start.offset) as usize).min(src.len());
    let hi = (ty_span.start.offset as usize).min(src.len());
    if lo >= hi {
        return ty_span;
    }
    let window = sub_span_at(src, enclosing_span, lo, hi - lo);
    let found = find_last_ident_span_in_source(src, window, param_name);
    if found == window { ty_span } else { found }
}

/// `struct` フィールド定義のフィールド名スパンと直前 `///` docstring を返す。
pub(crate) fn field_decl_span_and_doc(
    hir: &HirProgram,
    struct_span: Span,
    min_start_off: u32,
    field_name: &str,
    ty_span: Span,
) -> (Span, Option<String>) {
    let sp = param_name_span(hir, struct_span, min_start_off, field_name, ty_span);
    let doc = doc_for_span(hir, sp);
    (sp, doc)
}

/// `let [mut] name [: Ty] = init` の変数名スパンを返す（マクロ展開内部の合成 `let` は `None`）。
pub(crate) fn let_name_span(
    hir: &HirProgram,
    stmt_span: Span,
    var_name: &str,
    rhs_start_off: u32,
) -> Option<Span> {
    let Some(src) = source_for(hir, stmt_span) else {
        return Some(stmt_span);
    };
    let lo = (stmt_span.start.offset as usize).min(src.len());
    let hi = (rhs_start_off as usize).min(src.len());
    if lo >= hi {
        return None;
    }
    let window = sub_span_at(src, stmt_span, lo, hi - lo);
    let found = find_last_ident_span_in_source(src, window, var_name);
    let fs = found.start.offset as usize;
    let fe = found.end.offset as usize;
    (src.get(fs..fe) == Some(var_name)).then_some(found)
}

/// `x = val` / `x += val` の左辺識別子スパンを返す。
pub(crate) fn assign_name_span(
    hir: &HirProgram,
    stmt_span: Span,
    var_name: &str,
    val_start_off: u32,
) -> Option<Span> {
    let_name_span(hir, stmt_span, var_name, val_start_off)
}

/// 関数呼び出し・構造体リテラル・列挙子構築子の呼び出し先頭（`(` / `{` / `<` の手前）スパンを返す。
/// マクロの `quote` 展開で合成されたノード（元ソースに識別子が無いもの）は `None` を返す。
pub(crate) fn callee_head_span(
    hir: &HirProgram,
    expr_span: Span,
    expected_tail_ident: &str,
) -> Option<Span> {
    let Some(src) = source_for(hir, expr_span) else {
        return Some(expr_span);
    };
    let head = header_prefix_span(src, expr_span);
    let hs = (head.start.offset as usize).min(src.len());
    let he = (head.end.offset as usize).min(src.len());
    if hs >= he {
        return None;
    }
    let head_txt = src[hs..he].trim_end();
    if !ends_with_word(head_txt, expected_tail_ident) {
        return None;
    }
    let leading_ws = head_txt.len() - head_txt.trim_start().len();
    Some(sub_span_at(
        src,
        head,
        hs + leading_ws,
        head_txt.len() - leading_ws,
    ))
}

/// `Cap::op(...)` や `put(...)` / `x.put()` 等のケイパビリティ呼び出しスパンを返す。
pub(crate) fn effect_call_span(
    hir: &HirProgram,
    expr_span: Span,
    method: &str,
    first_arg_end: Option<u32>,
) -> Option<Span> {
    if source_for(hir, expr_span).is_none() {
        return Some(expr_span);
    }
    let single = [method];
    let candidates: &[&str] = match method {
        "println" => &["println", "put"],
        "eprintln" => &["eprintln", "eput"],
        _ => &single,
    };
    for cand in candidates {
        if let Some(sp) = callee_head_span(hir, expr_span, cand) {
            return Some(sp);
        }
    }
    if let Some(after_recv) = first_arg_end {
        for cand in candidates {
            if let Some(sp) = member_after_dot_span(hir, expr_span, after_recv, cand) {
                return Some(sp);
            }
        }
    }
    None
}

/// `base.field` または `recv.method(args)` の `.` 直後のメンバ識別子スパンを返す。
pub(crate) fn member_after_dot_span(
    hir: &HirProgram,
    expr_span: Span,
    base_end_off: u32,
    member: &str,
) -> Option<Span> {
    let Some(src) = source_for(hir, expr_span) else {
        return Some(expr_span);
    };
    let lo = (base_end_off.max(expr_span.start.offset) as usize).min(src.len());
    let hi = (expr_span.end.offset as usize).min(src.len());
    if lo >= hi {
        return None;
    }
    let tail_window = sub_span_at(src, expr_span, lo, hi - lo);
    let head = header_prefix_span(src, tail_window);
    let found = find_ident_span_in_source(src, head, member);
    let fs = found.start.offset as usize;
    let fe = found.end.offset as usize;
    (src.get(fs..fe) == Some(member)).then_some(found)
}

/// `Struct { field: expr }` のフィールドラベル `field` スパンを返す（短縮記法 `Struct { field }` は `None`）。
pub(crate) fn struct_lit_field_span(
    hir: &HirProgram,
    lit_span: Span,
    min_off: u32,
    field_name: &str,
    val_span: Span,
) -> Option<Span> {
    let src = source_for(hir, lit_span)?;
    let lo = (min_off.max(lit_span.start.offset) as usize).min(src.len());
    let hi = (val_span.start.offset as usize).min(src.len());
    if lo >= hi {
        return None;
    }
    let window = sub_span_at(src, lit_span, lo, hi - lo);
    let found = find_last_ident_span_in_source(src, window, field_name);
    let fs = found.start.offset as usize;
    let fe = found.end.offset as usize;
    (src.get(fs..fe) == Some(field_name)).then_some(found)
}

fn ends_with_word(s: &str, word: &str) -> bool {
    let Some(prefix) = s.strip_suffix(word) else {
        return false;
    };
    prefix
        .chars()
        .next_back()
        .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
}

/// `syntax` / `macro` 宣言と、ユーザーコード上のマクロ呼び出し（`quote { /// ... }` 分岐 docstring 含む）を索引化する。
pub(crate) fn index_macros_and_traces(
    cx: &GlobalCtx<'_>,
    builtin_mods: &HashSet<ModuleId>,
    out: &mut IdeAnalysis,
) {
    let hir = cx.hir;
    for d in &hir.macro_defs {
        let mod_id = ModuleId(d.module_id);
        if builtin_mods.contains(&mod_id) || d.full_span.start.line == 0 {
            continue;
        }
        let mut md = format!("```hibana\n{}\n```", d.signature);
        append_doc_md(&mut md, d.doc.as_deref());
        if let Some(note) = module_origin_note(hir, mod_id) {
            md.push_str(&format!("\n\n{note}"));
        }
        out.occurrences.push(IdeOccurrence {
            span: d.name_span,
            def_span: d.name_span,
            hover_markdown: md.clone(),
            is_def: true,
        });
        out.doc_symbols.push(IdeDocSymbol {
            source: d.full_span.source,
            name: d.name.clone(),
            detail: if d.is_syntax {
                "syntax".into()
            } else {
                "macro".into()
            },
            kind: if d.is_syntax {
                IdeSymbolKind::Syntax
            } else {
                IdeSymbolKind::Macro
            },
            span: d.full_span,
            children: Vec::new(),
        });
        if !d.is_syntax {
            out.module_completions
                .entry(mod_id)
                .or_default()
                .push(IdeCompletionItem {
                    label: d.name.clone(),
                    kind: IdeSymbolKind::Macro,
                    detail: d.signature.clone(),
                    documentation: Some(md),
                });
        }
    }

    for tr in &hir.macro_traces {
        if tr.call_head_span.start.line == 0 {
            continue;
        }
        let def_mod = ModuleId(tr.def_module_id);
        let mut md = format!("```hibana\n{}\n```", tr.signature);
        append_doc_md(&mut md, tr.outer_doc.as_deref());
        if let Some(bdoc) = tr.branch_doc.as_deref()
            && tr.outer_doc.as_deref().map(str::trim) != Some(bdoc.trim())
        {
            append_doc_md(&mut md, Some(bdoc));
        }
        if let Some(note) = module_origin_note(hir, def_mod) {
            md.push_str(&format!("\n\n{note}"));
        }
        out.occurrences.push(IdeOccurrence {
            span: tr.call_head_span,
            def_span: tr.def_span,
            hover_markdown: md,
            is_def: false,
        });
    }
}

/// `impl Trait for Type { ... }` ブロック内のトレイト参照・対象型・メソッド・`self`・本文を索引化する。
pub(crate) fn index_impls(
    cx: &mut GlobalCtx<'_>,
    builtin_mods: &HashSet<ModuleId>,
    fn_hover_cache: &HashMap<HirFnId, (String, String)>,
    out: &mut IdeAnalysis,
) {
    let hir = cx.hir;
    for imp in &hir.impls {
        if builtin_mods.contains(&imp.module) || imp.span.start.line == 0 {
            continue;
        }
        let tp = TypePrintNames::with_generics(hir, &imp.type_params, &[]);
        for ta in &imp.trait_args {
            index_hir_type(cx, &tp, ta, out);
        }
        index_hir_type(cx, &tp, &imp.target_ty, out);

        let tname = trait_name_in_hir(hir, imp.trait_id);
        if let Some(&tr) = cx.traits_hir.get(&imp.trait_id) {
            let tr_name_sp = decl_name_span(hir, imp.span, &tname, false);
            let mut tr_md = format!("```hibana\n{}\n```", format_trait_hover(hir, tr));
            let tr_doc = doc_for_span(hir, tr.span);
            append_doc_md(&mut tr_md, tr_doc.as_deref());
            let tr_def_sp = decl_name_span(hir, tr.span, &tr.name, false);
            out.occurrences.push(IdeOccurrence {
                span: tr_name_sp,
                def_span: tr_def_sp,
                hover_markdown: tr_md,
                is_def: false,
            });
        }

        let target_s = tp.fmt_type(&imp.target_ty);
        let self_rep = try_compute_rep_display(cx, &imp.target_ty);

        for m in &imp.methods {
            let mut m_tp = TypePrintNames::with_generics(hir, &imp.type_params, &[]);
            let mut locals: HashMap<HirLocalId, LocalInfo> = HashMap::new();
            m_tp.locals.insert(m.self_local, m.self_name.clone());

            let self_sp = decl_name_span(hir, m.span, &m.self_name, true);
            let mut self_md = format!("```hibana\n{}: {target_s}\n```", m.self_name);
            if let Some(r) = &self_rep {
                self_md.push_str(&format!("\n物理表現: `{r}`"));
            }
            if self_sp != m.span {
                out.occurrences.push(IdeOccurrence {
                    span: self_sp,
                    def_span: self_sp,
                    hover_markdown: self_md,
                    is_def: true,
                });
            }
            locals.insert(
                m.self_local,
                LocalInfo {
                    def_span: self_sp,
                    name: m.self_name.clone(),
                    mutable: false,
                    hir_ty: Some(imp.target_ty.clone()),
                    ty_display: target_s.clone(),
                    rep_display: self_rep.clone(),
                    domain: LocalDomain::default(),
                },
            );
            out.scope_locals.push(IdeScopeLocal {
                scope_span: m.body.span,
                def_span: self_sp,
                name: m.self_name.clone(),
                mutable: false,
                ty_display: target_s.clone(),
                rep_display: self_rep.clone(),
            });

            let mut prev_off = m.span.start.offset;
            let mut p_strs = vec![m.self_name.clone()];
            for p in &m.params {
                m_tp.locals.insert(p.id, p.name.clone());
                index_hir_type(cx, &m_tp, &p.ty, out);
                let p_sp = param_name_span(hir, m.span, prev_off, &p.name, p.ty.span);
                prev_off = p.ty.span.end.offset;
                let ty_s = m_tp.fmt_type(&p.ty);
                let rep_s = try_compute_rep_display(cx, &p.ty);
                p_strs.push(format!("{}: {ty_s}", p.name));
                let mut p_md = format!("```hibana\n{}: {ty_s}\n```", p.name);
                if let Some(r) = &rep_s {
                    p_md.push_str(&format!("\n物理表現: `{r}`"));
                }
                out.occurrences.push(IdeOccurrence {
                    span: p_sp,
                    def_span: p_sp,
                    hover_markdown: p_md,
                    is_def: true,
                });
                locals.insert(
                    p.id,
                    LocalInfo {
                        def_span: p_sp,
                        name: p.name.clone(),
                        mutable: false,
                        hir_ty: Some(p.ty.clone()),
                        ty_display: ty_s.clone(),
                        rep_display: rep_s.clone(),
                        domain: LocalDomain::default(),
                    },
                );
                out.scope_locals.push(IdeScopeLocal {
                    scope_span: m.body.span,
                    def_span: p_sp,
                    name: p.name.clone(),
                    mutable: false,
                    ty_display: ty_s,
                    rep_display: rep_s,
                });
            }
            index_hir_type(cx, &m_tp, &m.ret, out);

            let ret_s = m_tp.fmt_type(&m.ret);
            let m_sig = format!("fn {}({}) -> {ret_s}", m.name, p_strs.join(", "));
            let mut m_md = format!("```hibana\nimpl {tname} for {target_s}\n{m_sig}\n```");
            let own_doc = doc_for_span(hir, m.span);
            let inherited_doc = cx
                .traits_hir
                .get(&imp.trait_id)
                .and_then(|tr| tr.methods.iter().find(|tm| tm.name == m.name))
                .and_then(|tm| doc_for_span(hir, tm.span));
            append_doc_md(&mut m_md, own_doc.as_deref().or(inherited_doc.as_deref()));

            let m_name_sp = decl_name_span(hir, m.span, &m.name, false);
            out.occurrences.push(IdeOccurrence {
                span: m_name_sp,
                def_span: m_name_sp,
                hover_markdown: m_md,
                is_def: true,
            });
            walk_block(cx, &mut m_tp, &mut locals, fn_hover_cache, &m.body, out);
        }
    }
}

/// `.method(...)` 呼び出しの解決先（UFCS 自由関数・`impl` メソッド・`trait` メソッド・組み込みメソッド）を返す。
pub(crate) fn resolve_method_call_hover(
    cx: &GlobalCtx<'_>,
    tp: &TypePrintNames<'_>,
    recv_ty: Option<&HirType>,
    from_mod: ModuleId,
    method: &str,
    fn_hovers: &HashMap<HirFnId, (String, String)>,
) -> Option<(Span, String, Option<HirType>)> {
    let hir = cx.hir;
    if let Some(fids) = cx.visible_fns.get(&(from_mod, method.to_string()))
        && let Some(&fid) = fids.first()
        && let Some(&hfn) = cx.fns_hir.get(&fid)
    {
        let (_, md) = fn_hovers.get(&fid).cloned().unwrap_or_default();
        let def_sp = decl_name_span(hir, hfn.span, &hfn.name, true);
        return Some((def_sp, md, Some(hfn.ret.clone())));
    }

    let base_recv = recv_ty.map(|t| unwrap_base_type(cx, t));
    if let Some(bt) = base_recv {
        for imp in &hir.impls {
            if same_type_head(&imp.target_ty.kind, &bt.kind)
                && let Some(m) = imp.methods.iter().find(|m| m.name == method)
            {
                let tname = trait_name_in_hir(hir, imp.trait_id);
                let imp_tp = TypePrintNames::with_generics(hir, &imp.type_params, &[]);
                let mut ps = vec![m.self_name.clone()];
                for p in &m.params {
                    ps.push(format!("{}: {}", p.name, imp_tp.fmt_type(&p.ty)));
                }
                let target_s = imp_tp.fmt_type(&imp.target_ty);
                let ret_s = imp_tp.fmt_type(&m.ret);
                let mut md = format!(
                    "```hibana\nimpl {tname} for {target_s}\nfn {}({}) -> {ret_s}\n```",
                    m.name,
                    ps.join(", ")
                );
                let own_doc = doc_for_span(hir, m.span);
                let tr_doc = cx
                    .traits_hir
                    .get(&imp.trait_id)
                    .and_then(|tr| tr.methods.iter().find(|tm| tm.name == method))
                    .and_then(|tm| doc_for_span(hir, tm.span));
                append_doc_md(&mut md, own_doc.as_deref().or(tr_doc.as_deref()));
                let def_sp = decl_name_span(hir, m.span, &m.name, false);
                return Some((def_sp, md, Some(m.ret.clone())));
            }
        }
    }

    for tr in &hir.traits {
        if !tr.is_capability
            && let Some(tm) = tr.methods.iter().find(|m| m.name == method)
        {
            let tr_tp = TypePrintNames::with_generics(hir, &tr.type_params, &[]);
            let mut ps = Vec::new();
            if tm.self_local.is_some() {
                ps.push("self".to_string());
            }
            for (_, pn, pt) in &tm.params {
                ps.push(format!("{pn}: {}", tr_tp.fmt_type(pt)));
            }
            let mut md = format!(
                "```hibana\ntrait {}\nfn {}({}) -> {}\n```",
                tr.name,
                tm.name,
                ps.join(", "),
                tr_tp.fmt_type(&tm.ret)
            );
            let doc = doc_for_span(hir, tm.span);
            append_doc_md(&mut md, doc.as_deref());
            let def_sp = decl_name_span(hir, tm.span, &tm.name, false);
            return Some((def_sp, md, Some(tm.ret.clone())));
        }
    }

    if let Some(bt) = base_recv {
        let mk_ty = |kind: HirTypeKind| HirType {
            kind,
            span: Span::default(),
        };
        let (sig, ret_ty): (String, Option<HirType>) = match (&bt.kind, method) {
            (HirTypeKind::Ref(inner), "get") => (
                format!(
                    "fn Ref::get(self: Ref<{}>) -> {}",
                    tp.fmt_type(inner),
                    tp.fmt_type(inner)
                ),
                Some((**inner).clone()),
            ),
            (HirTypeKind::Ref(inner), "set") => (
                format!(
                    "fn Ref::set(self: Ref<{}>, val: {}) -> ()",
                    tp.fmt_type(inner),
                    tp.fmt_type(inner)
                ),
                Some(mk_ty(HirTypeKind::Unit)),
            ),
            (HirTypeKind::Vec(inner), "len") => (
                format!("fn Vec::len(self: Vec<{}>) -> int", tp.fmt_type(inner)),
                Some(mk_ty(HirTypeKind::Int)),
            ),
            (HirTypeKind::Vec(inner), "push") => (
                format!(
                    "fn Vec::push(self: Vec<{}>, item: {}) -> ()",
                    tp.fmt_type(inner),
                    tp.fmt_type(inner)
                ),
                Some(mk_ty(HirTypeKind::Unit)),
            ),
            (HirTypeKind::Str, "len") => (
                "fn String::len(self: String) -> int".into(),
                Some(mk_ty(HirTypeKind::Int)),
            ),
            (HirTypeKind::Str, "parse_int") => (
                "fn String::parse_int(self: String) -> Result<int, String>".into(),
                Some(HirType {
                    kind: HirTypeKind::Enum(
                        hir.result_enum,
                        vec![mk_ty(HirTypeKind::Int), mk_ty(HirTypeKind::Str)],
                    ),
                    span: Span::default(),
                }),
            ),
            (HirTypeKind::Str, "parse_float") => (
                "fn String::parse_float(self: String) -> Result<float, String>".into(),
                Some(HirType {
                    kind: HirTypeKind::Enum(
                        hir.result_enum,
                        vec![mk_ty(HirTypeKind::Float), mk_ty(HirTypeKind::Str)],
                    ),
                    span: Span::default(),
                }),
            ),
            (HirTypeKind::Enum(..), "tag") => (
                format!("fn tag(self: {}) -> String", tp.fmt_type(bt)),
                Some(mk_ty(HirTypeKind::Str)),
            ),
            (HirTypeKind::Enum(..), "is") => (
                format!("fn is(self: {}, variant: String) -> bool", tp.fmt_type(bt)),
                Some(mk_ty(HirTypeKind::Bool)),
            ),
            (_, "to_string") => (
                format!("fn to_string(self: {}) -> String", tp.fmt_type(bt)),
                Some(mk_ty(HirTypeKind::Str)),
            ),
            _ => return None,
        };
        return Some((Span::default(), format!("```hibana\n{sig}\n```"), ret_ty));
    }

    None
}

fn same_type_head(a: &HirTypeKind, b: &HirTypeKind) -> bool {
    matches!(
        (a, b),
        (HirTypeKind::Int, HirTypeKind::Int)
            | (HirTypeKind::Float, HirTypeKind::Float)
            | (HirTypeKind::Bool, HirTypeKind::Bool)
            | (HirTypeKind::Str, HirTypeKind::Str)
            | (HirTypeKind::Vec(_), HirTypeKind::Vec(_))
            | (HirTypeKind::Ref(_), HirTypeKind::Ref(_))
    ) || match (a, b) {
        (HirTypeKind::Struct(s1, _), HirTypeKind::Struct(s2, _)) => s1 == s2,
        (HirTypeKind::Enum(e1, _), HirTypeKind::Enum(e2, _)) => e1 == e2,
        _ => false,
    }
}

pub(crate) fn index_hir_type(
    cx: &mut GlobalCtx<'_>,
    tp: &TypePrintNames<'_>,
    ty: &HirType,
    out: &mut IdeAnalysis,
) {
    if ty.span.start.line == 0 {
        return;
    }
    match &ty.kind {
        HirTypeKind::Struct(sid, args) => {
            if let Some(&s) = cx.structs_hir.get(sid)
                && let Some(head_sp) = callee_head_span(cx.hir, ty.span, &s.name)
            {
                let mut md = format!("```hibana\n{}\n```", format_struct_hover(cx.hir, s));
                let doc = doc_for_span(cx.hir, s.span);
                append_doc_md(&mut md, doc.as_deref());
                if let Some(note) = module_origin_note(cx.hir, s.module) {
                    md.push_str(&format!("\n\n{note}"));
                }
                let def_sp = decl_name_span(cx.hir, s.span, &s.name, false);
                out.occurrences.push(IdeOccurrence {
                    span: head_sp,
                    def_span: def_sp,
                    hover_markdown: md,
                    is_def: false,
                });
            }
            for a in args {
                index_hir_type(cx, tp, a, out);
            }
        }
        HirTypeKind::Enum(eid, args) => {
            if let Some(&e) = cx.enums_hir.get(eid)
                && let Some(head_sp) = callee_head_span(cx.hir, ty.span, &e.name)
            {
                let mut md = format!("```hibana\n{}\n```", format_enum_hover(cx.hir, e));
                let doc = doc_for_span(cx.hir, e.span);
                append_doc_md(&mut md, doc.as_deref());
                let def_sp = decl_name_span(cx.hir, e.span, &e.name, false);
                out.occurrences.push(IdeOccurrence {
                    span: head_sp,
                    def_span: def_sp,
                    hover_markdown: md,
                    is_def: false,
                });
            }
            for a in args {
                index_hir_type(cx, tp, a, out);
            }
        }
        HirTypeKind::Alias(aid, args) => {
            if let Some(&a) = cx.aliases.get(aid)
                && let Some(head_sp) = callee_head_span(cx.hir, ty.span, &a.name)
            {
                let mut md = format!("```hibana\n{}\n```", format_alias_hover(cx.hir, a));
                if let Some(rep_s) = try_compute_rep_display(cx, &a.ty) {
                    md.push_str(&format!("\n物理表現: `{rep_s}`"));
                }
                let doc = doc_for_span(cx.hir, a.span);
                append_doc_md(&mut md, doc.as_deref());
                let def_sp = decl_name_span(cx.hir, a.span, &a.name, false);
                out.occurrences.push(IdeOccurrence {
                    span: head_sp,
                    def_span: def_sp,
                    hover_markdown: md,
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
