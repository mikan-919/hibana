//! マルチモジュール `use` グラフ・`.spec.hb` 自動ペアリング・2パス衛生マクロ展開・`SourceId` / `ModuleId` 管理。

use crate::stdlib::{STD_BUILD_SOURCE, STD_ENV_SOURCE, STD_FS_SOURCE, STD_MATH_SOURCE, STD_SOURCE};
use crate::stdlib_collections::STD_COLLECTIONS_SOURCE;
use crate::stdlib_crypto::STD_CRYPTO_SOURCE;
use crate::stdlib_http::STD_HTTP_SOURCE;
use crate::stdlib_sql::STD_SQL_SOURCE;
use crate::stdlib_url::STD_URL_SOURCE;
use crate::{ENTRY_MODULE, HirProgram, ModuleId};
use hibana_span::{Error, R, SourceFile, SourceId, Span};
use hibana_syntax::lexer::{Token, lex_text_apostrophes, lex_with_origin};
use hibana_syntax::macro_pat::{MacroGrammar, MacroUseEntry};
use hibana_syntax::parser::{MacroEnv, parse_tokens_with_macros, scan_module_header};
use hibana_syntax::{Item, Program, UseDecl, UseSelection};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) struct LoadedModule {
    pub id: ModuleId,
    pub display_prefix: String,
    pub is_builtin_lib: bool,
    pub is_spec_only: bool,
    pub companion_of: Option<ModuleId>,
    pub ast: Program,
}

