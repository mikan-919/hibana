//! IDE / LSP 向け非致命的診断・全 `verify` 反例収集・ホバー・定義ジャンプ・補完インデックス。

use crate::decl::GlobalCtx;
use crate::ide_decl::{index_functions_and_verifies, populate_module_completions};
use crate::ide_fmt::{
    TypePrintNames, format_alias_hover, format_enum_hover, format_fn_signature,
    format_struct_hover, format_trait_hover, module_origin_note, try_compute_rep_display,
};
use crate::ide_span::{
    append_doc_md, decl_name_span, doc_for_span, field_decl_span_and_doc, index_impls,
    index_macros_and_traces,
};
use crate::ide_walk::index_hir_type;
use crate::mono::{CheckOptions, process_mono_job};
use crate::traits::check_overlapping_impls;
use crate::verify::verify_hir_collect_all_errors;
use hibana_hir::{ENTRY_MODULE, HirFnId, HirProgram, ModuleId};
use hibana_span::{Error, Pos, SourceId, Span};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdeSymbolKind {
    Function,
    Method,
    Struct,
    Field,
    Enum,
    Variant,
    TypeAlias,
    Trait,
    Capability,
    Verify,
    Test,
    Module,
    Variable,
    Parameter,
    Macro,
    Syntax,
}

#[derive(Debug, Clone)]
pub struct IdeOccurrence {
    pub span: Span,
    pub def_span: Span,
    pub hover_markdown: String,
    pub is_def: bool,
}

#[derive(Debug, Clone)]
pub struct IdeDocSymbol {
    pub source: SourceId,
    pub name: String,
    pub detail: String,
    pub kind: IdeSymbolKind,
    pub span: Span,
    pub children: Vec<IdeDocSymbol>,
}

#[derive(Debug, Clone)]
pub struct IdeCompletionItem {
    pub label: String,
    pub kind: IdeSymbolKind,
    pub detail: String,
    pub documentation: Option<String>,
}

#[derive(Debug, Clone)]
pub struct IdeScopeLocal {
    pub scope_span: Span,
    pub def_span: Span,
    pub name: String,
    pub mutable: bool,
    pub ty_display: String,
    pub rep_display: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct IdeAnalysis {
    pub diagnostics: Vec<Error>,
    pub verified_names: Vec<String>,
    pub occurrences: Vec<IdeOccurrence>,
    pub doc_symbols: Vec<IdeDocSymbol>,
    pub scope_locals: Vec<IdeScopeLocal>,
    pub module_completions: HashMap<ModuleId, Vec<IdeCompletionItem>>,
    pub qualified_completions: HashMap<String, Vec<IdeCompletionItem>>,
    pub dot_completions: Vec<IdeCompletionItem>,
}

impl IdeAnalysis {
    /// 指定バイトオフセットを包含する最小スパンの出現項目を返す（右端境界接触より内部一致を優先）。
    pub fn occurrence_at(&self, source: SourceId, byte_offset: u32) -> Option<&IdeOccurrence> {
        let mut best: Option<(&IdeOccurrence, (bool, u32))> = None;
        for occ in &self.occurrences {
            if occ.span.source != source || occ.span.start.line == 0 {
                continue;
            }
            let start = occ.span.start.offset;
            let end = occ.span.end.offset.max(start);
            if byte_offset >= start && byte_offset <= end {
                let width = end - start;
                let rank = (width > 0 && byte_offset == end, width);
                match best {
                    None => best = Some((occ, rank)),
                    Some((_, brank)) if rank <= brank => best = Some((occ, rank)),
                    _ => {}
                }
            }
        }
        best.map(|(o, _)| o)
    }

    pub fn hover_at(&self, source: SourceId, byte_offset: u32) -> Option<(&IdeOccurrence, &str)> {
        let occ = self.occurrence_at(source, byte_offset)?;
        if occ.hover_markdown.is_empty() {
            return None;
        }
        Some((occ, occ.hover_markdown.as_str()))
    }

    pub fn definition_at(&self, source: SourceId, byte_offset: u32) -> Option<Span> {
        let occ = self.occurrence_at(source, byte_offset)?;
        (occ.def_span.start.line > 0).then_some(occ.def_span)
    }

