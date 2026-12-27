//! マルチモジュール `use` グラフ・`.spec.hb` 自動ペアリング・2パス衛生マクロ展開・`SourceId` / `ModuleId` 管理。

use crate::stdlib::{STD_BUILD_SOURCE, STD_ENV_SOURCE, STD_FS_SOURCE, STD_MATH_SOURCE, STD_SOURCE};
use crate::stdlib_collections::STD_COLLECTIONS_SOURCE;
use crate::stdlib_crypto::STD_CRYPTO_SOURCE;
use crate::stdlib_http::STD_HTTP_SOURCE;
use crate::stdlib_sql::STD_SQL_SOURCE;
use crate::stdlib_url::STD_URL_SOURCE;
use crate::vfs::{FileOverlays, normalize_path, vfs_is_file, vfs_read_to_string, vfs_resolve_file};
use crate::{ENTRY_MODULE, HirProgram, ModuleId};
use hibana_span::{Error, R, SourceFile, SourceId, Span};
use hibana_syntax::lexer::{Token, lex_text_apostrophes, lex_with_origin};
use hibana_syntax::parser::scan_module_header;
use hibana_syntax::{Item, Program, UseDecl};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub(crate) struct LoadedModule {
    pub id: ModuleId,
    pub source_id: SourceId,
    pub display_prefix: String,
    pub is_builtin_lib: bool,
    pub is_spec_only: bool,
    pub is_sql_module: bool,
    pub companion_of: Option<ModuleId>,
    pub ast: Program,
}

pub(crate) struct StagedModule {
    pub(crate) id: ModuleId,
    pub(crate) source_id: SourceId,
    pub(crate) display_prefix: String,
    pub(crate) is_builtin_lib: bool,
    pub(crate) is_spec_only: bool,
    pub(crate) is_sql_module: bool,
    pub(crate) companion_of: Option<ModuleId>,
    pub(crate) text: String,
    pub(crate) tokens: Vec<Token>,
    pub(crate) alt_tokens: Option<Vec<Token>>,
    pub(crate) header_uses: Vec<UseDecl>,
    pub(crate) header_macros: Vec<Item>,
    pub(crate) preparsed_ast: Option<Program>,
}