struct StagedModule {
    id: ModuleId,
    source_id: SourceId,
    display_prefix: String,
    is_builtin_lib: bool,
    is_spec_only: bool,
    companion_of: Option<ModuleId>,
    text: String,
    tokens: Vec<Token>,
    alt_tokens: Option<Vec<Token>>,
    header_uses: Vec<UseDecl>,
    header_macros: Vec<Item>,
    preparsed_ast: Option<Program>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum ModuleKey {
    Entry,
    Std,
    StdMath,
    StdBuild,
    StdFs,
    StdEnv,
    StdCollections,
    StdCrypto,
    StdUrl,
    StdHttp,
    StdSql,
    File(PathBuf),
}

pub fn load_and_lower_ast(entry_ast: &Program, base_dir: Option<&Path>) -> R<HirProgram> {
    let mut loader = ModuleLoader::new(base_dir);
    loader.register_entry_ast(entry_ast.clone())?;
    loader.load_builtins()?;
    loader.discover_from(ENTRY_MODULE, base_dir.map(Path::to_path_buf))?;
    let (sources, modules, std_mod_id, std_collections_mod_id, resolved_uses) =
        loader.expand_all()?;
    crate::lower::lower_modules(
        sources,
        modules,
        std_mod_id,
        std_collections_mod_id,
        resolved_uses,
    )
}

pub fn load_and_lower_str(entry_src: &str, base_dir: Option<&Path>) -> R<HirProgram> {
    let mut loader = ModuleLoader::new(base_dir);
    loader.register_entry_src(entry_src, false, false, String::new())?;
    loader.load_builtins()?;
    loader.discover_from(ENTRY_MODULE, base_dir.map(Path::to_path_buf))?;
    let (sources, modules, std_mod_id, std_collections_mod_id, resolved_uses) =
        loader.expand_all()?;
    crate::lower::lower_modules(
        sources,
        modules,
        std_mod_id,
        std_collections_mod_id,
        resolved_uses,
    )
}

pub fn load_and_lower_path(entry_path: &Path, entry_src: &str) -> R<HirProgram> {
    let base_dir = entry_path.parent();
    let canonical_opt = fs::canonicalize(entry_path).ok();
    let file_name = entry_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();

    if let Some(stem) = file_name.strip_suffix(".spec.hb") {
        // `.spec.hb` が直接指定された場合、同ディレクトリに `<stem>.hb` が存在すればそちらを ENTRY_MODULE (非 spec) とし、
        // 指定された `.spec.hb` をコンパニオン仕様モジュールとして対にする。無ければ単体仕様モジュールとして検証する。
        let impl_candidate = base_dir
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{stem}.hb"));
        if let Ok(impl_canon) = fs::canonicalize(&impl_candidate)
            && let Ok(impl_src) = fs::read_to_string(&impl_canon)
        {
            let mut loader = ModuleLoader::new(impl_canon.parent());
            let impl_fname = impl_canon
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            loader.register_entry_src(&impl_src, false, false, impl_fname)?;
            loader
                .by_key
                .insert(ModuleKey::File(impl_canon.clone()), ENTRY_MODULE);
            loader.load_builtins()?;
            loader.discover_from(ENTRY_MODULE, impl_canon.parent().map(Path::to_path_buf))?;
            loader.register_companion_spec_from_text(
                ENTRY_MODULE,
                stem,
                &file_name,
                canonical_opt,
                entry_src,
                base_dir,
            )?;
            let (sources, modules, std_mod_id, std_collections_mod_id, resolved_uses) =
                loader.expand_all()?;
            return crate::lower::lower_modules(
                sources,
                modules,
                std_mod_id,
                std_collections_mod_id,
                resolved_uses,
            );
        }

        let mut loader = ModuleLoader::new(base_dir);
        loader.register_entry_src(entry_src, false, true, file_name)?;
        if let Some(c) = canonical_opt {
            loader.by_key.insert(ModuleKey::File(c), ENTRY_MODULE);
        }
        loader.load_builtins()?;
        loader.discover_from(ENTRY_MODULE, base_dir.map(Path::to_path_buf))?;
        let (sources, modules, std_mod_id, std_collections_mod_id, resolved_uses) =
            loader.expand_all()?;
        return crate::lower::lower_modules(
            sources,
            modules,
            std_mod_id,
            std_collections_mod_id,
            resolved_uses,
        );
    }

    let mut loader = ModuleLoader::new(base_dir);
    loader.register_entry_src(entry_src, false, false, String::new())?;
    if let Some(c) = &canonical_opt {
        loader
            .by_key
            .insert(ModuleKey::File(c.clone()), ENTRY_MODULE);
    }
    loader.load_builtins()?;
    loader.discover_from(ENTRY_MODULE, base_dir.map(Path::to_path_buf))?;
    if let Some(stem) = file_name.strip_suffix(".hb") {
        let dir = canonical_opt
            .as_deref()
            .and_then(Path::parent)
            .or(base_dir)
            .unwrap_or_else(|| Path::new("."));
        loader.try_attach_companion_spec(ENTRY_MODULE, stem, dir)?;
    }
    let (sources, modules, std_mod_id, std_collections_mod_id, resolved_uses) =
        loader.expand_all()?;
    crate::lower::lower_modules(
        sources,
        modules,
        std_mod_id,
        std_collections_mod_id,
        resolved_uses,
    )
}

pub fn load_and_lower_builtin_runtime_str(entry_src: &str) -> R<HirProgram> {
    let mut loader = ModuleLoader::new(None);
    loader.register_entry_src(entry_src, true, false, String::new())?;
    loader.load_builtins()?;
    loader.discover_from(ENTRY_MODULE, None)?;
    let (sources, modules, std_mod_id, std_collections_mod_id, resolved_uses) =
        loader.expand_all()?;
    crate::lower::lower_modules(
        sources,
        modules,
        std_mod_id,
        std_collections_mod_id,
        resolved_uses,
    )
}

struct ModuleLoader {
    root_dir: Option<PathBuf>,
    sources: Vec<SourceFile>,
    staged: Vec<StagedModule>,
    by_key: HashMap<ModuleKey, ModuleId>,
    std_mod_id: ModuleId,
    std_math_mod_id: ModuleId,
    std_build_mod_id: ModuleId,
    std_fs_mod_id: ModuleId,
    std_env_mod_id: ModuleId,
    std_collections_mod_id: ModuleId,
    resolved_uses: HashMap<(ModuleId, usize), ModuleId>,
}

type ScannedHeader = (Vec<Token>, Option<Vec<Token>>, Vec<UseDecl>, Vec<Item>);

impl ModuleLoader {
    fn new(base_dir: Option<&Path>) -> Self {
        Self {
            root_dir: base_dir.map(Path::to_path_buf),
            sources: Vec::new(),
            staged: Vec::new(),
            by_key: HashMap::new(),
            std_mod_id: ModuleId(1),
            std_math_mod_id: ModuleId(2),
            std_build_mod_id: ModuleId(3),
            std_fs_mod_id: ModuleId(4),
            std_env_mod_id: ModuleId(5),
            std_collections_mod_id: ModuleId(6),
            resolved_uses: HashMap::new(),
        }
    }

