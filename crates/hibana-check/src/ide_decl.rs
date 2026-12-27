//! IDE インデックス構築のためのモジュール補完辞書・トップレベル関数・`verify` ブロック索引化。

use crate::decl::GlobalCtx;
use crate::ide::{
    IdeAnalysis, IdeCompletionItem, IdeDocSymbol, IdeOccurrence, IdeScopeLocal, IdeSymbolKind,
};
use crate::ide_fmt::{
    LocalDomain, TypePrintNames, format_alias_hover, format_verify_hover, try_compute_rep_display,
};
use crate::ide_span::{
    append_doc_md, decl_name_span, doc_for_span, param_name_span, verify_header_span,
};
use crate::ide_walk::{LocalInfo, index_hir_type, walk_block};
use hibana_hir::{AssocOwner, HirFnId, HirLocalId, ModuleId};
use std::collections::{HashMap, HashSet};

pub(crate) fn populate_module_completions(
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
                    documentation: doc_for_span(hir, hfn.span),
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
                    documentation: doc_for_span(hir, s.span),
                });
            }
        }
        for e in &hir.enums {
            if e.module == minfo.id || e.is_pub {
                list.push(IdeCompletionItem {
                    label: e.name.clone(),
                    kind: IdeSymbolKind::Enum,
                    detail: format!("enum {}", e.name),
                    documentation: doc_for_span(hir, e.span),
                });
            }
        }
        for a in &hir.type_aliases {
            if a.module == minfo.id || a.is_pub {
                list.push(IdeCompletionItem {
                    label: a.name.clone(),
                    kind: IdeSymbolKind::TypeAlias,
                    detail: format_alias_hover(hir, a),
                    documentation: doc_for_span(hir, a.span),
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
                    documentation: doc_for_span(hir, t.span),
                });
            }
        }
    }
}

pub(crate) fn index_functions_and_verifies(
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
                        documentation: doc_for_span(hir, f.span),
                    });
            }
        }

        if builtin_mods.contains(&f.module) {
            continue;
        }
        let (sig, md) = fn_hover_cache.get(&f.id).cloned().unwrap_or_default();
        if f.span.start.line > 0 {
            let is_test = test_fn_ids.contains_key(&f.id);
            let fn_occ_sp = if is_test {
                verify_header_span(hir, f.span)
            } else {
                decl_name_span(hir, f.span, &f.name, true)
            };
            out.occurrences.push(IdeOccurrence {
                span: fn_occ_sp,
                def_span: fn_occ_sp,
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
        let mut prev_off = f.span.start.offset;
        for p in &f.params {
            tp.locals.insert(p.id, p.name.clone());
            index_hir_type(cx, &tp, &p.ty, out);
            let p_sp = param_name_span(hir, f.span, prev_off, &p.name, p.ty.span);
            prev_off = p.ty.span.end.offset;
            let ty_s = tp.fmt_type(&p.ty);
            let rep_s = try_compute_rep_display(cx, &p.ty);
            if p_sp != p.ty.span {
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
            }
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
                scope_span: f.body.span,
                def_span: p_sp,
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
        let mut md = format_verify_hover(hir, v, proved);
        let v_doc = doc_for_span(hir, v.span);
        append_doc_md(&mut md, v_doc.as_deref());
        if v.span.start.line > 0 {
            let v_head_sp = verify_header_span(hir, v.span);
            out.occurrences.push(IdeOccurrence {
                span: v_head_sp,
                def_span: v_head_sp,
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
        let mut prev_off = v.span.start.offset;
        for p in &v.params {
            tp.locals.insert(p.id, p.name.clone());
            index_hir_type(cx, &tp, &p.ty, out);
            let p_sp = param_name_span(hir, v.span, prev_off, &p.name, p.ty.span);
            prev_off = p.ty.span.end.offset;
            let ty_s = tp.fmt_type(&p.ty);
            let rep_s = try_compute_rep_display(cx, &p.ty);
            if p_sp != p.ty.span {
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
            }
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
                scope_span: v.body.span,
                def_span: p_sp,
                name: p.name.clone(),
                mutable: false,
                ty_display: ty_s,
                rep_display: rep_s,
            });
        }
        walk_block(cx, &mut tp, &mut locals, fn_hover_cache, &v.body, out);
    }
}
