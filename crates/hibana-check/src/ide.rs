//! IDE / LSP 向け非致命的診断・全 `verify` 反例収集・ホバー・定義ジャンプ・補完インデックス。

use crate::decl::GlobalCtx;
use crate::ide_fmt::{
    TypePrintNames, format_alias_hover, format_enum_hover, format_fn_signature,
    format_struct_hover, format_trait_hover, format_verify_hover, module_origin_note,
    try_compute_rep_display,
};
use crate::ide_walk::{LocalInfo, index_hir_type, walk_block};
use crate::mono::{CheckOptions, process_mono_job};
use crate::traits::check_overlapping_impls;
use crate::verify::verify_hir_collect_all_errors;
use hibana_hir::{AssocOwner, ENTRY_MODULE, HirFnId, HirLocalId, HirProgram, ModuleId};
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
    /// 指定バイトオフセットを包含する最小スパンの出現項目を返す。
    pub fn occurrence_at(&self, source: SourceId, byte_offset: u32) -> Option<&IdeOccurrence> {
        let mut best: Option<(&IdeOccurrence, u32)> = None;
        for occ in &self.occurrences {
            if occ.span.source != source || occ.span.start.line == 0 {
                continue;
            }
            let start = occ.span.start.offset;
            let end = occ.span.end.offset.max(start);
            if byte_offset >= start && byte_offset <= end {
                let width = end - start;
                match best {
                    None => best = Some((occ, width)),
                    Some((_, bw)) if width <= bw => best = Some((occ, width)),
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
        if let Some(note) = module_origin_note(hir, f.module) {
            md.push_str(&format!("\n{note}"));
        }
        fn_hover_cache.insert(f.id, (sig, md));
    }

    let mut dot_seen = HashSet::new();

    for s in &hir.structs {
        let tp = TypePrintNames::with_generics(hir, &s.type_params, &[]);
        let hover_code = format_struct_hover(hir, s);
        let mut md = format!("```hibana\n{hover_code}\n```");
        if let Some(note) = module_origin_note(hir, s.module) {
            md.push_str(&format!("\n{note}"));
        }
        if !builtin_mods.contains(&s.module) && s.span.start.line > 0 {
            out.occurrences.push(IdeOccurrence {
                span: s.span,
                def_span: s.span,
                hover_markdown: md,
                is_def: true,
            });
            let children: Vec<IdeDocSymbol> = s
                .fields
                .iter()
                .map(|(fname, fty)| IdeDocSymbol {
                    source: s.span.source,
                    name: fname.clone(),
                    detail: tp.fmt_type(fty),
                    kind: IdeSymbolKind::Field,
                    span: fty.span,
                    children: Vec::new(),
                })
                .collect();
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
        let md = format!("```hibana\n{hover_code}\n```");
        if !builtin_mods.contains(&e.module) && e.span.start.line > 0 {
            out.occurrences.push(IdeOccurrence {
                span: e.span,
                def_span: e.span,
                hover_markdown: md,
                is_def: true,
            });
            let children: Vec<IdeDocSymbol> = e
                .variants
                .iter()
                .map(|v| IdeDocSymbol {
                    source: e.span.source,
                    name: v.name.clone(),
                    detail: String::new(),
                    kind: IdeSymbolKind::Variant,
                    span: v.span,
                    children: Vec::new(),
                })
                .collect();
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
            } else {
                let fs: Vec<String> = v.fields.iter().map(|(_, t)| tp.fmt_type(t)).collect();
                format!("{}::{}({})", e.name, v.name, fs.join(", "))
            };
            out.qualified_completions
                .entry(e.name.clone())
                .or_default()
                .push(IdeCompletionItem {
                    label: v.name.clone(),
                    kind: IdeSymbolKind::Variant,
                    detail,
                    documentation: None,
                });
        }
    }

    for a in &hir.type_aliases {
        let code = format_alias_hover(hir, a);
        let mut md = format!("```hibana\n{code}\n```");
        if let Some(rep_s) = try_compute_rep_display(cx, &a.ty) {
            md.push_str(&format!("\n物理表現: `{rep_s}`"));
        }
        if !builtin_mods.contains(&a.module) && a.span.start.line > 0 {
            out.occurrences.push(IdeOccurrence {
                span: a.span,
                def_span: a.span,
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
        let md = format!("```hibana\n{code}\n```");
        let kind = if t.is_capability {
            IdeSymbolKind::Capability
        } else {
            IdeSymbolKind::Trait
        };
        if !builtin_mods.contains(&t.module) && t.span.start.line > 0 {
            out.occurrences.push(IdeOccurrence {
                span: t.span,
                def_span: t.span,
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
        let tp = TypePrintNames::with_generics(hir, &t.type_params, &[]);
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
            if t.is_capability {
                out.qualified_completions
                    .entry(t.name.clone())
                    .or_default()
                    .push(IdeCompletionItem {
                        label: m.name.clone(),
                        kind: IdeSymbolKind::Method,
                        detail: format!("{}::{} — {sig}", t.name, m.name),
                        documentation: None,
                    });
            } else if m.self_local.is_some() && dot_seen.insert(format!("method:{}", m.name)) {
                out.dot_completions.push(IdeCompletionItem {
                    label: m.name.clone(),
                    kind: IdeSymbolKind::Method,
                    detail: sig,
                    documentation: None,
                });
            }
        }
    }

    populate_module_completions(cx, &builtin_mods, &fn_hover_cache, &mut dot_seen, out);
    index_functions_and_verifies(cx, &builtin_mods, &verified_set, &fn_hover_cache, out);
}

fn populate_module_completions(
    cx: &GlobalCtx<'_>,
    builtin_mods: &HashSet<ModuleId>,
    fn_hover_cache: &HashMap<HirFnId, (String, String)>,
    dot_seen: &mut HashSet<String>,
    out: &mut IdeAnalysis,
) {
    let hir = cx.hir;
    for &(mod_id, ref fname, ref fids) in &hir.visible_fns {
        if builtin_mods.contains(&mod_id) {
            continue;
        }
        if let Some(&fid) = fids.first()
            && let Some((sig, md)) = fn_hover_cache.get(&fid)
        {
            let hfn = cx.fns_hir[&fid];
            if hfn.owner.is_none() && !fname.starts_with("__") {
                out.module_completions
                    .entry(mod_id)
                    .or_default()
                    .push(IdeCompletionItem {
                        label: fname.clone(),
                        kind: IdeSymbolKind::Function,
                        detail: sig.clone(),
                        documentation: Some(md.clone()),
                    });
            }
            if !hfn.params.is_empty()
                && hfn.owner.is_none()
                && !fname.starts_with("__")
                && dot_seen.insert(format!("ufcs:{fname}"))
            {
                out.dot_completions.push(IdeCompletionItem {
                    label: fname.clone(),
                    kind: IdeSymbolKind::Method,
                    detail: sig.clone(),
                    documentation: None,
                });
            }
        }
    }
    for minfo in &hir.modules {
        if minfo.is_builtin_lib {
            continue;
        }
        let list = out.module_completions.entry(minfo.id).or_default();
        for s in &hir.structs {
            if (s.module == minfo.id || s.is_pub) && !s.name.starts_with("__") {
                list.push(IdeCompletionItem {
                    label: s.name.clone(),
                    kind: IdeSymbolKind::Struct,
                    detail: format!("struct {}", s.name),
                    documentation: None,
                });
            }
        }
        for e in &hir.enums {
            if e.module == minfo.id || e.is_pub {
                list.push(IdeCompletionItem {
                    label: e.name.clone(),
                    kind: IdeSymbolKind::Enum,
                    detail: format!("enum {}", e.name),
                    documentation: None,
                });
            }
        }
        for a in &hir.type_aliases {
            if a.module == minfo.id || a.is_pub {
                list.push(IdeCompletionItem {
                    label: a.name.clone(),
                    kind: IdeSymbolKind::TypeAlias,
                    detail: format_alias_hover(hir, a),
                    documentation: None,
                });
            }
        }
        for t in &hir.traits {
            if t.module == minfo.id || t.is_pub {
                list.push(IdeCompletionItem {
                    label: t.name.clone(),
                    kind: if t.is_capability {
                        IdeSymbolKind::Capability
                    } else {
                        IdeSymbolKind::Trait
                    },
                    detail: if t.is_capability {
                        format!("capability {}", t.name)
                    } else {
                        format!("trait {}", t.name)
                    },
                    documentation: None,
                });
            }
        }
    }
}

fn index_functions_and_verifies(
    cx: &mut GlobalCtx<'_>,
    builtin_mods: &HashSet<ModuleId>,
    verified_set: &HashSet<&str>,
    fn_hover_cache: &HashMap<HirFnId, (String, String)>,
    out: &mut IdeAnalysis,
) {
    let hir = cx.hir;
    let test_fn_ids: HashMap<HirFnId, String> = hir
        .tests
        .iter()
        .map(|(lbl, _, fid)| (*fid, lbl.clone()))
        .collect();
    for f in &hir.functions {
        if let Some(owner) = &f.owner {
            let owner_name = match owner {
                AssocOwner::Int => Some("int".to_string()),
                AssocOwner::Float => Some("float".to_string()),
                AssocOwner::Bool => Some("bool".to_string()),
                AssocOwner::Str => Some("String".to_string()),
                AssocOwner::Vec => Some("Vec".to_string()),
                AssocOwner::Ref => Some("Ref".to_string()),
                AssocOwner::Struct(sid) => cx.struct_names.get(sid).cloned(),
                AssocOwner::Enum(eid) => cx.enum_names.get(eid).cloned(),
            };
            if let Some(oname) = owner_name
                && let Some((sig, _)) = fn_hover_cache.get(&f.id)
            {
                out.qualified_completions
                    .entry(oname)
                    .or_default()
                    .push(IdeCompletionItem {
                        label: f.name.clone(),
                        kind: IdeSymbolKind::Method,
                        detail: sig.clone(),
                        documentation: None,
                    });
            }
        }

        if builtin_mods.contains(&f.module) {
            continue;
        }
        let (sig, md) = fn_hover_cache.get(&f.id).cloned().unwrap_or_default();
        if f.span.start.line > 0 {
            out.occurrences.push(IdeOccurrence {
                span: f.span,
                def_span: f.span,
                hover_markdown: md,
                is_def: true,
            });
            let (sym_name, sym_kind) = if let Some(lbl) = test_fn_ids.get(&f.id) {
                (format!("test \"{lbl}\""), IdeSymbolKind::Test)
            } else {
                (
                    f.name.clone(),
                    if f.owner.is_some() {
                        IdeSymbolKind::Method
                    } else {
                        IdeSymbolKind::Function
                    },
                )
            };
            out.doc_symbols.push(IdeDocSymbol {
                source: f.span.source,
                name: sym_name,
                detail: sig,
                kind: sym_kind,
                span: f.span,
                children: Vec::new(),
            });
        }

        let is_sql_mod = hir
            .modules
            .iter()
            .find(|m| m.id == f.module)
            .is_some_and(|m| m.is_sql_module);
        if is_sql_mod {
            continue;
        }

        let mut tp = TypePrintNames::with_generics(hir, &f.type_params, &f.effect_params);
        let mut locals: HashMap<HirLocalId, LocalInfo> = HashMap::new();
        for p in &f.params {
            tp.locals.insert(p.id, p.name.clone());
            index_hir_type(cx, &tp, &p.ty, out);
            let ty_s = tp.fmt_type(&p.ty);
            let rep_s = try_compute_rep_display(cx, &p.ty);
            locals.insert(
                p.id,
                LocalInfo {
                    def_span: p.span,
                    name: p.name.clone(),
                    mutable: false,
                    hir_ty: Some(p.ty.clone()),
                    ty_display: ty_s.clone(),
                    rep_display: rep_s.clone(),
                },
            );
            out.scope_locals.push(IdeScopeLocal {
                scope_span: f.body.span,
                def_span: p.span,
                name: p.name.clone(),
                mutable: false,
                ty_display: ty_s,
                rep_display: rep_s,
            });
        }
        index_hir_type(cx, &tp, &f.ret, out);
        walk_block(cx, &mut tp, &mut locals, fn_hover_cache, &f.body, out);
    }

    for v in &hir.verifies {
        if builtin_mods.contains(&v.module) {
            continue;
        }
        let proved = verified_set.contains(v.name.as_str());
        let md = format_verify_hover(hir, v, proved);
        if v.span.start.line > 0 {
            out.occurrences.push(IdeOccurrence {
                span: v.span,
                def_span: v.span,
                hover_markdown: md,
                is_def: true,
            });
            out.doc_symbols.push(IdeDocSymbol {
                source: v.span.source,
                name: format!("verify {}", v.name),
                detail: if proved {
                    "verified".into()
                } else {
                    "unverified".into()
                },
                kind: IdeSymbolKind::Verify,
                span: v.span,
                children: Vec::new(),
            });
        }
        let mut tp = TypePrintNames::from_hir(hir);
        let mut locals: HashMap<HirLocalId, LocalInfo> = HashMap::new();
        for p in &v.params {
            tp.locals.insert(p.id, p.name.clone());
            index_hir_type(cx, &tp, &p.ty, out);
            let ty_s = tp.fmt_type(&p.ty);
            let rep_s = try_compute_rep_display(cx, &p.ty);
            locals.insert(
                p.id,
                LocalInfo {
                    def_span: p.span,
                    name: p.name.clone(),
                    mutable: false,
                    hir_ty: Some(p.ty.clone()),
                    ty_display: ty_s.clone(),
                    rep_display: rep_s.clone(),
                },
            );
            out.scope_locals.push(IdeScopeLocal {
                scope_span: v.body.span,
                def_span: p.span,
                name: p.name.clone(),
                mutable: false,
                ty_display: ty_s,
                rep_display: rep_s,
            });
        }
        walk_block(cx, &mut tp, &mut locals, fn_hover_cache, &v.body, out);
    }
}
