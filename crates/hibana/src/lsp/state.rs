//! LSP ワークスペース状態・未保存バッファ逆依存グラフ・診断および IDE クエリ応答。

use super::json::Json;
use super::semantic::encode_semantic_tokens;
use super::uri_pos::{LineIndex, file_uri_to_path, path_to_file_uri};
use hibana_check::ide::{
    IdeAnalysis, IdeCompletionItem, IdeDocSymbol, IdeSymbolKind, analyze_hir_for_ide,
};
use hibana_hir::{FileOverlays, HirProgram, load_and_lower_file_with_overlays, normalize_path};
use hibana_span::{SourceId, Span};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub struct OpenDoc {
    pub uri: String,
    pub text: String,
    pub version: i64,
    pub line_index: LineIndex,
}

pub struct CompiledUnit {
    pub hir: HirProgram,
    pub ide: IdeAnalysis,
}

#[derive(Default)]
pub struct WorkspaceState {
    pub open_docs: HashMap<PathBuf, OpenDoc>,
    pub overlays: FileOverlays,
    pub deps_of_root: HashMap<PathBuf, HashSet<PathBuf>>,
    pub cached_units: HashMap<PathBuf, CompiledUnit>,
    pub active_diag_files: HashSet<PathBuf>,
}

impl WorkspaceState {
    pub fn on_did_open(&mut self, uri: &str, version: i64, text: String) -> Vec<Json> {
        let Some(path) = file_uri_to_path(uri) else {
            return Vec::new();
        };
        let line_index = LineIndex::new(&text);
        self.overlays.insert(path.clone(), text.clone());
        self.open_docs.insert(
            path.clone(),
            OpenDoc {
                uri: uri.to_string(),
                text,
                version,
                line_index,
            },
        );
        self.reanalyze_affected(&path)
    }

    pub fn on_did_change(&mut self, uri: &str, version: i64, text: String) -> Vec<Json> {
        let Some(path) = file_uri_to_path(uri) else {
            return Vec::new();
        };
        let line_index = LineIndex::new(&text);
        self.overlays.insert(path.clone(), text.clone());
        self.open_docs.insert(
            path.clone(),
            OpenDoc {
                uri: uri.to_string(),
                text,
                version,
                line_index,
            },
        );
        self.reanalyze_affected(&path)
    }

    pub fn on_did_save(&mut self, uri: &str, text_opt: Option<String>) -> Vec<Json> {
        let Some(path) = file_uri_to_path(uri) else {
            return Vec::new();
        };
        if let Some(text) = text_opt {
            let line_index = LineIndex::new(&text);
            self.overlays.insert(path.clone(), text.clone());
            if let Some(doc) = self.open_docs.get_mut(&path) {
                doc.text = text;
                doc.line_index = line_index;
            }
        }
        self.reanalyze_affected(&path)
    }

    pub fn on_did_close(&mut self, uri: &str) -> Vec<Json> {
        let Some(path) = file_uri_to_path(uri) else {
            return Vec::new();
        };
        self.open_docs.remove(&path);
        self.overlays.remove(&path);
        self.cached_units.remove(&path);
        self.deps_of_root.remove(&path);

        let mut notifs = self.reanalyze_all_open();
        self.active_diag_files.remove(&path);
        notifs.push(make_publish_diagnostics_notif(uri, &[]));
        notifs
    }

    fn is_analyzable_ext(path: &Path) -> bool {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        name.ends_with(".hb") || name.ends_with(".sql")
    }

