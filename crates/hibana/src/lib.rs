//! hibana v0.4 一方通行パイプライン統合ファサード。
//!
//! `Source -> Surface AST (衛生マクロ展開) -> HIR (マルチモジュール解決) -> Check/純Rust区間LIAソルバ/単相化 -> Typed Core IR (1-Walk Quick Opt + Validate) -> Backends (Eval / JS / WASM / Native x86-64)`

pub mod build_host;
pub mod instruction;
mod native_http;
pub mod net;
pub mod wasm_boundary;

pub use build_host::{
    BuildTarget, build_file_for_target, build_source_for_target, default_host_externs,
    default_host_externs_with_args, write_artifact_file,
};
pub use hibana_check::cache::{ProofCacheStats, clear_proof_cache, proof_cache_stats};
pub use hibana_core as core;
pub use hibana_core::opt::OptStats;
pub use hibana_eval::{EvalOutput, HostEffectOutcome, HostExterns, HostValue};
pub use hibana_native::{NativeCompileStats, TargetOs, VerifyStats};
pub use hibana_span::{Error, Pos, R, SourceFile, SourceId, Span};
pub use hibana_syntax::format_source;
pub use hibana_wasm::{
    WasmBoundaryType, WasmExportSpec, WasmLibraryArtifact, emit_wasm_main_runner_mjs,
};
pub use instruction::{INSTRUCTION_TOPICS, render_instructions, render_skill_markdown};
pub use wasm_boundary::{compile_wasm_library, to_wasm_with_dir};

use hibana_check::CheckOptions;
use hibana_core::FnId;
use hibana_hir::{HirFnId, HirProgram};
use std::collections::HashMap;
use std::path::Path;

/// `hibana test` の 1 件の実行結果。
#[derive(Debug, Clone, PartialEq)]
pub struct TestCaseOutcome {
    pub name: String,
    pub stdout: String,
    pub error: Option<Error>,
}

/// `hibana test` の集計結果。
#[derive(Debug, Clone, PartialEq)]
pub struct TestSummary {
    pub passed: usize,
    pub total: usize,
    pub cases: Vec<TestCaseOutcome>,
}

pub(crate) fn lower_hir_to_opt_core(
    hir: &HirProgram,
    opts: CheckOptions,
) -> R<(hibana_core::Program, HashMap<HirFnId, FnId>)> {
    let (raw_core, fn_map) = hibana_check::check_and_lower_with_options(hir, opts)?;
    hibana_core::validate::validate_program(&raw_core)?;
    let opt_core = hibana_core::opt::optimize_program(&raw_core);
    hibana_core::validate::validate_program(&opt_core)?;
    Ok((opt_core, fn_map))
}

/// ソースファイル（スクリプト・ライブラリ・`examples/build.hb` すべて対応）を静的に検査する（実行や成果物書き出しは行わない）。
pub fn check_source_with_dir(src: &str, base_dir: Option<&Path>) -> R<()> {
    let hir = hibana_hir::load_and_lower(src, base_dir)?;
    let opts = CheckOptions {
        allow_host_build: true,
        allow_host_env_fs: true,
        ..CheckOptions::default()
    };
    let _ = lower_hir_to_opt_core(&hir, opts)?;
    Ok(())
}

/// 単一ソース文字列を検査し、`Typed Core IR` へコンパイルする。
pub fn compile_to_core(src: &str) -> R<hibana_core::Program> {
    compile_to_core_with_dir(src, None)
}

/// 基準ディレクトリ付き（マルチファイル `use` 対応）で `Typed Core IR` へコンパイルする（1-Walk Quick 最適化＋IR 自己検算付き）。
pub fn compile_to_core_with_dir(src: &str, base_dir: Option<&Path>) -> R<hibana_core::Program> {
    let hir = hibana_hir::load_and_lower(src, base_dir)?;
    lower_hir_to_opt_core(&hir, CheckOptions::default()).map(|(p, _)| p)
}

/// 1-Walk Quick 最適化統計（`OptStats`）付きで `Typed Core IR` へコンパイルする。
pub fn compile_to_core_with_opt_stats(
    src: &str,
    base_dir: Option<&Path>,
) -> R<(hibana_core::Program, OptStats)> {
    let hir = hibana_hir::load_and_lower(src, base_dir)?;
    let (raw_core, _) = hibana_check::check_and_lower_with_options(&hir, CheckOptions::default())?;
    hibana_core::validate::validate_program(&raw_core)?;
    let (opt_core, stats) = hibana_core::opt::optimize_program_with_stats(&raw_core);
    hibana_core::validate::validate_program(&opt_core)?;
    Ok((opt_core, stats))
}

/// ソース文字列を `Core IR` 経由で直接評価し、標準出力を返す（基底 `Build` / `Fs` ケイパビリティ提供付き）。
pub fn eval(src: &str) -> R<EvalOutput> {
    eval_with_dir(src, None)
}

