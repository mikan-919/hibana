//! WASM `main` バイナリ出力およびライブラリ公開境界（細分化入力拒否・ABI JSON・JS グルー・`.d.mts`）検査。

use hibana_check::CheckOptions;
use hibana_core::{IntRep, PhysicalRep, Program, StructId};
use hibana_hir::{
    BuiltinCall, ENTRY_MODULE, HirEnumId, HirExprKind, HirProgram, HirStructId, HirType,
    HirTypeKind, TypeAliasId,
};
use hibana_span::{Error, R, SourceFile, Span};
use hibana_wasm::{WasmBoundaryType, WasmExportSpec, WasmLibraryArtifact};
use std::collections::HashSet;
use std::path::Path;

const RESERVED_WASM_EXPORTS: &[&str] = &["memory", "__hibana_alloc", "__hibana_reset"];

/// 基準ディレクトリ付きで `main` 実行用の `.wasm` バイナリを生成する。
pub fn to_wasm_with_dir(src: &str, base_dir: Option<&Path>) -> R<Vec<u8>> {
    let hir = hibana_hir::load_and_lower(src, base_dir)?;
    emit_wasm_from_hir(&hir)
}

/// ディスク上の `.hb` ファイルをコンパニオン `.spec.hb` 自動ペアリング付きで `.wasm` へ変換する。
pub fn to_wasm_file(path: &Path) -> R<Vec<u8>> {
    let src = std::fs::read_to_string(path)
        .map_err(|e| Error::new(format!("ファイルを読めません ({}): {e}", path.display())))?;
    let hir = hibana_hir::load_and_lower_file(path, &src)?;
    emit_wasm_from_hir(&hir)
}

fn emit_wasm_from_hir(hir: &HirProgram) -> R<Vec<u8>> {
    reject_wasm_extern_refinements(hir)?;
    let opts = CheckOptions {
        allow_host_build: false,
        allow_host_env_fs: false,
        ..CheckOptions::default()
    };
    let (core, _) = crate::lower_hir_to_opt_core(hir, opts)?;
    if core.entry.is_none() {
        return Err(Error::new("main 関数がありません"));
    }
    hibana_wasm::emit_wasm(&core)
}

/// 指定したトップレベル関数群を WASM ライブラリとしてコンパイルし、
/// `.wasm` バイト列・ABI JSON・JS 接続コード（`.mjs`）・TypeScript 型定義（`.d.mts`）を返す。
pub fn compile_wasm_library(
    src: &str,
    base_dir: Option<&Path>,
    exports: &[&str],
) -> R<WasmLibraryArtifact> {
    let hir = hibana_hir::load_and_lower(src, base_dir)?;
    compile_wasm_library_hir(&hir, exports)
}

/// ディスク上の `.hb` ファイルをコンパニオン `.spec.hb` 自動ペアリング付きで WASM ライブラリへコンパイルする。
pub fn compile_wasm_library_file(path: &Path, exports: &[&str]) -> R<WasmLibraryArtifact> {
    let src = std::fs::read_to_string(path)
        .map_err(|e| Error::new(format!("ファイルを読めません ({}): {e}", path.display())))?;
    let hir = hibana_hir::load_and_lower_file(path, &src)?;
    compile_wasm_library_hir(&hir, exports)
}

fn compile_wasm_library_hir(hir: &HirProgram, exports: &[&str]) -> R<WasmLibraryArtifact> {
    let mut seen_names = HashSet::with_capacity(exports.len());
    for &name in exports {
        if RESERVED_WASM_EXPORTS.contains(&name) {
            return Err(Error::new(format!(
                "公開する関数名 {name} は WASM の内部用に予約されている"
            )));
        }
        if !seen_names.insert(name) {
            return Err(Error::new(format!("公開する関数 {name} が重複している")));
        }
    }

    reject_wasm_extern_refinements(hir)?;

    let mut export_hirs = Vec::with_capacity(exports.len());
    for &name in exports {
        let Some(hfn) = hir
            .functions
            .iter()
            .find(|f| f.module == ENTRY_MODULE && f.owner.is_none() && f.name == name)
        else {
            return Err(Error::new(format!("公開する関数 {name} が見つからない")));
        };
        if !hfn.type_params.is_empty() || !hfn.effect_params.is_empty() {
            return Err(Error::new(format!(
                "ジェネリック関数 {name} は WASM 境界で直接公開できません"
            ))
            .at(hfn.span)
            .with_sources(&hir.sources));
        }
        for param in &hfn.params {
            if has_refinement(hir, &param.ty) {
                return Err(Error::new(format!(
                    "WASM 公開関数 {} の引数 {} に細分化型は直接使えません（境界では基底型を受け取り refine<T>(値) で検査してください）",
                    hfn.name, param.name
                ))
                .with_help(
                    "境界では細分化前の基底型を受け取り、関数内で refine<T>(値) または条件分岐で検査してください",
                )
                .at(param.span)
                .with_sources(&hir.sources));
            }
        }
        export_hirs.push((name.to_string(), hfn.id, hfn.span));
    }

    let opts = CheckOptions {
        allow_host_build: false,
        allow_host_env_fs: false,
        library_mode: true,
        library_exports: export_hirs.iter().map(|(_, fid, _)| *fid).collect(),
    };
    let (core, top_fn_map) = crate::lower_hir_to_opt_core(hir, opts)?;

    let mut specs = Vec::with_capacity(export_hirs.len());
    for (name, hir_fid, fspan) in export_hirs {
        let core_fn_id = top_fn_map[&hir_fid];
        let cfunc = core
            .func(core_fn_id)
            .ok_or_else(|| Error::new(format!("公開関数 {name} が Core IR にありません")))?;
        let mut param_schemas = Vec::with_capacity(cfunc.params.len());
        for p in &cfunc.params {
            param_schemas.push(rep_to_boundary_type(
                &core,
                &p.rep,
                false,
                &name,
                fspan,
                &hir.sources,
            )?);
        }
        let ret_schema = rep_to_boundary_type(&core, &cfunc.ret, true, &name, fspan, &hir.sources)?;
        specs.push(WasmExportSpec {
            name,
            core_fn_id,
            params: param_schemas,
            ret: ret_schema,
        });
    }

    hibana_wasm::emit_wasm_library(&core, &specs)
}