    fn lex_and_scan(&self, text: &str, sid: SourceId, mid: ModuleId) -> R<ScannedHeader> {
        let alt = lex_text_apostrophes(text, sid, mid.0);
        let strict_res = lex_with_origin(text, sid, mid.0);
        let tokens = match strict_res {
            Ok(ts) => ts,
            Err(e) => {
                if let Some(alt_ts) = &alt {
                    alt_ts.clone()
                } else {
                    return Err(e.with_sources(&self.sources));
                }
            }
        };
        let (uses, items) =
            scan_module_header(&tokens).map_err(|e| e.with_sources(&self.sources))?;
        Ok((tokens, alt, uses, items))
    }

    fn register_entry_src(
        &mut self,
        src: &str,
        is_builtin_lib: bool,
        is_spec_only: bool,
        source_name: String,
    ) -> R<()> {
        let sid = SourceId(0);
        let mid = ENTRY_MODULE;
        self.sources.push(SourceFile {
            id: sid,
            name: source_name,
        });
        let (tokens, alt_tokens, header_uses, header_macros) = self.lex_and_scan(src, sid, mid)?;
        self.staged.push(StagedModule {
            id: mid,
            source_id: sid,
            display_prefix: String::new(),
            is_builtin_lib,
            is_spec_only,
            companion_of: None,
            text: src.to_string(),
            tokens,
            alt_tokens,
            header_uses,
            header_macros,
            preparsed_ast: None,
        });
        self.by_key.insert(ModuleKey::Entry, mid);
        Ok(())
    }

    fn register_entry_ast(&mut self, ast: Program) -> R<()> {
        let sid = SourceId(0);
        let mid = ENTRY_MODULE;
        self.sources.push(SourceFile {
            id: sid,
            name: String::new(),
        });
        let header_uses = ast.uses.clone();
        let header_macros = ast
            .items
            .iter()
            .filter(|it| matches!(it, Item::Syntax(_) | Item::Macro(_)))
            .cloned()
            .collect();
        self.staged.push(StagedModule {
            id: mid,
            source_id: sid,
            display_prefix: String::new(),
            is_builtin_lib: false,
            is_spec_only: false,
            companion_of: None,
            text: String::new(),
            tokens: Vec::new(),
            alt_tokens: None,
            header_uses,
            header_macros,
            preparsed_ast: Some(ast),
        });
        self.by_key.insert(ModuleKey::Entry, mid);
        Ok(())
    }

    fn load_builtins(&mut self) -> R<()> {
        self.std_mod_id = self.push_builtin("std.hb", "std", STD_SOURCE, ModuleKey::Std)?;
        self.std_math_mod_id =
            self.push_builtin("std/math.hb", "math", STD_MATH_SOURCE, ModuleKey::StdMath)?;
        self.std_build_mod_id = self.push_builtin(
            "std/build.hb",
            "build",
            STD_BUILD_SOURCE,
            ModuleKey::StdBuild,
        )?;
        self.std_fs_mod_id =
            self.push_builtin("std/fs.hb", "fs", STD_FS_SOURCE, ModuleKey::StdFs)?;
        self.std_env_mod_id =
            self.push_builtin("std/env.hb", "env", STD_ENV_SOURCE, ModuleKey::StdEnv)?;
        self.std_collections_mod_id = self.push_builtin(
            "std/collections.hb",
            "collections",
            STD_COLLECTIONS_SOURCE,
            ModuleKey::StdCollections,
        )?;
        self.discover_from(self.std_build_mod_id, None)?;
        self.discover_from(self.std_fs_mod_id, None)?;
        self.discover_from(self.std_env_mod_id, None)?;
        self.discover_from(self.std_collections_mod_id, None)?;
        Ok(())
    }