    fn reanalyze_affected(&mut self, changed: &Path) -> Vec<Json> {
        let mut roots: Vec<PathBuf> = Vec::new();
        if Self::is_analyzable_ext(changed) && self.open_docs.contains_key(changed) {
            roots.push(changed.to_path_buf());
        }
        let changed_is_sql = changed
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".sql"));

        for open_path in self.open_docs.keys() {
            if !Self::is_analyzable_ext(open_path) || roots.contains(open_path) {
                continue;
            }
            let depends = self
                .deps_of_root
                .get(open_path)
                .is_some_and(|deps| deps.contains(changed));
            let missing_unit = !self.cached_units.contains_key(open_path);
            let same_stem_companion = same_stem_pair(open_path, changed);
            if depends || missing_unit || same_stem_companion || changed_is_sql {
                roots.push(open_path.clone());
            }
        }
        self.run_analysis_for_roots(&roots)
    }

    fn reanalyze_all_open(&mut self) -> Vec<Json> {
        let roots: Vec<PathBuf> = self
            .open_docs
            .keys()
            .filter(|p| Self::is_analyzable_ext(p))
            .cloned()
            .collect();
        self.run_analysis_for_roots(&roots)
    }

    fn run_analysis_for_roots(&mut self, roots: &[PathBuf]) -> Vec<Json> {
        for root in roots {
            let Some(src) = self.read_latest_text(root) else {
                continue;
            };
            match load_and_lower_file_with_overlays(root, &src, &self.overlays) {
                Ok(hir) => {
                    let mut deps: HashSet<PathBuf> = hir.loaded_file_paths().into_iter().collect();
                    deps.insert(root.clone());
                    self.deps_of_root.insert(root.clone(), deps);
                    let ide = analyze_hir_for_ide(&hir);
                    self.cached_units
                        .insert(root.clone(), CompiledUnit { hir, ide });
                }
                Err(err) => {
                    self.deps_of_root
                        .entry(root.clone())
                        .or_default()
                        .insert(root.clone());
                    if let Some(prev) = self.cached_units.get_mut(root) {
                        // 入力途中の構文エラー時（例: `p.` 直後）も直前の有効なシンボル索引・補完辞書を保持する
                        prev.ide.diagnostics = vec![err];
                    } else {
                        let mut ide = IdeAnalysis::default();
                        ide.diagnostics.push(err);
                        let dummy_hir = empty_hir_placeholder(root);
                        self.cached_units.insert(
                            root.clone(),
                            CompiledUnit {
                                hir: dummy_hir,
                                ide,
                            },
                        );
                    }
                }
            }
        }

        let mut per_file: HashMap<PathBuf, Vec<Json>> = HashMap::new();
        let mut seen_per_file: HashMap<PathBuf, HashSet<(u32, u32, String)>> = HashMap::new();
        for open_p in self.open_docs.keys() {
            if Self::is_analyzable_ext(open_p) {
                per_file.entry(open_p.clone()).or_default();
            }
        }

        for (root_path, unit) in &self.cached_units {
            if !self.open_docs.contains_key(root_path) {
                continue;
            }
            for err in &unit.ide.diagnostics {
                let target_path = err
                    .source_path
                    .as_deref()
                    .map(normalize_path)
                    .unwrap_or_else(|| root_path.clone());
                let (src_text, line_idx) = self.text_and_index_for(&target_path);
                let (start, end) = match err.span {
                    Some(sp) if sp.start.line > 0 => {
                        line_idx.span_to_lsp_range(&src_text, sp, true)
                    }
                    _ => ((0, 0), (0, 1)),
                };
                let mut msg = err.msg.clone();
                if let Some(help) = &err.help {
                    msg.push_str("\nヒント: ");
                    msg.push_str(help);
                }
                let dedup_key = (start.0, start.1, msg.clone());
                if seen_per_file
                    .entry(target_path.clone())
                    .or_default()
                    .insert(dedup_key)
                {
                    per_file
                        .entry(target_path)
                        .or_default()
                        .push(make_lsp_diagnostic(start, end, &msg));
                }
            }
        }

        let prev_active = std::mem::take(&mut self.active_diag_files);
        for old_p in prev_active {
            per_file.entry(old_p).or_default();
        }

        let mut notifications = Vec::new();
        for (file_path, diags) in per_file {
            if !diags.is_empty() {
                self.active_diag_files.insert(file_path.clone());
            }
            let uri = self
                .open_docs
                .get(&file_path)
                .map(|d| d.uri.clone())
                .unwrap_or_else(|| path_to_file_uri(&file_path));
            notifications.push(make_publish_diagnostics_notif(&uri, &diags));
        }
        notifications
    }

    fn read_latest_text(&self, path: &Path) -> Option<String> {
        if let Some(doc) = self.open_docs.get(path) {
            return Some(doc.text.clone());
        }
        if let Some(t) = self.overlays.get(path) {
            return Some(t.clone());
        }
        fs::read_to_string(path).ok()
    }

    fn text_and_index_for(&self, path: &Path) -> (String, LineIndex) {
        if let Some(doc) = self.open_docs.get(path) {
            return (doc.text.clone(), doc.line_index.clone());
        }
        let text = self.read_latest_text(path).unwrap_or_default();
        let idx = LineIndex::new(&text);
        (text, idx)
    }

    fn unit_and_source_for(&mut self, path: &Path) -> Option<(&CompiledUnit, SourceId)> {
        if !self.cached_units.contains_key(path) && Self::is_analyzable_ext(path) {
            let _ = self.run_analysis_for_roots(&[path.to_path_buf()]);
        }
        if let Some(unit) = self.cached_units.get(path)
            && let Some(sid) = find_source_id_in_hir(&unit.hir, path)
        {
            return Some((unit, sid));
        }
        for (root, unit) in &self.cached_units {
            if self.open_docs.contains_key(root)
                && let Some(sid) = find_source_id_in_hir(&unit.hir, path)
            {
                return Some((unit, sid));
            }
        }
        None
    }

    pub fn handle_hover(&mut self, uri: &str, line0: u32, col0: u32) -> Json {
        let Some(path) = file_uri_to_path(uri) else {
            return Json::Null;
        };
        let (src, line_idx) = self.text_and_index_for(&path);
        let byte_off = line_idx.lsp_to_byte_offset(&src, line0, col0);
        let Some((unit, sid)) = self.unit_and_source_for(&path) else {
            return Json::Null;
        };
        let Some((occ, md)) = unit.ide.hover_at(sid, byte_off) else {
            return Json::Null;
        };
        let (start, end) = line_idx.span_to_lsp_range(&src, occ.span, true);
        Json::obj(vec![
            (
                "contents",
                Json::obj(vec![
                    ("kind", Json::Str("markdown".into())),
                    ("value", Json::Str(md.to_string())),
                ]),
            ),
            ("range", make_lsp_range(start, end)),
        ])
    }

    pub fn handle_definition(&mut self, uri: &str, line0: u32, col0: u32) -> Json {
        let Some(path) = file_uri_to_path(uri) else {
            return Json::Null;
        };
        let (src, line_idx) = self.text_and_index_for(&path);
        let byte_off = line_idx.lsp_to_byte_offset(&src, line0, col0);
        let Some((unit, sid)) = self.unit_and_source_for(&path) else {
            return Json::Null;
        };
        let Some(def_span) = unit.ide.definition_at(sid, byte_off) else {
            return Json::Null;
        };
        let Some(target_path) = source_id_to_path(&unit.hir, def_span.source, &path) else {
            return Json::Null;
        };
        span_to_location(self, &target_path, def_span)
    }

    pub fn handle_references(
        &mut self,
        uri: &str,
        line0: u32,
        col0: u32,
        include_decl: bool,
    ) -> Json {
        let Some(path) = file_uri_to_path(uri) else {
            return Json::Arr(Vec::new());
        };
        let (src, line_idx) = self.text_and_index_for(&path);
        let byte_off = line_idx.lsp_to_byte_offset(&src, line0, col0);
        let Some((unit, sid)) = self.unit_and_source_for(&path) else {
            return Json::Arr(Vec::new());
        };
        let spans = unit.ide.references_at(sid, byte_off, include_decl);
        let targets: Vec<(PathBuf, Span)> = spans
            .into_iter()
            .filter_map(|sp| source_id_to_path(&unit.hir, sp.source, &path).map(|p| (p, sp)))
            .collect();
        let locs: Vec<Json> = targets
            .into_iter()
            .map(|(tp, sp)| span_to_location(self, &tp, sp))
            .collect();
        Json::Arr(locs)
    }

    pub fn handle_document_symbol(&mut self, uri: &str) -> Json {
        let Some(path) = file_uri_to_path(uri) else {
            return Json::Arr(Vec::new());
        };
        let (src, line_idx) = self.text_and_index_for(&path);
        let Some((unit, sid)) = self.unit_and_source_for(&path) else {
            return Json::Arr(Vec::new());
        };
        let syms: Vec<Json> = unit
            .ide
            .doc_symbols_for(sid)
            .into_iter()
            .map(|s| doc_symbol_to_json(s, &src, &line_idx))
            .collect();
        Json::Arr(syms)
    }

    pub fn handle_completion(&mut self, uri: &str, line0: u32, col0: u32) -> Json {
        let Some(path) = file_uri_to_path(uri) else {
            return Json::Arr(Vec::new());
        };
        let (src, line_idx) = self.text_and_index_for(&path);
        let byte_off = line_idx.lsp_to_byte_offset(&src, line0, col0);
        let (qualified_prefix, after_dot) = detect_completion_trigger(&src, byte_off as usize);
        let Some((unit, sid)) = self.unit_and_source_for(&path) else {
            return Json::Arr(Vec::new());
        };
        let items = unit.ide.completions_at(
            &unit.hir,
            sid,
            byte_off,
            qualified_prefix.as_deref(),
            after_dot,
        );
        Json::Arr(items.iter().map(completion_item_to_json).collect())
    }

    pub fn handle_formatting(&self, uri: &str) -> Json {
        let Some(path) = file_uri_to_path(uri) else {
            return Json::Arr(Vec::new());
        };
        let is_hb = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".hb"));
        if !is_hb {
            return Json::Arr(Vec::new());
        }
        let (src, line_idx) = self.text_and_index_for(&path);
        let Ok(formatted) = hibana_syntax::format_source(&src) else {
            return Json::Arr(Vec::new());
        };
        if formatted == src {
            return Json::Arr(Vec::new());
        }
        let end_pos = line_idx.byte_offset_to_lsp(&src, src.len() as u32);
        Json::Arr(vec![Json::obj(vec![
            ("range", make_lsp_range((0, 0), end_pos)),
            ("newText", Json::Str(formatted)),
        ])])
    }

    pub fn handle_semantic_tokens(&self, uri: &str) -> Json {
        let Some(path) = file_uri_to_path(uri) else {
            return Json::obj(vec![("data", Json::Arr(Vec::new()))]);
        };
        let is_sql = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".sql"));
        let (src, line_idx) = self.text_and_index_for(&path);
        let raw = encode_semantic_tokens(&src, &line_idx, is_sql);
        Json::obj(vec![(
            "data",
            Json::Arr(raw.into_iter().map(|n| Json::Int(n as i64)).collect()),
        )])
    }
}

