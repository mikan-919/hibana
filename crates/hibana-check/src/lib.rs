//! 型検査・純 Rust 無限精度区間/LIA 証明・単相化・`match` 網羅性検査・`with` 効果解決・Typed Core IR 生成。

mod builtin;
mod builtin_ext;
mod builtin_prim;
pub mod cache;
mod call;
mod closure;
mod decl;
mod effects;
mod expr;
mod expr_adt;
pub mod ide;
mod ide_decl;
mod ide_fmt;
mod ide_span;
mod ide_walk;
mod json_decode;
mod json_decode_adt;
mod json_decode_map;
mod json_encode;
mod json_ir;
mod json_schema;
mod json_schema_pred;
mod mono;
mod pattern;
mod pattern_matrix;
mod refine;
mod refine_runtime;
pub mod smt;
pub mod solver;
mod stmt;
mod stmt_hint;
mod stmt_loop;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_v04;
#[cfg(test)]
mod tests_verify;
mod traits;
mod try_fail;
mod ty;
mod ufcs;
pub mod verify;
mod with_handle;

use hibana_core::{FnId, Program};
use hibana_hir::{HirFnId, HirProgram};
use hibana_span::R;
use std::collections::HashMap;

pub use mono::CheckOptions;
pub use verify::{VerifyReport, verify_hir_program};

/// HIR プログラムを検査し、単相化・証明済みの Typed Core IR を生成する。
pub fn check_and_lower(hir: &HirProgram) -> R<Program> {
    mono::check_and_lower_with_options(hir, CheckOptions::default()).map(|(p, _)| p)
}

/// オプション付きで HIR を検査・単相化し、Typed Core IR とトップレベル関数の `HirFnId -> FnId` 対応表を返す。
pub fn check_and_lower_with_options(
    hir: &HirProgram,
    opts: CheckOptions,
) -> R<(Program, HashMap<HirFnId, FnId>)> {
    mono::check_and_lower_with_options(hir, opts)
}