fn reject_wasm_extern_refinements(hir: &HirProgram) -> R<()> {
    for f in &hir.functions {
        let is_extern_wrapper = matches!(
            f.body.tail.as_deref().map(|e| &e.kind),
            Some(HirExprKind::CallBuiltin {
                builtin: BuiltinCall::Extern(_),
                ..
            })
        );
        if !is_extern_wrapper {
            continue;
        }
        for p in &f.params {
            if has_refinement(hir, &p.ty) {
                return Err(Error::new(format!(
                    "WASM の extern 関数 {} の引数 {} に細分化型は直接使えません（refine<T>(値) で検査してください）",
                    f.name, p.name
                ))
                .with_help("extern 境界では基底型を使い、refine<T>(値) で実行時検査してください")
                .at(p.span)
                .with_sources(&hir.sources));
            }
        }
        if has_refinement(hir, &f.ret) {
            return Err(Error::new(format!(
                "WASM の extern 関数 {} の戻り値に細分化型は直接使えません（基底型を受け取り refine<T>(値) で検査してください）",
                f.name
            ))
            .with_help("extern 境界では基底型を受け取り、refine<T>(値) で実行時検査してください")
            .at(f.ret.span)
            .with_sources(&hir.sources));
        }
    }
    Ok(())
}

fn has_refinement(hir: &HirProgram, ty: &HirType) -> bool {
    let mut vs = HashSet::new();
    let mut ve = HashSet::new();
    let mut va = HashSet::new();
    contains_type_refinement(hir, ty, &mut vs, &mut ve, &mut va)
}

fn contains_type_refinement(
    hir: &HirProgram,
    ty: &HirType,
    visited_structs: &mut HashSet<HirStructId>,
    visited_enums: &mut HashSet<HirEnumId>,
    visited_aliases: &mut HashSet<TypeAliasId>,
) -> bool {
    match &ty.kind {
        HirTypeKind::Refine { .. } => true,
        HirTypeKind::Vec(inner) | HirTypeKind::Ref(inner) => {
            contains_type_refinement(hir, inner, visited_structs, visited_enums, visited_aliases)
        }
        HirTypeKind::Alias(aid, args) => {
            if args.iter().any(|a| {
                contains_type_refinement(hir, a, visited_structs, visited_enums, visited_aliases)
            }) {
                return true;
            }
            if !visited_aliases.insert(*aid) {
                return false;
            }
            let found = hir
                .type_aliases
                .iter()
                .find(|a| a.id == *aid)
                .is_some_and(|a| {
                    contains_type_refinement(
                        hir,
                        &a.ty,
                        visited_structs,
                        visited_enums,
                        visited_aliases,
                    )
                });
            visited_aliases.remove(aid);
            found
        }
        HirTypeKind::Struct(sid, args) => {
            if args.iter().any(|a| {
                contains_type_refinement(hir, a, visited_structs, visited_enums, visited_aliases)
            }) {
                return true;
            }
            if !visited_structs.insert(*sid) {
                return false;
            }
            let found = hir.structs.iter().find(|s| s.id == *sid).is_some_and(|s| {
                s.fields.iter().any(|(_, fty)| {
                    contains_type_refinement(
                        hir,
                        fty,
                        visited_structs,
                        visited_enums,
                        visited_aliases,
                    )
                })
            });
            visited_structs.remove(sid);
            found
        }
        HirTypeKind::Enum(eid, args) => {
            if args.iter().any(|a| {
                contains_type_refinement(hir, a, visited_structs, visited_enums, visited_aliases)
            }) {
                return true;
            }
            if !visited_enums.insert(*eid) {
                return false;
            }
            let found = hir.enums.iter().find(|e| e.id == *eid).is_some_and(|e| {
                e.variants.iter().any(|v| {
                    v.fields.iter().any(|(_, fty)| {
                        contains_type_refinement(
                            hir,
                            fty,
                            visited_structs,
                            visited_enums,
                            visited_aliases,
                        )
                    })
                })
            });
            visited_enums.remove(eid);
            found
        }
        HirTypeKind::Fn { params, ret, .. } => {
            params.iter().any(|p| {
                contains_type_refinement(hir, p, visited_structs, visited_enums, visited_aliases)
            }) || contains_type_refinement(
                hir,
                ret,
                visited_structs,
                visited_enums,
                visited_aliases,
            )
        }
        HirTypeKind::Unit
        | HirTypeKind::Int
        | HirTypeKind::Float
        | HirTypeKind::Bool
        | HirTypeKind::Str
        | HirTypeKind::Never
        | HirTypeKind::SelfTy
        | HirTypeKind::Param(_) => false,
    }
}