fn same_stem_pair(a: &Path, b: &Path) -> bool {
    if a.parent() != b.parent() {
        return false;
    }
    let strip = |p: &Path| -> Option<String> {
        let n = p.file_name()?.to_str()?;
        n.strip_suffix(".spec.hb")
            .or_else(|| n.strip_suffix(".hb"))
            .or_else(|| n.strip_suffix(".sql"))
            .map(str::to_string)
    };
    matches!((strip(a), strip(b)), (Some(sa), Some(sb)) if sa == sb)
}

fn find_source_id_in_hir(hir: &HirProgram, target: &Path) -> Option<SourceId> {
    hir.sources
        .iter()
        .find(|sf| sf.path.as_deref() == Some(target))
        .map(|sf| sf.id)
}

fn source_id_to_path(hir: &HirProgram, sid: SourceId, fallback: &Path) -> Option<PathBuf> {
    let sf = hir.sources.iter().find(|s| s.id == sid)?;
    if let Some(p) = &sf.path {
        return Some(p.clone());
    }
    if sid.0 == 0 {
        return Some(fallback.to_path_buf());
    }
    None
}

fn span_to_location(ws: &WorkspaceState, target_path: &Path, span: Span) -> Json {
    let (src, line_idx) = ws.text_and_index_for(target_path);
    let (start, end) = line_idx.span_to_lsp_range(&src, span, true);
    let uri = ws
        .open_docs
        .get(target_path)
        .map(|d| d.uri.clone())
        .unwrap_or_else(|| path_to_file_uri(target_path));
    Json::obj(vec![
        ("uri", Json::Str(uri)),
        ("range", make_lsp_range(start, end)),
    ])
}

