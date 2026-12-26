//! マルチモジュール `use` グラフの読み込み・2パス衛生マクロ展開・`SourceId` / `ModuleId` 管理。

use crate::stdlib::{STD_BUILD_SOURCE, STD_ENV_SOURCE, STD_FS_SOURCE, STD_MATH_SOURCE, STD_SOURCE};
use crate::stdlib_collections::STD_COLLECTIONS_SOURCE;
use crate::stdlib_crypto::STD_CRYPTO_SOURCE;
use crate::stdlib_http::STD_HTTP_SOURCE;
use crate::stdlib_url::STD_URL_SOURCE;
use crate::{ENTRY_MODULE, HirProgram, ModuleId};
use hibana_span::{Error, R, SourceFile, SourceId, Span};
use hibana_syntax::lexer::{Token, lex_text_apostrophes, lex_with_origin};
use hibana_syntax::macro_pat::{MacroGrammar, MacroUseEntry};
use hibana_syntax::parser::{MacroEnv, parse_tokens_with_macros, scan_module_header};
use hibana_syntax::{Item, Program, UseDecl};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) struct LoadedModule {
    pub id: ModuleId,
    pub display_prefix: String,
    pub is_builtin_lib: bool,
    pub ast: Program,
}

struct StagedModule {
    id: ModuleId,
    source_id: SourceId,
    display_prefix: String,
    is_builtin_lib: bool,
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
    loader.register_entry_src(entry_src, false)?;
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

pub fn load_and_lower_builtin_runtime_str(entry_src: &str) -> R<HirProgram> {
    let mut loader = ModuleLoader::new(None);
    loader.register_entry_src(entry_src, true)?;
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

    fn register_entry_src(&mut self, src: &str, is_builtin_lib: bool) -> R<()> {
        let sid = SourceId(0);
        let mid = ENTRY_MODULE;
        self.sources.push(SourceFile {
            id: sid,
            name: String::new(),
        });
        let (tokens, alt_tokens, header_uses, header_macros) = self.lex_and_scan(src, sid, mid)?;
        self.staged.push(StagedModule {
            id: mid,
            source_id: sid,
            display_prefix: String::new(),
            is_builtin_lib,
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

    fn discover_from(&mut self, mod_id: ModuleId, cur_dir: Option<PathBuf>) -> R<()> {
        let uses = self.staged[mod_id.0 as usize].header_uses.clone();
        for (u_idx, u) in uses.iter().enumerate() {
            let (target_id, target_dir) =
                self.resolve_use_target(&u.path, cur_dir.as_deref(), u.span)?;
            self.resolved_uses.insert((mod_id, u_idx), target_id);
            if let Some(dir) = target_dir {
                self.discover_from(target_id, Some(dir))?;
            }
        }
        Ok(())
    }

    fn resolve_use_target(
        &mut self,
        path: &[String],
        cur_dir: Option<&Path>,
        span: Span,
    ) -> R<(ModuleId, Option<PathBuf>)> {
        // 組み込みの `std` 系モジュールはローカルの同名ファイルより優先する（v0.1 `builtin_imports_take_precedence_over_local_files`）
        if path.len() == 1 && path[0] == "std" {
            return Ok((self.std_mod_id, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "math" {
            return Ok((self.std_math_mod_id, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "build" {
            return Ok((self.std_build_mod_id, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "fs" {
            return Ok((self.std_fs_mod_id, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "env" {
            return Ok((self.std_env_mod_id, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "collections" {
            return Ok((self.std_collections_mod_id, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "crypto" {
            if let Some(&mid) = self.by_key.get(&ModuleKey::StdCrypto) {
                return Ok((mid, None));
            }
            let mid = self.push_builtin(
                "std/crypto.hb",
                "crypto",
                STD_CRYPTO_SOURCE,
                ModuleKey::StdCrypto,
            )?;
            self.discover_from(mid, None)?;
            return Ok((mid, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "url" {
            if let Some(&mid) = self.by_key.get(&ModuleKey::StdUrl) {
                return Ok((mid, None));
            }
            let mid = self.push_builtin("std/url.hb", "url", STD_URL_SOURCE, ModuleKey::StdUrl)?;
            self.discover_from(mid, None)?;
            return Ok((mid, None));
        }
        if path.len() == 2 && path[0] == "std" && path[1] == "http" {
            if let Some(&mid) = self.by_key.get(&ModuleKey::StdHttp) {
                return Ok((mid, None));
            }
            let mid =
                self.push_builtin("std/http.hb", "http", STD_HTTP_SOURCE, ModuleKey::StdHttp)?;
            self.discover_from(mid, None)?;
            return Ok((mid, None));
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
        file_path.set_extension("hb");
        let canonical = fs::canonicalize(&file_path).map_err(|_| {
            Error::new(format!("モジュールが見つかりません: {}", path.join("::")))
                .at(span)
                .with_sources(&self.sources)
        })?;
        let key = ModuleKey::File(canonical.clone());
        if let Some(&existing) = self.by_key.get(&key) {
            return Ok((existing, None));
        }

        let short_name = path.last().cloned().unwrap_or_default();
        if self
            .staged
            .iter()
            .any(|m| !m.is_builtin_lib && m.display_prefix == short_name)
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
            display_prefix: short_name,
            is_builtin_lib: false,
            text,
            tokens,
            alt_tokens,
            header_uses,
            header_macros,
            preparsed_ast: None,
        });
        self.by_key.insert(key, mid);
        let parent_dir = canonical.parent().map(Path::to_path_buf);
        Ok((mid, parent_dir))
    }

    fn expand_all(mut self) -> R<LoadedBundle> {
        let mut grammar = MacroGrammar::default();
        for sm in &self.staged {
            grammar
                .module_prefixes
                .insert(sm.id.0, sm.display_prefix.clone());
            let mut entries = Vec::new();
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
                ast,
            });
        }
        for module in &modules {
            let mid = module.id;
            let uses = module.ast.uses.clone();
            for (u_idx, u) in uses.iter().enumerate() {
                if !self.resolved_uses.contains_key(&(mid, u_idx)) {
                    let root_dir = self.root_dir.clone();
                    let (target_id, dir) =
                        self.resolve_use_target(&u.path, root_dir.as_deref(), u.span)?;
                    self.resolved_uses.insert((mid, u_idx), target_id);
                    if let Some(d) = dir {
                        self.discover_from(target_id, Some(d))?;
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