    fn push_builtin(
        &mut self,
        file_name: &str,
        prefix: &str,
        src: &str,
        key: ModuleKey,
    ) -> R<ModuleId> {
        let sid = SourceId(self.sources.len() as u32);
        let mid = ModuleId(self.staged.len() as u32);
        self.sources.push(SourceFile {
            id: sid,
            name: file_name.into(),
        });
        let (tokens, alt_tokens, header_uses, header_macros) = self
            .lex_and_scan(src, sid, mid)
            .map_err(|e| Error::new(format!("内蔵 {file_name} 解析エラー: {}", e.msg)))?;
        self.staged.push(StagedModule {
            id: mid,
            source_id: sid,
            display_prefix: prefix.into(),
            is_builtin_lib: true,
            is_spec_only: false,
            companion_of: None,
            text: src.to_string(),
            tokens,
            alt_tokens,
            header_uses,
            header_macros,
            preparsed_ast: None,
        });
        self.by_key.insert(key, mid);
        Ok(mid)
    }

    fn try_attach_companion_spec(
        &mut self,
        impl_mod_id: ModuleId,
        stem: &str,
        dir: &Path,
    ) -> R<()> {
        if stem.ends_with(".spec") {
            return Ok(());
        }
        let spec_file_name = format!("{stem}.spec.hb");
        let spec_path = dir.join(&spec_file_name);
        let Ok(canonical) = fs::canonicalize(&spec_path) else {
            return Ok(());
        };
        if self
            .by_key
            .contains_key(&ModuleKey::File(canonical.clone()))
        {
            return Ok(());
        }
        let text = fs::read_to_string(&canonical).map_err(|e| {
            Error::new(format!(
                "仕様ファイルを読めません ({}): {e}",
                canonical.display()
            ))
        })?;
        self.register_companion_spec_from_text(
            impl_mod_id,
            stem,
            &spec_file_name,
            Some(canonical.clone()),
            &text,
            canonical.parent(),
        )
    }

    fn register_companion_spec_from_text(
        &mut self,
        impl_mod_id: ModuleId,
        stem: &str,
        display_file: &str,
        canonical: Option<PathBuf>,
        text: &str,
        parent_dir: Option<&Path>,
    ) -> R<()> {
        let sid = SourceId(self.sources.len() as u32);
        let mid = ModuleId(self.staged.len() as u32);
        self.sources.push(SourceFile {
            id: sid,
            name: display_file.to_string(),
        });
        let (tokens, alt_tokens, header_uses, header_macros) = self.lex_and_scan(text, sid, mid)?;
        self.staged.push(StagedModule {
            id: mid,
            source_id: sid,
            display_prefix: format!("{stem}$spec"),
            is_builtin_lib: false,
            is_spec_only: true,
            companion_of: Some(impl_mod_id),
            text: text.to_string(),
            tokens,
            alt_tokens,
            header_uses,
            header_macros,
            preparsed_ast: None,
        });
        if let Some(c) = canonical {
            self.by_key.insert(ModuleKey::File(c), mid);
        }
        self.discover_from(mid, parent_dir.map(Path::to_path_buf))?;
        Ok(())
    }

    fn discover_from(&mut self, mod_id: ModuleId, cur_dir: Option<PathBuf>) -> R<()> {
        let uses = self.staged[mod_id.0 as usize].header_uses.clone();
        let caller_is_spec = self.staged[mod_id.0 as usize].is_spec_only;
        for (u_idx, u) in uses.iter().enumerate() {
            let (target_id, target_dir, target_stem) =
                self.resolve_use_target(&u.path, cur_dir.as_deref(), caller_is_spec, u.span)?;
            self.resolved_uses.insert((mod_id, u_idx), target_id);
            if let Some(dir) = target_dir {
                self.discover_from(target_id, Some(dir.clone()))?;
                if let Some(stem) = target_stem {
                    self.try_attach_companion_spec(target_id, &stem, &dir)?;
                }
            }
        }
        Ok(())
    }