fn rep_to_boundary_type(
    program: &Program,
    rep: &PhysicalRep,
    allow_result: bool,
    fn_name: &str,
    span: Span,
    sources: &[SourceFile],
) -> R<WasmBoundaryType> {
    let mut visiting = HashSet::new();
    rep_to_boundary_type_inner(
        program,
        rep,
        allow_result,
        fn_name,
        span,
        sources,
        &mut visiting,
    )
}

fn rep_to_boundary_type_inner(
    program: &Program,
    rep: &PhysicalRep,
    allow_result: bool,
    fn_name: &str,
    span: Span,
    sources: &[SourceFile],
    visiting: &mut HashSet<StructId>,
) -> R<WasmBoundaryType> {
    match rep {
        PhysicalRep::Unit => Ok(WasmBoundaryType::Unit),
        PhysicalRep::Bool => Ok(WasmBoundaryType::Bool),
        PhysicalRep::Int(IntRep::UInt8) => Ok(WasmBoundaryType::IntU8),
        PhysicalRep::Int(IntRep::Int32) => Ok(WasmBoundaryType::Int32),
        PhysicalRep::Int(IntRep::Int53 | IntRep::Int64) => Ok(WasmBoundaryType::Int),
        PhysicalRep::Float64 => Ok(WasmBoundaryType::Float),
        PhysicalRep::Str => Ok(WasmBoundaryType::Str),
        PhysicalRep::Vec(inner) => Ok(WasmBoundaryType::Vec(Box::new(rep_to_boundary_type_inner(
            program, inner, false, fn_name, span, sources, visiting,
        )?))),
        PhysicalRep::Struct(sid) => {
            if !visiting.insert(*sid) {
                return Err(Error::new(format!(
                    "関数 {fn_name} の WASM 境界型に再帰構造体は使えません"
                ))
                .at(span)
                .with_sources(sources));
            }
            let sdef = program.struct_def(*sid).ok_or_else(|| {
                Error::new(format!("未定義の構造体 ID: {}", sid.0))
                    .at(span)
                    .with_sources(sources)
            })?;
            let mut fields = Vec::with_capacity(sdef.fields.len());
            for (fname, frep) in &sdef.fields {
                fields.push((
                    fname.clone(),
                    rep_to_boundary_type_inner(
                        program, frep, false, fn_name, span, sources, visiting,
                    )?,
                ));
            }
            visiting.remove(sid);
            Ok(WasmBoundaryType::Struct {
                ctor_id: sid.0,
                fields,
            })
        }
        PhysicalRep::Enum(eid) => {
            if allow_result
                && let Some(edef) = program.enum_def(*eid)
                && edef.name == "std::Result"
                && edef.variants.len() == 2
                && edef.variants[0].fields.len() == 1
                && edef.variants[1].fields.len() == 1
            {
                let ok_ty = rep_to_boundary_type_inner(
                    program,
                    &edef.variants[0].fields[0],
                    false,
                    fn_name,
                    span,
                    sources,
                    visiting,
                )?;
                let err_ty = rep_to_boundary_type_inner(
                    program,
                    &edef.variants[1].fields[0],
                    false,
                    fn_name,
                    span,
                    sources,
                    visiting,
                )?;
                return Ok(WasmBoundaryType::Result {
                    ok_ctor_id: 0,
                    ok: Box::new(ok_ty),
                    err_ctor_id: 1,
                    err: Box::new(err_ty),
                });
            }
            Err(Error::new(format!(
                "関数 {fn_name} の WASM 境界型に未対応の型が含まれています"
            ))
            .at(span)
            .with_sources(sources))
        }
        PhysicalRep::Ref(_) | PhysicalRep::Fn { .. } | PhysicalRep::Never => Err(Error::new(
            format!("関数 {fn_name} の WASM 境界型に未対応の型が含まれています"),
        )
        .at(span)
        .with_sources(sources)),
    }
}