    pub fn references_at(
        &self,
        source: SourceId,
        byte_offset: u32,
        include_decl: bool,
    ) -> Vec<Span> {
        let Some(target_def) = self.definition_at(source, byte_offset) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for occ in &self.occurrences {
            if occ.def_span == target_def
                && (include_decl || !occ.is_def)
                && !out.contains(&occ.span)
            {
                out.push(occ.span);
            }
        }
        out
    }

    pub fn doc_symbols_for(&self, source: SourceId) -> Vec<&IdeDocSymbol> {
        self.doc_symbols
            .iter()
            .filter(|s| s.source == source && s.span.start.line > 0)
            .collect()
    }

    pub fn completions_at(
        &self,
        hir: &HirProgram,
        source: SourceId,
        byte_offset: u32,
        qualified_prefix: Option<&str>,
        after_dot: bool,
    ) -> Vec<IdeCompletionItem> {
        if let Some(q) = qualified_prefix {
            return self
                .qualified_completions
                .get(q)
                .cloned()
                .unwrap_or_default();
        }
        if after_dot {
            return self.dot_completions.clone();
        }

        let mut seen = HashSet::new();
        let mut out = Vec::new();

        for loc in &self.scope_locals {
            if loc.scope_span.source == source
                && byte_offset >= loc.scope_span.start.offset
                && byte_offset <= loc.scope_span.end.offset
                && seen.insert(loc.name.clone())
            {
                out.push(IdeCompletionItem {
                    label: loc.name.clone(),
                    kind: IdeSymbolKind::Variable,
                    detail: loc.ty_display.clone(),
                    documentation: loc.rep_display.as_ref().map(|r| format!("物理表現: `{r}`")),
                });
            }
        }

        let mod_id = hir
            .modules
            .iter()
            .find(|m| m.source_id == source)
            .map(|m| m.id)
            .unwrap_or(ENTRY_MODULE);
        if let Some(items) = self.module_completions.get(&mod_id) {
            for item in items {
                if seen.insert(item.label.clone()) {
                    out.push(item.clone());
                }
            }
        }

        for (kw, desc) in [
            ("verify", "全入力シンボリック形式検証ブロック"),
            ("assume", "verify 前提条件"),
            ("assert", "verify 検証性質"),
            ("capability", "代数的効果ケイパビリティ宣言"),
            ("with", "ケイパビリティハンドラ提供 / 要求節"),
            ("refine", "実行時境界での細分化型昇格 refine<T>(val)"),
            ("match", "網羅的パターンマッチ"),
            ("try", "Fail<E> 捕捉ブロック"),
        ] {
            if seen.insert(kw.to_string()) {
                out.push(IdeCompletionItem {
                    label: kw.to_string(),
                    kind: IdeSymbolKind::Function,
                    detail: desc.to_string(),
                    documentation: None,
                });
            }
        }

        out
    }
}

/// HIR プログラムを非致命的モードで型検査・形式検証し、IDE 用インデックスを構築する。
pub fn analyze_hir_for_ide(hir: &HirProgram) -> IdeAnalysis {
    let mut diagnostics = Vec::new();
    let mut seen_diag: HashSet<(u32, u32, u32, String)> = HashSet::new();
    let mut push_err = |e: Error| {
        let resolved = e.with_sources(&hir.sources);
        let (s0, l0, c0) = resolved
            .span
            .map(|sp| (sp.source.0, sp.start.line, sp.start.column))
            .unwrap_or((u32::MAX, 0, 0));
        if seen_diag.insert((s0, l0, c0, resolved.msg.clone())) {
            diagnostics.push(resolved);
        }
    };

    if let Err(e) = check_overlapping_impls(hir) {
        push_err(e);
    }

    let mut cx = GlobalCtx::new(hir);
    if let Err(e) = cx.infer_non_generic_effects() {
        push_err(e);
    }

    let opts = CheckOptions {
        allow_host_build: true,
        allow_host_env_fs: true,
        ..CheckOptions::default()
    };

    for f in &hir.functions {
        if f.is_spec_only {
            continue;
        }
        let is_builtin = hir
            .modules
            .iter()
            .find(|m| m.id == f.module)
            .is_some_and(|m| m.is_builtin_lib);
        if is_builtin {
            continue;
        }
        if f.type_params.is_empty() && f.effect_params.is_empty() {
            match cx.ensure_mono_fn(f.id, &[], &[], f.span) {
                Ok(_) => {
                    while let Some(job) = cx.worklist.pop() {
                        if let Err(e) = process_mono_job(&mut cx, job, &opts) {
                            push_err(e);
                        }
                    }
                }
                Err(e) => push_err(e),
            }
        } else if hir.entry == Some(f.id) {
            push_err(
                Error::new("main 関数はジェネリック引数を持てません")
                    .at(f.span)
                    .with_sources(&hir.sources),
            );
        }
    }

    for (_, mod_id, hir_fid) in &hir.tests {
        if *mod_id == ENTRY_MODULE {
            let sp = cx.fns_hir[hir_fid].span;
            match cx.ensure_mono_fn(*hir_fid, &[], &[], sp) {
                Ok(_) => {
                    while let Some(job) = cx.worklist.pop() {
                        if let Err(e) = process_mono_job(&mut cx, job, &opts) {
                            push_err(e);
                        }
                    }
                }
                Err(e) => push_err(e),
            }
        }
    }

    let (verify_report, verify_errs) = verify_hir_collect_all_errors(hir);
    for ve in verify_errs {
        push_err(ve);
    }

    let mut analysis = IdeAnalysis {
        diagnostics,
        verified_names: verify_report.names.clone(),
        ..IdeAnalysis::default()
    };

    build_ide_index(&mut cx, &verify_report.names, &mut analysis);
    analysis
}

fn build_ide_index(cx: &mut GlobalCtx<'_>, verified_names: &[String], out: &mut IdeAnalysis) {
    let hir = cx.hir;
    let verified_set: HashSet<&str> = verified_names.iter().map(String::as_str).collect();
    let builtin_mods: HashSet<ModuleId> = hir
        .modules
        .iter()
        .filter(|m| m.is_builtin_lib)
        .map(|m| m.id)
        .collect();

    for &(caller_mod, use_span, target_mod) in &hir.use_links {
        if builtin_mods.contains(&caller_mod) {
            continue;
        }
        if let Some(tmod) = hir.modules.iter().find(|m| m.id == target_mod) {
            let sf_name = hir
                .sources
                .iter()
                .find(|s| s.id == tmod.source_id)
                .map(|s| s.name.as_str())
                .unwrap_or(&tmod.display_prefix);
            let kind_str = if tmod.is_sql_module {
                "SQL モジュール"
            } else if tmod.is_builtin_lib {
                "標準ライブラリ"
            } else {
                "Hibana モジュール"
            };
            let def_span = if tmod.is_builtin_lib {
                Span::default()
            } else {
                Span {
                    source: tmod.source_id,
                    start: Pos {
                        line: 1,
                        column: 1,
                        offset: 0,
                    },
                    end: Pos {
                        line: 1,
                        column: 1,
                        offset: 0,
                    },
                }
            };
            out.occurrences.push(IdeOccurrence {
                span: use_span,
                def_span,
                hover_markdown: format!("**{kind_str}**: `{sf_name}`"),
                is_def: false,
            });
        }
    }

    for (mname, mdesc) in [
        ("sql", "色なし SQL ケイパビリティ SqlDb / SqlRow / SqlValue"),
        ("http", "ゼロ依存 HTTP/1.1 & TLS 1.3 クライアント Http"),
        ("url", "RFC 3986 URL パーサ・クエリビルダー"),
        ("crypto", "SHA-2 / HMAC / HKDF / CSPRNG / 定数時間比較"),
        ("collections", "永続 Map / Set コレクション"),
        ("math", "数学定数・初等関数"),
        ("fs", "ファイル読み書きケイパビリティ Fs"),
        ("env", "コマンドライン引数・環境変数 Env"),
        ("build", "セルフホストビルドケイパビリティ Build / Byte"),
    ] {
        out.qualified_completions
            .entry("std".into())
            .or_default()
            .push(IdeCompletionItem {
                label: mname.into(),
                kind: IdeSymbolKind::Module,
                detail: mdesc.into(),
                documentation: None,
            });
    }

    let mut fn_hover_cache: HashMap<HirFnId, (String, String)> = HashMap::new();
    for f in &hir.functions {
        let inferred = cx.non_generic_effects.get(&f.id);
        let sig = format_fn_signature(cx, f, inferred);
        let mut md = format!("```hibana\n{sig}\n```");
        let doc = doc_for_span(hir, f.span);
        append_doc_md(&mut md, doc.as_deref());
        if let Some(note) = module_origin_note(hir, f.module) {
            md.push_str(&format!("\n\n{note}"));
        }
        fn_hover_cache.insert(f.id, (sig, md));
    }

    let mut dot_seen = HashSet::new();

    for s in &hir.structs {
        let tp = TypePrintNames::with_generics(hir, &s.type_params, &[]);
        let hover_code = format_struct_hover(hir, s);
        let mut md = format!("```hibana\n{hover_code}\n```");
        let s_doc = doc_for_span(hir, s.span);
        append_doc_md(&mut md, s_doc.as_deref());
        if let Some(note) = module_origin_note(hir, s.module) {
            md.push_str(&format!("\n\n{note}"));
        }
        let is_user = !builtin_mods.contains(&s.module) && s.span.start.line > 0;
        if is_user {
            let name_sp = decl_name_span(hir, s.span, &s.name, false);
            out.occurrences.push(IdeOccurrence {
                span: name_sp,
                def_span: name_sp,
                hover_markdown: md.clone(),
                is_def: true,
            });
            let mut prev_off = s.span.start.offset;
            let mut children = Vec::with_capacity(s.fields.len());
            for (fname, fty) in &s.fields {
                index_hir_type(cx, &tp, fty, out);
                let fty_s = tp.fmt_type(fty);
                let (f_sp, f_doc) = if s.is_tuple {
                    (fty.span, None)
                } else {
                    let pair = field_decl_span_and_doc(hir, s.span, prev_off, fname, fty.span);
                    prev_off = fty.span.end.offset;
                    pair
                };
                if !s.is_tuple && f_sp != fty.span {
                    let mut f_md = format!("```hibana\n{}.{fname}: {fty_s}\n```", s.name);
                    if let Some(rep) = try_compute_rep_display(cx, fty) {
                        f_md.push_str(&format!("\n物理表現: `{rep}`"));
                    }
                    append_doc_md(&mut f_md, f_doc.as_deref());
                    out.occurrences.push(IdeOccurrence {
                        span: f_sp,
                        def_span: f_sp,
                        hover_markdown: f_md,
                        is_def: true,
                    });
                }
                children.push(IdeDocSymbol {
                    source: s.span.source,
                    name: fname.clone(),
                    detail: fty_s,
                    kind: IdeSymbolKind::Field,
                    span: f_sp,
                    children: Vec::new(),
                });
            }
            out.doc_symbols.push(IdeDocSymbol {
                source: s.span.source,
                name: s.name.clone(),
                detail: "struct".into(),
                kind: IdeSymbolKind::Struct,
                span: s.span,
                children,
            });
        }
        for (fname, fty) in &s.fields {
            let fty_s = tp.fmt_type(fty);
            if dot_seen.insert(format!("field:{}:{fname}", s.name)) {
                out.dot_completions.push(IdeCompletionItem {
                    label: fname.clone(),
                    kind: IdeSymbolKind::Field,
                    detail: format!("{}.{} : {fty_s}", s.name, fname),
                    documentation: None,
                });
            }
        }
    }

    for e in &hir.enums {
        let tp = TypePrintNames::with_generics(hir, &e.type_params, &[]);
        let hover_code = format_enum_hover(hir, e);
        let mut md = format!("```hibana\n{hover_code}\n```");
        let e_doc = doc_for_span(hir, e.span);
        append_doc_md(&mut md, e_doc.as_deref());
        if !builtin_mods.contains(&e.module) && e.span.start.line > 0 {
            let name_sp = decl_name_span(hir, e.span, &e.name, false);
            out.occurrences.push(IdeOccurrence {
                span: name_sp,
                def_span: name_sp,
                hover_markdown: md,
                is_def: true,
            });
            let mut children = Vec::with_capacity(e.variants.len());
            for v in &e.variants {
                for (_, vt) in &v.fields {
                    index_hir_type(cx, &tp, vt, out);
                }
                let v_name_sp = decl_name_span(hir, v.span, &v.name, false);
                let v_sig = if v.fields.is_empty() {
                    format!("{}::{}", e.name, v.name)
                } else if v.is_record {
                    let fs: Vec<String> = v
                        .fields
                        .iter()
                        .map(|(n, t)| format!("{n}: {}", tp.fmt_type(t)))
                        .collect();
                    format!("{}::{} {{ {} }}", e.name, v.name, fs.join(", "))
                } else {
                    let fs: Vec<String> = v.fields.iter().map(|(_, t)| tp.fmt_type(t)).collect();
                    format!("{}::{}({})", e.name, v.name, fs.join(", "))
                };
                let mut v_md = format!("```hibana\n{v_sig}\n```");
                let v_doc = doc_for_span(hir, v.span);
                append_doc_md(&mut v_md, v_doc.as_deref());
                if v_name_sp.start.line > 0 {
                    out.occurrences.push(IdeOccurrence {
                        span: v_name_sp,
                        def_span: v_name_sp,
                        hover_markdown: v_md,
                        is_def: true,
                    });
                }
                children.push(IdeDocSymbol {
                    source: e.span.source,
                    name: v.name.clone(),
                    detail: String::new(),
                    kind: IdeSymbolKind::Variant,
                    span: v.span,
                    children: Vec::new(),
                });
            }
            out.doc_symbols.push(IdeDocSymbol {
                source: e.span.source,
                name: e.name.clone(),
                detail: "enum".into(),
                kind: IdeSymbolKind::Enum,
                span: e.span,
                children,
            });
        }
        for v in &e.variants {
            let detail = if v.fields.is_empty() {
                format!("{}::{}", e.name, v.name)
            } else if v.is_record {
                let fs: Vec<String> = v
                    .fields
                    .iter()
                    .map(|(n, t)| format!("{n}: {}", tp.fmt_type(t)))
                    .collect();
                format!("{}::{} {{ {} }}", e.name, v.name, fs.join(", "))
            } else {
                let fs: Vec<String> = v.fields.iter().map(|(_, t)| tp.fmt_type(t)).collect();
                format!("{}::{}({})", e.name, v.name, fs.join(", "))
            };
            if v.is_record {
                for (fname, fty) in &v.fields {
                    let fty_s = tp.fmt_type(fty);
                    if dot_seen.insert(format!("efield:{}:{fname}", e.name)) {
                        out.dot_completions.push(IdeCompletionItem {
                            label: fname.clone(),
                            kind: IdeSymbolKind::Field,
                            detail: format!("{}::{}.{} : {fty_s}", e.name, v.name, fname),
                            documentation: None,
                        });
                    }
                }
            }
            let v_doc = doc_for_span(hir, v.span);
            out.qualified_completions
                .entry(e.name.clone())
                .or_default()
                .push(IdeCompletionItem {
                    label: v.name.clone(),
                    kind: IdeSymbolKind::Variant,
                    detail,
                    documentation: v_doc,
                });
        }
    }

    for a in &hir.type_aliases {
        let tp = TypePrintNames::with_generics(hir, &a.type_params, &[]);
        let code = format_alias_hover(hir, a);
        let mut md = format!("```hibana\n{code}\n```");
        if let Some(rep_s) = try_compute_rep_display(cx, &a.ty) {
            md.push_str(&format!("\n物理表現: `{rep_s}`"));
        }
        let a_doc = doc_for_span(hir, a.span);
        append_doc_md(&mut md, a_doc.as_deref());
        if !builtin_mods.contains(&a.module) && a.span.start.line > 0 {
            index_hir_type(cx, &tp, &a.ty, out);
            let name_sp = decl_name_span(hir, a.span, &a.name, false);
            out.occurrences.push(IdeOccurrence {
                span: name_sp,
                def_span: name_sp,
                hover_markdown: md,
                is_def: true,
            });
            out.doc_symbols.push(IdeDocSymbol {
                source: a.span.source,
                name: a.name.clone(),
                detail: code,
                kind: IdeSymbolKind::TypeAlias,
                span: a.span,
                children: Vec::new(),
            });
        }
    }

    for t in &hir.traits {
        let code = format_trait_hover(hir, t);
        let mut md = format!("```hibana\n{code}\n```");
        let t_doc = doc_for_span(hir, t.span);
        append_doc_md(&mut md, t_doc.as_deref());
        let kind = if t.is_capability {
            IdeSymbolKind::Capability
        } else {
            IdeSymbolKind::Trait
        };
        let is_user_trait = !builtin_mods.contains(&t.module) && t.span.start.line > 0;
        let tp = TypePrintNames::with_generics(hir, &t.type_params, &[]);
        if is_user_trait {
            let name_sp = decl_name_span(hir, t.span, &t.name, false);
            out.occurrences.push(IdeOccurrence {
                span: name_sp,
                def_span: name_sp,
                hover_markdown: md,
                is_def: true,
            });
            out.doc_symbols.push(IdeDocSymbol {
                source: t.span.source,
                name: t.name.clone(),
                detail: if t.is_capability {
                    "capability".into()
                } else {
                    "trait".into()
                },
                kind,
                span: t.span,
                children: Vec::new(),
            });
        }
        for m in &t.methods {
            let ps: Vec<String> = m
                .params
                .iter()
                .map(|(_, pn, pt)| format!("{pn}: {}", tp.fmt_type(pt)))
                .collect();
            let sig = format!(
                "fn {}({}) -> {}",
                m.name,
                ps.join(", "),
                tp.fmt_type(&m.ret)
            );
            let m_doc = doc_for_span(hir, m.span);
            if is_user_trait && m.span.start.line > 0 {
                for (_, _, pt) in &m.params {
                    index_hir_type(cx, &tp, pt, out);
                }
                index_hir_type(cx, &tp, &m.ret, out);
                let m_sp = decl_name_span(hir, m.span, &m.name, false);
                let kw = if t.is_capability {
                    "capability"
                } else {
                    "trait"
                };
                let mut m_md = format!("```hibana\n{kw} {}\n{sig}\n```", t.name);
                append_doc_md(&mut m_md, m_doc.as_deref());
                out.occurrences.push(IdeOccurrence {
                    span: m_sp,
                    def_span: m_sp,
                    hover_markdown: m_md,
                    is_def: true,
                });
            }
            if t.is_capability {
                out.qualified_completions
                    .entry(t.name.clone())
                    .or_default()
                    .push(IdeCompletionItem {
                        label: m.name.clone(),
                        kind: IdeSymbolKind::Method,
                        detail: format!("{}::{} — {sig}", t.name, m.name),
                        documentation: m_doc,
                    });
            } else if m.self_local.is_some() && dot_seen.insert(format!("method:{}", m.name)) {
                out.dot_completions.push(IdeCompletionItem {
                    label: m.name.clone(),
                    kind: IdeSymbolKind::Method,
                    detail: sig,
                    documentation: m_doc,
                });
            }
        }
    }

    if dot_seen.insert("enum_builtin:tag".into()) {
        out.dot_completions.push(IdeCompletionItem {
            label: "tag".into(),
            kind: IdeSymbolKind::Method,
            detail: "fn tag(self) -> String".into(),
            documentation: Some("列挙型値の現在のバリアント名を文字列として返します。".into()),
        });
    }
    if dot_seen.insert("enum_builtin:is".into()) {
        out.dot_completions.push(IdeCompletionItem {
            label: "is".into(),
            kind: IdeSymbolKind::Method,
            detail: "fn is(self, variant: String) -> bool".into(),
            documentation: Some("列挙型値が指定したバリアント名と一致するか判定します。".into()),
        });
    }

    index_macros_and_traces(cx, &builtin_mods, out);
    populate_module_completions(cx, &builtin_mods, &fn_hover_cache, &mut dot_seen, out);
    index_impls(cx, &builtin_mods, &fn_hover_cache, out);
    index_functions_and_verifies(cx, &builtin_mods, &verified_set, &fn_hover_cache, out);
}