/// 基準ディレクトリ付きで `Core IR` 経由の評価を行い、標準出力を返す（基底 `Build` / `Fs` / `Env` ケイパビリティ提供付き）。
pub fn eval_with_dir(src: &str, base_dir: Option<&Path>) -> R<EvalOutput> {
    eval_with_dir_and_args(src, base_dir, &[])
}

/// 基準ディレクトリと CLI 引数 `prog_args` 付きで `Core IR` 経由の評価を行い、標準出力を返す。
pub fn eval_with_dir_and_args(
    src: &str,
    base_dir: Option<&Path>,
    prog_args: &[String],
) -> R<EvalOutput> {
    let host = default_host_externs_with_args(base_dir, prog_args);
    eval_with_host(src, base_dir, &host)
}

/// 外部ホスト実装（`HostExterns`）付きで `Core IR` 経由の評価を行い、標準出力を返す。
pub fn eval_with_host(src: &str, base_dir: Option<&Path>, host: &HostExterns) -> R<EvalOutput> {
    let hir = hibana_hir::load_and_lower(src, base_dir)?;
    let opts = CheckOptions {
        allow_host_build: true,
        allow_host_env_fs: true,
        ..CheckOptions::default()
    };
    let (core, _) = lower_hir_to_opt_core(&hir, opts)?;
    if core.entry.is_none() {
        return Err(Error::new("main 関数がありません"));
    }
    hibana_eval::eval_program_with_host(&core, host)
}

/// ソース文字列を `Core IR` 経由で JavaScript へ変換する。
pub fn to_js(src: &str) -> R<String> {
    to_js_with_dir(src, None)
}

/// 基準ディレクトリ付きで `Core IR` 経由の JavaScript 変換を行う。
pub fn to_js_with_dir(src: &str, base_dir: Option<&Path>) -> R<String> {
    let core = compile_to_core_with_dir(src, base_dir)?;
    if core.entry.is_none() {
        return Err(Error::new("main 関数がありません"));
    }
    hibana_js::emit_js(&core)
}

/// ソース文字列を `Core IR` 経由で `main` 実行用 `.wasm` バイナリへ変換する。
pub fn to_wasm(src: &str) -> R<Vec<u8>> {
    to_wasm_with_dir(src, None)
}

/// ソース文字列を `Core IR` 経由で指定 OS 向け x86-64 ネイティブ実行ファイル（ELF64 / PE32+）へ変換する。
pub fn to_native(src: &str, target_os: TargetOs) -> R<Vec<u8>> {
    to_native_with_dir(src, None, target_os)
}

/// 基準ディレクトリ付きで x86-64 ネイティブ実行ファイル（ELF64 / PE32+）へ変換する。
pub fn to_native_with_dir(src: &str, base_dir: Option<&Path>, target_os: TargetOs) -> R<Vec<u8>> {
    to_native_with_stats(src, base_dir, target_os).map(|(b, _)| b)
}

/// レジスタ割り当て・ABI 自己検算統計（`NativeCompileStats`）付きで x86-64 ネイティブ実行ファイルへ変換する。
pub fn to_native_with_stats(
    src: &str,
    base_dir: Option<&Path>,
    target_os: TargetOs,
) -> R<(Vec<u8>, NativeCompileStats)> {
    let mut core = compile_to_core_with_dir(src, base_dir)?;
    if core.entry.is_none() {
        return Err(Error::new("main 関数がありません"));
    }
    native_http::attach_native_http_runtime(&mut core, target_os)?;
    hibana_native::emit_native_with_stats(&core, target_os)
}

/// エントリモジュールの全 `test` ブロックを実行し、結果を返す（`main` が無くても実行可能）。
pub fn run_tests(src: &str) -> R<TestSummary> {
    run_tests_with_dir(src, None)
}

/// 基準ディレクトリ付きでエントリモジュールの全 `test` ブロックを実行する。
pub fn run_tests_with_dir(src: &str, base_dir: Option<&Path>) -> R<TestSummary> {
    let hir = hibana_hir::load_and_lower(src, base_dir)?;
    let opts = CheckOptions {
        allow_host_build: true,
        allow_host_env_fs: true,
        ..CheckOptions::default()
    };
    let (core, _) = lower_hir_to_opt_core(&hir, opts)?;
    let host = default_host_externs(base_dir);
    let mut passed = 0usize;
    let mut cases = Vec::with_capacity(core.tests.len());
    for (name, fn_id) in &core.tests {
        match hibana_eval::eval_fn_with_host(&core, *fn_id, &host) {
            Ok(out) => {
                passed += 1;
                cases.push(TestCaseOutcome {
                    name: name.clone(),
                    stdout: out.stdout,
                    error: None,
                });
            }
            Err(err) => {
                cases.push(TestCaseOutcome {
                    name: name.clone(),
                    stdout: String::new(),
                    error: Some(err),
                });
            }
        }
    }
    Ok(TestSummary {
        passed,
        total: cases.len(),
        cases,
    })
}
