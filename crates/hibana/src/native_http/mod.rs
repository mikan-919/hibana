//! ネイティブターゲット（Linux 静的 ELF64 / Windows PE32+）向け内蔵 HTTP / HTTPS ランタイム統合。

mod linux_aead;
mod linux_curve_rsa;
mod linux_dns;
mod linux_ecc;
mod linux_http;
mod linux_tls_http;
mod linux_x509;
mod win_rt;

use hibana_check::CheckOptions;
use hibana_core::{Block, Expr, ExprKind, FnId, Program, Stmt};
use hibana_hir::ENTRY_MODULE;
use hibana_native::TargetOs;
use hibana_span::{Error, R};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::OnceLock;

static LINUX_RT_CACHE: OnceLock<Result<(Program, FnId), String>> = OnceLock::new();
static WIN_RT_CACHE: OnceLock<Result<(Program, FnId), String>> = OnceLock::new();

/// `core` が `Http::send` を使用している場合、ターゲット OS 向け内蔵 HTTP/TLS ランタイムをマージして接続する。
pub(crate) fn attach_native_http_runtime(core: &mut Program, target: TargetOs) -> R<()> {
    if !core.uses_http_send() {
        return Ok(());
    }
    let cached = match target {
        TargetOs::LinuxX64 => LINUX_RT_CACHE.get_or_init(|| {
            let src = format!(
                "{}\n{}\n{}\n{}\n{}\n{}\n{}",
                linux_dns::LINUX_RT_DNS,
                linux_aead::LINUX_RT_AEAD,
                linux_curve_rsa::LINUX_RT_CURVE_RSA,
                linux_ecc::LINUX_RT_ECC,
                linux_x509::LINUX_RT_X509,
                linux_tls_http::LINUX_RT_TLS_HTTP,
                linux_http::LINUX_RT_HTTP,
            );
            compile_builtin_rt(&src, "native_http_send").map_err(|e| e.to_string())
        }),
        TargetOs::WindowsX64 => WIN_RT_CACHE.get_or_init(|| {
            compile_builtin_rt(win_rt::WIN_HTTPS_RT_SOURCE, "native_http_send")
                .map_err(|e| e.to_string())
        }),
    };
    let (rt_prog, rt_entry) = cached
        .as_ref()
        .map_err(|msg| Error::new(format!("内蔵 HTTP ランタイムコンパイル失敗: {msg}")))?;
    let merged_entry = core.merge_helper_program(rt_prog, *rt_entry);
    core.native_http_handler = Some(merged_entry);
    hibana_core::validate::validate_program(core)?;
    Ok(())
}

fn compile_builtin_rt(src: &str, entry_name: &str) -> R<(Program, FnId)> {
    let hir = hibana_hir::load_and_lower_builtin_runtime(src)?;
    let opts = CheckOptions {
        library_mode: true,
        ..CheckOptions::default()
    };
    let (mut prog, fn_map) = crate::lower_hir_to_opt_core(&hir, opts)?;
    let hir_fid = hir
        .functions
        .iter()
        .find(|f| f.module == ENTRY_MODULE && f.name == entry_name)
        .map(|f| f.id)
        .ok_or_else(|| {
            Error::new(format!(
                "内蔵ランタイム関数 `{entry_name}` が見つかりません"
            ))
        })?;
    let core_fid = *fn_map.get(&hir_fid).ok_or_else(|| {
        Error::new(format!(
            "内蔵ランタイム関数 `{entry_name}` が単相化されませんでした"
        ))
    })?;
    prune_unreachable_fns(&mut prog, core_fid);
    hibana_core::validate::validate_program(&prog)?;
    Ok((prog, core_fid))
}

fn prune_unreachable_fns(prog: &mut Program, root: FnId) {
    let by_id: HashMap<FnId, _> = prog.functions.iter().map(|f| (f.id, f)).collect();
    let mut keep = HashSet::new();
    let mut q = VecDeque::new();
    keep.insert(root);
    q.push_back(root);
    while let Some(fid) = q.pop_front() {
        if let Some(func) = by_id.get(&fid) {
            let mut callees = Vec::new();
            collect_callees_block(&func.body, &mut callees);
            for callee in callees {
                if keep.insert(callee) {
                    q.push_back(callee);
                }
            }
        }
    }
    prog.functions.retain(|f| keep.contains(&f.id));
}

