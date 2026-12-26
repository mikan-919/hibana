//! 純 Rust・外部クレート依存ゼロの x86-64 ネイティブバックエンド（`hibana-native`）。
//!
//! - `hibana-core` と `hibana-span` のみに依存する。
//! - Poletto & Sarkar 1-Pass Linear Scan レジスタ割り当て＋Rideau & Leroy 流独立生存・ABI 自己検算器を搭載。
//! - 外部リンカ・外部アセンブラ・`libc` 一切不要で、
//!   Linux x86-64 静的 `ELF64` (`ET_EXEC`) および Windows x86-64 スタンドアロン `PE32+` (`.exe`) を直接出力する。

pub mod elf;
mod emit;
pub mod layout;
pub mod lir;
mod lir_build;
mod lower;
mod lower_expr;
mod lower_ops;
mod lower_sys;
mod os_entry;
pub mod pe;
pub mod regalloc;
mod runtime;
mod runtime_dtoa;
mod runtime_io;
mod runtime_net_linux;
mod runtime_net_win;
mod runtime_num;
mod runtime_show;
mod runtime_v04;
mod runtime_v04_utf8;
pub mod verify;
pub mod x86;

pub use lir::TargetOs;
pub use verify::VerifyStats;

use elf::build_linux_elf64;
use emit::emit_function;
use hibana_core::Program;
use hibana_span::{Error, R};
use lir::GlobalSlot;
use lower::{LowerFnCtx, LowerModuleCtx, build_entry_wrapper};
use os_entry::emit_os_primitives;
use pe::build_windows_pe64_with_opts;
use regalloc::allocate_registers;
use runtime::build_core_runtime_funcs;
use runtime_io::build_io_runtime_funcs;
use runtime_net_linux::build_linux_net_runtime_funcs;
use runtime_net_win::build_win_net_runtime_funcs;
use runtime_num::build_numeric_runtime_funcs;
use verify::verify_allocation;
use x86::CodeBuf;

/// ネイティブコンパイル時の統計情報。
#[derive(Debug, Clone, Copy, Default)]
pub struct NativeCompileStats {
    pub compiled_functions: usize,
    pub total_spills: u32,
    pub text_bytes: usize,
    pub rodata_bytes: usize,
    pub binary_bytes: usize,
    pub verify: VerifyStats,
}

/// `Program` を指定 OS ターゲットのスタンドアロン実行可能バイナリ（`ELF64` または `PE32+`）へ直接コンパイルする。
pub fn emit_native(program: &Program, target: TargetOs) -> R<Vec<u8>> {
    emit_native_with_stats(program, target).map(|(bin, _)| bin)
}

/// 統計情報・自己検算メトリクス付きでスタンドアロン実行可能バイナリを生成する。
pub fn emit_native_with_stats(
    program: &Program,
    target: TargetOs,
) -> R<(Vec<u8>, NativeCompileStats)> {
    if !program.externs.is_empty() {
        return Err(Error::new(format!(
            "extern 関数 {} はスタンドアロンネイティブバックエンドではサポートされません",
            program.externs[0].name
        )));
    }
    let entry_fn = program
        .entry
        .ok_or_else(|| Error::new("ネイティブ実行バイナリの生成には main 関数が必要です"))?;

    // 1. Core IR -> LIR ロワリング（ユーザー関数 + クロージャ/`with` サンク + エントリラッパ）
    let mut m = LowerModuleCtx::new(program);
    let mut lir_funcs = Vec::with_capacity(program.functions.len() + 40);

    lir_funcs.push(build_entry_wrapper(&mut m, entry_fn)?);
    for func in &program.functions {
        lir_funcs.push(LowerFnCtx::lower_user_fn(&mut m, func)?);
    }
    while let Some(thunk) = m.pending_thunks.pop_front() {
        lir_funcs.push(LowerFnCtx::lower_thunk(&mut m, &thunk)?);
    }

    // 2. ABI 非依存 LIR ランタイム補助関数群を合流
    let needs_net = program.native_http_handler.is_some();
    build_core_runtime_funcs(&m.syms, &m.pool, &mut lir_funcs);
    build_numeric_runtime_funcs(&m.syms, &m.pool, &mut lir_funcs);
    build_io_runtime_funcs(&m.syms, &m.pool, &mut lir_funcs);
    if needs_net {
        match target {
            TargetOs::LinuxX64 => build_linux_net_runtime_funcs(&m.syms, &m.pool, &mut lir_funcs),
            TargetOs::WindowsX64 => build_win_net_runtime_funcs(&m.syms, &m.pool, &mut lir_funcs),
        }
    }

    // 3. OS 固有極小プリミティブ出力 + 全 LIR 関数の Linear Scan 割り当て -> 独立自己検算 -> x86-64 機械語生成
    let mut code = CodeBuf::new();
    let entry_off = emit_os_primitives(&mut code, target, &m.syms, needs_net);

    let mut stats = NativeCompileStats::default();
    for lfn in &lir_funcs {
        let alloc = allocate_registers(lfn, target);
        verify_allocation(lfn, target, &alloc, &mut stats.verify)?;
        stats.total_spills += alloc.spill_count;
        stats.compiled_functions += 1;
        emit_function(&mut code, lfn, target, &alloc);
    }

    let rodata = m.pool.into_bytes();
    stats.text_bytes = code.bytes.len();
    stats.rodata_bytes = rodata.len();

    // 4. 外部リンカ不要の直接バイナリパッケージング（Linux ELF64 / Windows PE32+）
    let binary = match target {
        TargetOs::LinuxX64 => {
            build_linux_elf64(code, entry_off, &rodata, GlobalSlot::DATA_SECTION_SIZE)
        }
        TargetOs::WindowsX64 => build_windows_pe64_with_opts(
            code,
            entry_off,
            &rodata,
            GlobalSlot::DATA_SECTION_SIZE,
            needs_net,
        ),
    };
    stats.binary_bytes = binary.len();

    Ok((binary, stats))
}
