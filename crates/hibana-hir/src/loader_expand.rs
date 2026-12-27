//! ステージング済みモジュール群の衛生マクロ 2 パス展開と `LoadedBundle` 組み立て。

use crate::ModuleId;
use crate::loader::{LoadedModule, ModuleLoader};
use hibana_span::{R, SourceFile, SourceId};
use hibana_syntax::macro_pat::{MacroGrammar, MacroUseEntry};
use hibana_syntax::parser::{MacroEnv, parse_tokens_with_macros};
use hibana_syntax::{Item, MacroDocDef, MacroExpansionTrace, Program, UseSelection};
use std::cell::RefCell;
use std::collections::HashMap;

pub(crate) struct LoadedBundle {
    pub(crate) sources: Vec<SourceFile>,
    pub(crate) source_texts: HashMap<SourceId, String>,
    pub(crate) modules: Vec<LoadedModule>,
    pub(crate) std_mod_id: ModuleId,
    pub(crate) std_collections_mod_id: ModuleId,
    pub(crate) resolved_uses: HashMap<(ModuleId, usize), ModuleId>,
    pub(crate) macro_defs: Vec<MacroDocDef>,
    pub(crate) macro_traces: Vec<MacroExpansionTrace>,
}

impl ModuleLoader {
    pub(crate) fn expand_all(mut self) -> R<LoadedBundle> {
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
            grammar.attach_module_source(sm.id.0, &sm.text);
        }
        grammar
            .validate_all()
            .map_err(|e| e.with_sources(&self.sources))?;

        let traces_cell: RefCell<Vec<MacroExpansionTrace>> = RefCell::new(Vec::new());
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
            let trace_ref = (!sm.is_builtin_lib).then_some(&traces_cell);
            let env = MacroEnv {
                grammar: &grammar,
                sources: &source_texts,
                depth: 0,
                current_mod: sm.id.0,
                traces: trace_ref,
            };
            let ast = match parse_tokens_with_macros(&sm.tokens, Some(&env)) {
                Ok(prog) => prog,
                Err(primary_err) => {
                    traces_cell
                        .borrow_mut()
                        .retain(|t| t.call_head_span.source != sm.source_id);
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

        let mut modules = Vec::with_capacity(self.staged.len());
        for (sm, ast) in self.staged.iter().zip(expanded_asts) {
            modules.push(LoadedModule {
                id: sm.id,
                source_id: sm.source_id,
                display_prefix: sm.display_prefix.clone(),
                is_builtin_lib: sm.is_builtin_lib,
                is_spec_only: sm.is_spec_only,
                is_sql_module: sm.is_sql_module,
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
        while modules.len() < self.staged.len() {
            let idx = modules.len();
            let sm = &self.staged[idx];
            let source_texts: HashMap<SourceId, &str> = self
                .staged
                .iter()
                .map(|s| (s.source_id, s.text.as_str()))
                .collect();
            let trace_ref = (!sm.is_builtin_lib).then_some(&traces_cell);
            let env = MacroEnv {
                grammar: &grammar,
                sources: &source_texts,
                depth: 0,
                current_mod: sm.id.0,
                traces: trace_ref,
            };
            let ast = if let Some(pre) = &sm.preparsed_ast {
                pre.clone()
            } else {
                parse_tokens_with_macros(&sm.tokens, Some(&env))
                    .map_err(|e| e.with_sources(&self.sources))?
            };
            modules.push(LoadedModule {
                id: sm.id,
                source_id: sm.source_id,
                display_prefix: sm.display_prefix.clone(),
                is_builtin_lib: sm.is_builtin_lib,
                is_spec_only: sm.is_spec_only,
                is_sql_module: sm.is_sql_module,
                companion_of: sm.companion_of,
                ast,
            });
        }

        let owned_source_texts: HashMap<SourceId, String> = self
            .staged
            .into_iter()
            .filter(|sm| !sm.is_builtin_lib && !sm.text.is_empty())
            .map(|sm| (sm.source_id, sm.text))
            .collect();
        let macro_defs = grammar.export_doc_defs();
        let macro_traces = traces_cell.into_inner();

        Ok(LoadedBundle {
            sources: self.sources,
            source_texts: owned_source_texts,
            modules,
            std_mod_id: self.std_mod_id,
            std_collections_mod_id: self.std_collections_mod_id,
            resolved_uses: self.resolved_uses,
            macro_defs,
            macro_traces,
        })
    }
}