fn detect_completion_trigger(src: &str, byte_off: usize) -> (Option<String>, bool) {
    let prefix = &src[..byte_off.min(src.len())];
    let line = prefix.rsplit('\n').next().unwrap_or(prefix);
    let trimmed_ident = line.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
    if let Some(before_colons) = trimmed_ident.strip_suffix("::") {
        let ident: String = before_colons
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if !ident.is_empty() {
            return (Some(ident), false);
        }
    }
    if trimmed_ident.ends_with('.') {
        return (None, true);
    }
    (None, false)
}

fn empty_hir_placeholder(root: &Path) -> HirProgram {
    let mut hir = hibana_hir::load_and_lower("", None).expect("empty HIR");
    if let Some(first) = hir.sources.first_mut() {
        first.path = Some(root.to_path_buf());
    }
    hir
}

fn make_lsp_pos(p: (u32, u32)) -> Json {
    Json::obj(vec![
        ("line", Json::Int(p.0 as i64)),
        ("character", Json::Int(p.1 as i64)),
    ])
}

fn make_lsp_range(start: (u32, u32), end: (u32, u32)) -> Json {
    Json::obj(vec![
        ("start", make_lsp_pos(start)),
        ("end", make_lsp_pos(end)),
    ])
}

fn make_lsp_diagnostic(start: (u32, u32), end: (u32, u32), msg: &str) -> Json {
    Json::obj(vec![
        ("range", make_lsp_range(start, end)),
        ("severity", Json::Int(1)),
        ("source", Json::Str("hibana".into())),
        ("message", Json::Str(msg.to_string())),
    ])
}