    fn resolve_use_target(
        &mut self,
        path: &[String],
        cur_dir: Option<&Path>,
        caller_is_spec: bool,
        span: Span,
    ) -> R<(ModuleId, Option<PathBuf>, Option<String>)> {
        // 通常の `.hb` 側から `.spec.hb` を `use` することを禁止（仕様専用コードの本番混入防止）
        if !caller_is_spec
            && path
                .last()
                .is_some_and(|seg| seg.ends_with(".spec") || seg == "spec" && path.len() >= 2)
        {
            // `foo.spec` のようなパスセグメント指定を明示検査（下のファイル名検査でも二重防御）
        }
        if path.last().is_some_and(|s| s.ends_with(".spec")) && !caller_is_spec {
            return Err(Error::new(
                "通常の .hb モジュールから .spec.hb 仕様ファイルを use することはできません",
            )
            .at(span)
            .with_sources(&self.sources));
        }

        // 組み込みの `std` 系モジュールはローカルの同名ファイルより優先する
        if path.len() == 1 && path[0] == "std" {
            return Ok((self.std_mod_id, None, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "math" {
            return Ok((self.std_math_mod_id, None, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "build" {
            return Ok((self.std_build_mod_id, None, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "fs" {
            return Ok((self.std_fs_mod_id, None, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "env" {
            return Ok((self.std_env_mod_id, None, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "collections" {
            return Ok((self.std_collections_mod_id, None, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "crypto" {
            if let Some(&mid) = self.by_key.get(&ModuleKey::StdCrypto) {
                return Ok((mid, None, None));
            }
            let mid = self.push_builtin(
                "std/crypto.hb",
                "crypto",
                STD_CRYPTO_SOURCE,
                ModuleKey::StdCrypto,
            )?;
            self.discover_from(mid, None)?;
            return Ok((mid, None, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "url" {
            if let Some(&mid) = self.by_key.get(&ModuleKey::StdUrl) {
                return Ok((mid, None, None));
            }
            let mid = self.push_builtin("std/url.hb", "url", STD_URL_SOURCE, ModuleKey::StdUrl)?;
            self.discover_from(mid, None)?;
            return Ok((mid, None, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "http" {
            if let Some(&mid) = self.by_key.get(&ModuleKey::StdHttp) {
                return Ok((mid, None, None));
            }
            let mid =
                self.push_builtin("std/http.hb", "http", STD_HTTP_SOURCE, ModuleKey::StdHttp)?;
            self.discover_from(mid, None)?;
            return Ok((mid, None, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "sql" {
            if let Some(&mid) = self.by_key.get(&ModuleKey::StdSql) {
                return Ok((mid, None, None));
            }
            let mid = self.push_builtin("std/sql.hb", "sql", STD_SQL_SOURCE, ModuleKey::StdSql)?;
            self.discover_from(mid, None)?;
            return Ok((mid, None, None));
        }

        let Some(base) = cur_dir.or(self.root_dir.as_deref()) else {
            return Err(Error::new(format!(
                "モジュール {} を読み込む基準ディレクトリが指定されていません",
                path.join("::")
            ))
            .at(span)
            .with_sources(&self.sources));
        };
        let mut file_path = base.to_path_buf();
        for seg in path {
            file_path.push(seg);
        }
        let last_seg = path.last().cloned().unwrap_or_default();
        let target_ext_file = format!("{last_seg}.hb");
        file_path.set_file_name(&target_ext_file);

        // `use foo::spec` の場合、もし実体が `foo.spec.hb` であれば誤解決しない（ここは `foo/spec.hb`）。
        // ただし `file_path` のファイル名自体が `.spec.hb` で終わる場合は通常モジュールからの `use` を拒否する。
        if target_ext_file.ends_with(".spec.hb") && !caller_is_spec {
            return Err(Error::new(
                "通常の .hb モジュールから .spec.hb 仕様ファイルを use することはできません",
            )
            .at(span)
            .with_sources(&self.sources));
        }

        // `use foo::spec` と書いたときに `foo.spec.hb` が同ディレクトリにあるケースも明示エラー案内
        if !caller_is_spec && path.len() >= 2 && last_seg == "spec" && !file_path.exists() {
            let mut dot_spec = base.to_path_buf();
            for seg in &path[..path.len() - 1] {
                dot_spec.push(seg);
            }
            let stem_name = path[path.len() - 2].clone();
            dot_spec.set_file_name(format!("{stem_name}.spec.hb"));
            if dot_spec.exists() {
                return Err(Error::new(
                    "通常の .hb モジュールから .spec.hb 仕様ファイルを use することはできません",
                )
                .at(span)
                .with_sources(&self.sources));
            }
        }

        let canonical = fs::canonicalize(&file_path).map_err(|_| {
            Error::new(format!("モジュールが見つかりません: {}", path.join("::")))
                .at(span)
                .with_sources(&self.sources)
        })?;
        let canonical_fname = canonical.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let target_is_spec = canonical_fname.ends_with(".spec.hb");
        if target_is_spec && !caller_is_spec {
            return Err(Error::new(
                "通常の .hb モジュールから .spec.hb 仕様ファイルを use することはできません",
            )
            .at(span)
            .with_sources(&self.sources));
        }

        let key = ModuleKey::File(canonical.clone());
        if let Some(&existing) = self.by_key.get(&key) {
            if self.staged[existing.0 as usize].is_spec_only && !caller_is_spec {
                return Err(Error::new(
                    "通常の .hb モジュールから .spec.hb 仕様ファイルを use することはできません",
                )
                .at(span)
                .with_sources(&self.sources));
            }
            return Ok((existing, None, None));
        }

        let short_name = path.last().cloned().unwrap_or_default();
        if self
            .staged
            .iter()
            .any(|m| !m.is_builtin_lib && !m.is_spec_only && m.display_prefix == short_name)
        {
            return Err(Error::new(format!(
                "モジュール名 {short_name} が別のファイルと重複しています"
            ))
            .at(span)
            .with_sources(&self.sources));
        }

        let text = fs::read_to_string(&canonical).map_err(|e| {
            Error::new(format!("モジュールを読めません ({}): {e}", path.join("::")))
                .at(span)
                .with_sources(&self.sources)
        })?;
        let sid = SourceId(self.sources.len() as u32);
        let mid = ModuleId(self.staged.len() as u32);
        let display_file = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&short_name)
            .to_string();
        self.sources.push(SourceFile {
            id: sid,
            name: display_file,
        });
        let (tokens, alt_tokens, header_uses, header_macros) =
            self.lex_and_scan(&text, sid, mid)?;
        self.staged.push(StagedModule {
            id: mid,
            source_id: sid,
            display_prefix: short_name.clone(),
            is_builtin_lib: false,
            is_spec_only: target_is_spec,
            companion_of: None,
            text,
            tokens,
            alt_tokens,
            header_uses,
            header_macros,
            preparsed_ast: None,
        });
        self.by_key.insert(key, mid);
        let parent_dir = canonical.parent().map(Path::to_path_buf);
        let companion_stem = (!target_is_spec).then_some(short_name);
        Ok((mid, parent_dir, companion_stem))
    }

    fn expand_all(mut self) -> R<LoadedBundle> {
        let mut grammar = MacroGrammar::default();
        for sm in &self.staged {
            grammar
                .module_prefixes
                .insert(sm.id.0, sm.display_prefix.clone());
            let mut entries = Vec::new();
            if let Some(comp_id) = sm.companion_of {
                let target_prefix = self.staged[comp_id.0 as usize].display_prefix.clone();
                entries.push(MacroUseEntry {
                    target_mod: comp_id.0,
                    target_prefix,
                    selection: Some(UseSelection::All),
                    is_explicit: false,
                });
            }
            for (u_idx, u) in sm.header_uses.iter().enumerate() {
                if let Some(&target_id) = self.resolved_uses.get(&(sm.id, u_idx)) {
                    let target_prefix = self.staged[target_id.0 as usize].display_prefix.clone();
                    entries.push(MacroUseEntry {
                        target_mod: target_id.0,
                        target_prefix,
                        selection: u.selection.clone(),
                        is_explicit: true,
                    });
                }
            }
            grammar.module_uses.insert(sm.id.0, entries);
            for item in &sm.header_macros {
                match item {
                    Item::Syntax(sd) => {
                        grammar
                            .add_syntax(
                                sm.id.0,
                                &sm.display_prefix,
                                &sd.name,
                                &sd.pattern_tokens,
                                sd.span,
                            )
                            .map_err(|e| e.with_sources(&self.sources))?;
                    }
                    Item::Macro(md) => {
                        grammar
                            .add_macro(
                                sm.id.0,
                                &sm.display_prefix,
                                &md.name,
                                &md.pattern_tokens,
                                md.target,
                                &md.body_tokens,
                                md.span,
                            )
                            .map_err(|e| e.with_sources(&self.sources))?;
                    }
                    _ => {}
                }
            }
        }
        grammar
            .validate_all()
            .map_err(|e| e.with_sources(&self.sources))?;

        let source_texts: HashMap<SourceId, &str> = self
            .staged
            .iter()
            .map(|sm| (sm.source_id, sm.text.as_str()))
            .collect();

        let mut expanded_asts: Vec<Program> = Vec::with_capacity(self.staged.len());
        for sm in &self.staged {
            if let Some(pre) = &sm.preparsed_ast {
                expanded_asts.push(pre.clone());
                continue;
            }
            let env = MacroEnv {
                grammar: &grammar,
                sources: &source_texts,
                depth: 0,
                current_mod: sm.id.0,
            };
            let ast = match parse_tokens_with_macros(&sm.tokens, Some(&env)) {
                Ok(prog) => prog,
                Err(primary_err) => {
                    if let Some(alt_toks) = &sm.alt_tokens
                        && let Ok(prog) = parse_tokens_with_macros(alt_toks, Some(&env))
                    {
                        prog
                    } else {
                        return Err(primary_err.with_sources(&self.sources));
                    }
                }
            };
            expanded_asts.push(ast);
        }

        // `-> Decl` マクロが新たに `use` を生成した場合に備え、`ast.uses` との `resolved_uses` を再同期する
        let mut modules = Vec::with_capacity(self.staged.len());
        for (sm, ast) in self.staged.iter().zip(expanded_asts) {
            modules.push(LoadedModule {
                id: sm.id,
                display_prefix: sm.display_prefix.clone(),
                is_builtin_lib: sm.is_builtin_lib,
                is_spec_only: sm.is_spec_only,
                companion_of: sm.companion_of,
                ast,
            });
        }
        for module in &modules {
            let mid = module.id;
            let caller_is_spec = module.is_spec_only;
            let uses = module.ast.uses.clone();
            for (u_idx, u) in uses.iter().enumerate() {
                if !self.resolved_uses.contains_key(&(mid, u_idx)) {
                    let root_dir = self.root_dir.clone();
                    let (target_id, dir, stem) = self.resolve_use_target(
                        &u.path,
                        root_dir.as_deref(),
                        caller_is_spec,
                        u.span,
                    )?;
                    self.resolved_uses.insert((mid, u_idx), target_id);
                    if let Some(d) = dir {
                        self.discover_from(target_id, Some(d.clone()))?;
                        if let Some(st) = stem {
                            self.try_attach_companion_spec(target_id, &st, &d)?;
                        }
                    }
                }
            }
        }
        // 追加発見されたモジュールがあれば同様に展開
        while modules.len() < self.staged.len() {
            let idx = modules.len();
            let sm = &self.staged[idx];
            let source_texts: HashMap<SourceId, &str> = self
                .staged
                .iter()
                .map(|s| (s.source_id, s.text.as_str()))
                .collect();
            let env = MacroEnv {
                grammar: &grammar,
                sources: &source_texts,
                depth: 0,
                current_mod: sm.id.0,
            };
            let ast = parse_tokens_with_macros(&sm.tokens, Some(&env))
                .map_err(|e| e.with_sources(&self.sources))?;
            modules.push(LoadedModule {
                id: sm.id,
                display_prefix: sm.display_prefix.clone(),
                is_builtin_lib: sm.is_builtin_lib,
                is_spec_only: sm.is_spec_only,
                companion_of: sm.companion_of,
                ast,
            });
        }

        Ok((
            self.sources,
            modules,
            self.std_mod_id,
            self.std_collections_mod_id,
            self.resolved_uses,
        ))
    }
}

pub(crate) type LoadedBundle = (
    Vec<SourceFile>,
    Vec<LoadedModule>,
    ModuleId,
    ModuleId,
    HashMap<(ModuleId, usize), ModuleId>,
);