fn collect_callees_block(b: &Block, out: &mut Vec<FnId>) {
    for s in &b.stmts {
        match s {
            Stmt::Let { init: e, .. }
            | Stmt::Assign { value: e, .. }
            | Stmt::Return { value: Some(e), .. }
            | Stmt::Expr(e) => collect_callees_expr(e, out),
            Stmt::While { cond, body, .. } => {
                collect_callees_expr(cond, out);
                collect_callees_block(body, out);
            }
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }
    if let Some(t) = &b.tail {
        collect_callees_expr(t, out);
    }
}

fn collect_callees_expr(e: &Expr, out: &mut Vec<FnId>) {
    match &e.kind {
        ExprKind::CallDirect { callee, args } => {
            out.push(*callee);
            for a in args {
                collect_callees_expr(a, out);
            }
        }
        ExprKind::Handle { arms, body, .. } => {
            for a in arms {
                for (_, _, _, ce) in &a.captures {
                    collect_callees_expr(ce, out);
                }
                collect_callees_block(&a.body, out);
            }
            collect_callees_block(body, out);
        }
        ExprKind::Closure { captures, body, .. } => {
            for (_, _, _, ce) in captures {
                collect_callees_expr(ce, out);
            }
            collect_callees_block(body, out);
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_callees_expr(cond, out);
            collect_callees_block(then_branch, out);
            if let Some(eb) = else_branch {
                collect_callees_block(eb, out);
            }
        }
        ExprKind::SwitchTag {
            scrutinee,
            arms,
            default,
            ..
        } => {
            collect_callees_expr(scrutinee, out);
            for a in arms {
                collect_callees_block(&a.body, out);
            }
            if let Some(d) = default {
                collect_callees_block(d, out);
            }
        }
        ExprKind::Block(b) => collect_callees_block(b, out),
        ExprKind::Lit(_) | ExprKind::Local(_) | ExprKind::AsyncYield => {}
        ExprKind::IntCast { expr: x, .. }
        | ExprKind::IntNeg { expr: x, .. }
        | ExprKind::IntBitNot(x)
        | ExprKind::IntU8Mask(x)
        | ExprKind::FloatNeg(x)
        | ExprKind::Not(x)
        | ExprKind::ToString(x)
        | ExprKind::StrChars(x)
        | ExprKind::StrCode(x)
        | ExprKind::StrCharFromCode { code: x, .. }
        | ExprKind::StrParseInt { s: x, .. }
        | ExprKind::StrParseFloat { s: x, .. }
        | ExprKind::StrToUtf8Bytes(x)
        | ExprKind::StrFromUtf8Bytes { bytes: x, .. }
        | ExprKind::IntToFloat(x)
        | ExprKind::FloatAbs(x)
        | ExprKind::FloatSqrt(x)
        | ExprKind::FloatFloor(x)
        | ExprKind::FloatCeil(x)
        | ExprKind::FloatRound(x)
        | ExprKind::RefNew(x)
        | ExprKind::RefGet(x)
        | ExprKind::VecLen(x)
        | ExprKind::StrLen(x)
        | ExprKind::FieldGet { base: x, .. }
        | ExprKind::AsyncSleep(x)
        | ExprKind::ParallelAll { jobs: x, .. }
        | ExprKind::Exit { value: x, .. }
        | ExprKind::Panic(x) => collect_callees_expr(x, out),
        ExprKind::IntBin { lhs: a, rhs: b, .. }
        | ExprKind::IntBitBin { lhs: a, rhs: b, .. }
        | ExprKind::FloatBin { lhs: a, rhs: b, .. }
        | ExprKind::IntPow { lhs: a, rhs: b, .. }
        | ExprKind::FloatPow { lhs: a, rhs: b }
        | ExprKind::IntCmp { lhs: a, rhs: b, .. }
        | ExprKind::FloatCmp { lhs: a, rhs: b, .. }
        | ExprKind::BoolEq { lhs: a, rhs: b, .. }
        | ExprKind::StrCmp { lhs: a, rhs: b, .. }
        | ExprKind::DeepEq { lhs: a, rhs: b, .. }
        | ExprKind::And(a, b)
        | ExprKind::Or(a, b)
        | ExprKind::StrConcat(a, b)
        | ExprKind::StrSplit { s: a, sep: b }
        | ExprKind::StrStartsWith { s: a, prefix: b }
        | ExprKind::StrEndsWith { s: a, suffix: b }
        | ExprKind::StrContains { s: a, needle: b }
        | ExprKind::StrIndexOf {
            s: a, needle: b, ..
        }
        | ExprKind::RefSet { cell: a, value: b }
        | ExprKind::VecGet {
            vec: a, index: b, ..
        }
        | ExprKind::VecPush { vec: a, elem: b } => {
            collect_callees_expr(a, out);
            collect_callees_expr(b, out);
        }
        ExprKind::StrSlice {
            s: a,
            start: b,
            end: c,
        }
        | ExprKind::VecSet {
            vec: a,
            index: b,
            elem: c,
            ..
        }
        | ExprKind::ParallelJoin {
            left: a,
            right: b,
            combine: c,
        } => {
            collect_callees_expr(a, out);
            collect_callees_expr(b, out);
            collect_callees_expr(c, out);
        }
        ExprKind::VecLit { elems: xs, .. }
        | ExprKind::StructLit { fields: xs, .. }
        | ExprKind::EnumLit { fields: xs, .. }
        | ExprKind::CallExtern { args: xs, .. }
        | ExprKind::Perform { args: xs, .. }
        | ExprKind::NativeSys { args: xs, .. } => {
            for x in xs {
                collect_callees_expr(x, out);
            }
        }
        ExprKind::CallIndirect { callee, args } => {
            collect_callees_expr(callee, out);
            for a in args {
                collect_callees_expr(a, out);
            }
        }
    }
}