impl StagedModule {
    fn from_preparsed(
        id: ModuleId,
        source_id: SourceId,
        display_prefix: String,
        is_sql_module: bool,
        ast: Program,
    ) -> Self {
        let header_uses = ast.uses.clone();
        let header_macros = ast
            .items
            .iter()
            .filter(|it| matches!(it, Item::Syntax(_) | Item::Macro(_)))
            .cloned()
            .collect();
        Self {
            id,
            source_id,
            display_prefix,
            is_builtin_lib: false,
            is_spec_only: false,
            is_sql_module,
            companion_of: None,
            text: String::new(),
            tokens: Vec::new(),
            alt_tokens: None,
            header_uses,
            header_macros,
            preparsed_ast: Some(ast),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum ModuleKey {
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
    let empty = FileOverlays::new();
    let mut loader = ModuleLoader::new(base_dir, empty);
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
    let empty = FileOverlays::new();
    let mut loader = ModuleLoader::new(base_dir, empty);
    loader.register_entry_src(entry_src, false, false, String::new(), None)?;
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
    let empty = FileOverlays::new();
    load_and_lower_path_with_overlays(entry_path, entry_src, &empty)
}

pub fn load_and_lower_path_with_overlays(
    entry_path: &Path,
    entry_src: &str,
    overlays: &FileOverlays,
) -> R<HirProgram> {
    let norm_entry = normalize_path(entry_path);
    let base_dir = norm_entry.parent().or_else(|| entry_path.parent());
    let canonical_opt = Some(norm_entry.clone());
    let file_name = entry_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();

    if let Some(stem) = file_name.strip_suffix(".spec.hb") {
        let dir = base_dir.unwrap_or_else(|| Path::new("."));
        let hb_cand = dir.join(format!("{stem}.hb"));
        let sql_cand = dir.join(format!("{stem}.sql"));
        let hb_is_file = vfs_is_file(&hb_cand, overlays);
        let sql_is_file = vfs_is_file(&sql_cand, overlays);
        if hb_is_file && sql_is_file {
            return Err(Error::new(format!(
                "モジュール '{stem}' に対して .hb と .sql の両方が存在します"
            )));
        }
        let impl_candidate = if hb_is_file { hb_cand } else { sql_cand };
        if let Some(impl_canon) = vfs_resolve_file(&impl_candidate, overlays)
            && let Ok(impl_src) = vfs_read_to_string(&impl_canon, overlays)
        {
            let mut loader = ModuleLoader::new(impl_canon.parent(), overlays.clone());
            let impl_fname = impl_canon
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            if impl_fname.ends_with(".sql") {
                loader.register_entry_sql(&impl_canon, &impl_src, impl_fname)?;
            } else {
                loader.register_entry_src(
                    &impl_src,
                    false,
                    false,
                    impl_fname,
                    Some(impl_canon.clone()),
                )?;
            }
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

        let mut loader = ModuleLoader::new(base_dir, overlays.clone());
        loader.register_entry_src(entry_src, false, true, file_name, canonical_opt.clone())?;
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

    let mut loader = ModuleLoader::new(base_dir, overlays.clone());
    if file_name.ends_with(".sql") {
        loader.register_entry_sql(&norm_entry, entry_src, file_name.clone())?;
    } else {
        loader.register_entry_src(
            entry_src,
            false,
            false,
            String::new(),
            canonical_opt.clone(),
        )?;
    }
    if let Some(c) = &canonical_opt {
        loader
            .by_key
            .insert(ModuleKey::File(c.clone()), ENTRY_MODULE);
    }
    loader.load_builtins()?;
    loader.discover_from(ENTRY_MODULE, base_dir.map(Path::to_path_buf))?;
    if let Some(stem) = file_name
        .strip_suffix(".hb")
        .or_else(|| file_name.strip_suffix(".sql"))
    {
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
    let mut loader = ModuleLoader::new(None, FileOverlays::new());
    loader.register_entry_src(entry_src, true, false, String::new(), None)?;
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

pub(crate) struct ModuleLoader {
    pub(crate) root_dir: Option<PathBuf>,
    pub(crate) overlays: FileOverlays,
    pub(crate) sources: Vec<SourceFile>,
    pub(crate) staged: Vec<StagedModule>,
    pub(crate) by_key: HashMap<ModuleKey, ModuleId>,
    pub(crate) std_mod_id: ModuleId,
    pub(crate) std_math_mod_id: ModuleId,
    pub(crate) std_build_mod_id: ModuleId,
    pub(crate) std_fs_mod_id: ModuleId,
    pub(crate) std_env_mod_id: ModuleId,
    pub(crate) std_collections_mod_id: ModuleId,
    pub(crate) resolved_uses: HashMap<(ModuleId, usize), ModuleId>,
}

type ScannedHeader = (Vec<Token>, Option<Vec<Token>>, Vec<UseDecl>, Vec<Item>);

impl ModuleLoader {
    fn new(base_dir: Option<&Path>, overlays: FileOverlays) -> Self {
        Self {
            root_dir: base_dir.map(Path::to_path_buf),
            overlays,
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
        source_path: Option<PathBuf>,
    ) -> R<()> {
        let sid = SourceId(0);
        let mid = ENTRY_MODULE;
        self.sources.push(SourceFile {
            id: sid,
            name: source_name,
            path: source_path,
        });
        let (tokens, alt_tokens, header_uses, header_macros) = self.lex_and_scan(src, sid, mid)?;
        self.staged.push(StagedModule {
            id: mid,
            source_id: sid,
            display_prefix: String::new(),
            is_builtin_lib,
            is_spec_only,
            is_sql_module: false,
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
        self.sources.push(SourceFile {
            id: sid,
            name: String::new(),
            path: None,
        });
        self.staged.push(StagedModule::from_preparsed(
            ENTRY_MODULE,
            sid,
            String::new(),
            false,
            ast,
        ));
        self.by_key.insert(ModuleKey::Entry, ENTRY_MODULE);
        Ok(())
    }

    fn register_entry_sql(&mut self, path: &Path, src: &str, source_name: String) -> R<()> {
        self.sources.push(SourceFile {
            id: SourceId(0),
            name: String::new(),
            path: None,
        });
        let sql_sid = SourceId(self.sources.len() as u32);
        self.sources.push(SourceFile {
            id: sql_sid,
            name: source_name,
            path: Some(normalize_path(path)),
        });
        let ast = crate::sql::compile_sql_module(
            path,
            src,
            ENTRY_MODULE,
            sql_sid,
            &mut self.sources,
            &self.overlays,
        )?;
        self.staged.push(StagedModule::from_preparsed(
            ENTRY_MODULE,
            sql_sid,
            String::new(),
            true,
            ast,
        ));
        self.by_key.insert(ModuleKey::Entry, ENTRY_MODULE);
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
            path: None,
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
            is_sql_module: false,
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

    pub(crate) fn try_attach_companion_spec(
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
        let Some(canonical) = vfs_resolve_file(&spec_path, &self.overlays) else {
            return Ok(());
        };
        if self
            .by_key
            .contains_key(&ModuleKey::File(canonical.clone()))
        {
            return Ok(());
        }
        let text = vfs_read_to_string(&canonical, &self.overlays).map_err(|e| {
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
            path: canonical.clone(),
        });
        let (tokens, alt_tokens, header_uses, header_macros) = self.lex_and_scan(text, sid, mid)?;
        self.staged.push(StagedModule {
            id: mid,
            source_id: sid,
            display_prefix: format!("{stem}$spec"),
            is_builtin_lib: false,
            is_spec_only: true,
            is_sql_module: false,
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

    pub(crate) fn discover_from(&mut self, mod_id: ModuleId, cur_dir: Option<PathBuf>) -> R<()> {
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

    pub(crate) fn resolve_use_target(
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
        let mut sql_file_path = file_path.clone();
        sql_file_path.set_file_name(format!("{last_seg}.sql"));

        if target_ext_file.ends_with(".spec.hb") && !caller_is_spec {
            return Err(Error::new(
                "通常の .hb モジュールから .spec.hb 仕様ファイルを use することはできません",
            )
            .at(span)
            .with_sources(&self.sources));
        }

        if !caller_is_spec
            && path.len() >= 2
            && last_seg == "spec"
            && !vfs_is_file(&file_path, &self.overlays)
            && !vfs_is_file(&sql_file_path, &self.overlays)
        {
            let mut dot_spec = base.to_path_buf();
            for seg in &path[..path.len() - 1] {
                dot_spec.push(seg);
            }
            let stem_name = path[path.len() - 2].clone();
            dot_spec.set_file_name(format!("{stem_name}.spec.hb"));
            if vfs_is_file(&dot_spec, &self.overlays) {
                return Err(Error::new(
                    "通常の .hb モジュールから .spec.hb 仕様ファイルを use することはできません",
                )
                .at(span)
                .with_sources(&self.sources));
            }
        }

        let hb_exists = vfs_is_file(&file_path, &self.overlays);
        let sql_exists = vfs_is_file(&sql_file_path, &self.overlays);
        if hb_exists && sql_exists {
            return Err(Error::new(format!(
                "モジュール '{}' に対して .hb と .sql の両方が存在します",
                path.join("::")
            ))
            .at(span)
            .with_sources(&self.sources));
        }
        let chosen_path = if sql_exists && !hb_exists {
            &sql_file_path
        } else {
            &file_path
        };

        let canonical = vfs_resolve_file(chosen_path, &self.overlays).ok_or_else(|| {
            Error::new(format!("モジュールが見つかりません: {}", path.join("::")))
                .at(span)
                .with_sources(&self.sources)
        })?;
        let canonical_fname = canonical.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let target_is_sql = canonical_fname.ends_with(".sql");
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

        let text = vfs_read_to_string(&canonical, &self.overlays).map_err(|e| {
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
            path: Some(canonical.clone()),
        });
        if target_is_sql {
            let ast = crate::sql::compile_sql_module(
                &canonical,
                &text,
                mid,
                sid,
                &mut self.sources,
                &self.overlays,
            )?;
            self.staged.push(StagedModule::from_preparsed(
                mid,
                sid,
                short_name.clone(),
                true,
                ast,
            ));
        } else {
            let (tokens, alt_tokens, header_uses, header_macros) =
                self.lex_and_scan(&text, sid, mid)?;
            self.staged.push(StagedModule {
                id: mid,
                source_id: sid,
                display_prefix: short_name.clone(),
                is_builtin_lib: false,
                is_spec_only: target_is_spec,
                is_sql_module: false,
                companion_of: None,
                text,
                tokens,
                alt_tokens,
                header_uses,
                header_macros,
                preparsed_ast: None,
            });
        }
        self.by_key.insert(key, mid);
        let parent_dir = canonical.parent().map(Path::to_path_buf);
        let companion_stem = (!target_is_spec).then_some(short_name);
        Ok((mid, parent_dir, companion_stem))
    }
}