fn make_publish_diagnostics_notif(uri: &str, diags: &[Json]) -> Json {
    Json::obj(vec![
        ("jsonrpc", Json::Str("2.0".into())),
        (
            "method",
            Json::Str("textDocument/publishDiagnostics".into()),
        ),
        (
            "params",
            Json::obj(vec![
                ("uri", Json::Str(uri.to_string())),
                ("diagnostics", Json::Arr(diags.to_vec())),
            ]),
        ),
    ])
}

fn doc_symbol_to_json(sym: &IdeDocSymbol, src: &str, line_idx: &LineIndex) -> Json {
    let (start, end) = line_idx.span_to_lsp_range(src, sym.span, true);
    let range = make_lsp_range(start, end);
    let children: Vec<Json> = sym
        .children
        .iter()
        .map(|c| doc_symbol_to_json(c, src, line_idx))
        .collect();
    Json::obj(vec![
        ("name", Json::Str(sym.name.clone())),
        ("detail", Json::Str(sym.detail.clone())),
        ("kind", Json::Int(lsp_symbol_kind(sym.kind))),
        ("range", range.clone()),
        ("selectionRange", range),
        ("children", Json::Arr(children)),
    ])
}

fn completion_item_to_json(item: &IdeCompletionItem) -> Json {
    let mut fields = vec![
        ("label", Json::Str(item.label.clone())),
        ("kind", Json::Int(lsp_completion_kind(item.kind))),
        ("detail", Json::Str(item.detail.clone())),
    ];
    if let Some(doc) = &item.documentation {
        fields.push((
            "documentation",
            Json::obj(vec![
                ("kind", Json::Str("markdown".into())),
                ("value", Json::Str(doc.clone())),
            ]),
        ));
    }
    Json::obj(fields)
}

fn lsp_symbol_kind(k: IdeSymbolKind) -> i64 {
    match k {
        IdeSymbolKind::Module => 2,
        IdeSymbolKind::Method => 6,
        IdeSymbolKind::Field => 8,
        IdeSymbolKind::Enum => 10,
        IdeSymbolKind::Trait | IdeSymbolKind::Capability => 11,
        IdeSymbolKind::Function
        | IdeSymbolKind::Verify
        | IdeSymbolKind::Test
        | IdeSymbolKind::Macro => 12,
        IdeSymbolKind::Variable | IdeSymbolKind::Parameter => 13,
        IdeSymbolKind::Syntax => 14,
        IdeSymbolKind::Variant => 22,
        IdeSymbolKind::Struct => 23,
        IdeSymbolKind::TypeAlias => 26,
    }
}

fn lsp_completion_kind(k: IdeSymbolKind) -> i64 {
    match k {
        IdeSymbolKind::Method => 2,
        IdeSymbolKind::Function | IdeSymbolKind::Verify | IdeSymbolKind::Test => 3,
        IdeSymbolKind::Field => 5,
        IdeSymbolKind::Variable | IdeSymbolKind::Parameter => 6,
        IdeSymbolKind::Trait | IdeSymbolKind::Capability => 8,
        IdeSymbolKind::Module => 9,
        IdeSymbolKind::Enum => 13,
        IdeSymbolKind::Macro | IdeSymbolKind::Syntax => 15,
        IdeSymbolKind::Variant => 20,
        IdeSymbolKind::Struct | IdeSymbolKind::TypeAlias => 22,
    }
}
