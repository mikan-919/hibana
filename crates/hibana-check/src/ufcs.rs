//! UFCS（Uniform Function Call Syntax）メソッド呼び出し解決。
//!
//! `x.f(a, b)` を以下の優先順で一意解決する：
//! 1. 組み込み `Ref<T>` の `.get()` / `.set(v)`、およびプリミティブ型の `.to_string()`
//! 2. 型の関連関数 `Owner::f(x, ...)` および `impl Trait for Type` のトレイトメソッド
//! 3. 呼び出し元モジュール `from_mod` で可視な自由関数 `f(x, ...)`（`std` の `map`, `filter`, `fold` 等を含む）
//! 4. 組み込み構造・文字列・浮動小数点プリミティブ（`len`, `push`, `set_at`, `split`, `slice`, `starts_with`, `chars`, `code`, `parse_int`, `sqrt`, `floor`）
//! 5. 任意の型に対するフォールバック `.to_string()`

use crate::mono::{CheckedExpr, FnChecker};
use crate::refine::cast_expr_rep;
use crate::ty::{Ty, collect_type_facts};
use hibana_core::{Expr, ExprKind, PhysicalRep};
use hibana_hir::{BuiltinCall, HirExpr, ModuleId};
use hibana_span::{R, Span};

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_method_call(
        &mut self,
        from_mod: ModuleId,
        receiver: &HirExpr,
        method: &str,
        args: &[HirExpr],
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let c_recv = self.check_expr(receiver, None)?;

        // 1a. Ref<T> の組み込み .get() / .set(v)
        if matches!(c_recv.ty.unrefine(), Ty::Ref(_)) {
            if method == "get" && args.is_empty() {
                let full_args = vec![receiver.clone()];
                return self.check_builtin(&BuiltinCall::RefRead, &full_args, expected, span);
            }
            if method == "set" && args.len() == 1 {
                let full_args = vec![receiver.clone(), args[0].clone()];
                return self.check_builtin(&BuiltinCall::RefWrite, &full_args, expected, span);
            }
        }

        // 1b. プリミティブ型の .to_string()
        if method == "to_string"
            && args.is_empty()
            && matches!(
                c_recv.ty.unrefine(),
                Ty::Int | Ty::Float | Ty::Bool | Ty::Str | Ty::Unit
            )
        {
            return Ok(CheckedExpr {
                core: Expr::new(
                    ExprKind::ToString(Box::new(c_recv.core)),
                    PhysicalRep::Str,
                    span,
                ),
                ty: Ty::Str,
                sym: self.g.fresh_opaque(),
            });
        }

        // 2. 関連関数 `Owner::method` または `impl Trait for ReceiverType`
        if let Some(sig) = self
            .g
            .resolve_method_call(&c_recv.ty, method, expected, span)?
        {
            // 高階関連関数（`Ref::update` のように効果多相やクロージャ引数を持つ関数）は
            // 関連関数 ID を直接 `check_call_fn` に委譲して 2 パス推論を通す
            if let Some(assoc_fid) = self.g.find_assoc_fn_id(&c_recv.ty, method) {
                let mut full_args = Vec::with_capacity(1 + args.len());
                full_args.push(receiver.clone());
                full_args.extend_from_slice(args);
                return self.check_call_fn(assoc_fid, &[], &full_args, expected, span);
            }

            if 1 + args.len() != sig.param_tys.len() {
                return self.g.err("メソッドの引数数が一致しません", span);
            }
            for eff in &sig.effects {
                self.require_effect_inst(eff, span)?;
            }
            let mut core_args = Vec::with_capacity(1 + args.len());
            core_args.push(cast_expr_rep(
                c_recv.core,
                &sig.param_reps[0],
                receiver.span,
            ));
            for (i, a) in args.iter().enumerate() {
                let pty = &sig.param_tys[1 + i];
                let prep = &sig.param_reps[1 + i];
                let ca = self.check_expr(a, Some(pty))?;
                core_args.push(self.coerce_to(ca, pty, prep, a.span)?);
            }
            let sym = self.g.fresh_opaque();
            collect_type_facts(&sig.ret_ty, &sym, &mut self.facts);
            return Ok(CheckedExpr {
                core: Expr::new(
                    ExprKind::CallDirect {
                        callee: sig.core_id,
                        args: core_args,
                    },
                    sig.ret_rep,
                    span,
                ),
                ty: sig.ret_ty,
                sym,
            });
        }

        // 3. 呼び出し元モジュール `from_mod` で可視な自由関数 UFCS: `x.f(a, b)` -> `f(x, a, b)`
        if let Some(cands) = self
            .g
            .visible_fns
            .get(&(from_mod, method.to_string()))
            .copied()
        {
            if cands.len() > 1 {
                return self.g.err(
                    format!(
                        "メソッド形式 .{method}(...) に対応する自由関数が複数あり曖昧です。モジュール修飾で呼び出してください"
                    ),
                    span,
                );
            }
            if let Some(&fid) = cands.first() {
                let mut full_args = Vec::with_capacity(1 + args.len());
                full_args.push(receiver.clone());
                full_args.extend_from_slice(args);
                return self.check_call_fn(fid, &[], &full_args, expected, span);
            }
        }

        // 4. 組み込みプリミティブ UFCS
        let builtin_opt = match method {
            "len" => Some(BuiltinCall::Len),
            "push" => Some(BuiltinCall::Push),
            "set_at" => Some(BuiltinCall::SetAt),
            "split" => Some(BuiltinCall::StrSplit),
            "slice" => Some(BuiltinCall::StrSlice),
            "starts_with" => Some(BuiltinCall::StrStartsWith),
            "chars" => Some(BuiltinCall::StrChars),
            "code" => Some(BuiltinCall::StrCode),
            "parse_int" => Some(BuiltinCall::StrParseInt),
            "sqrt" => Some(BuiltinCall::FloatSqrt),
            "floor" => Some(BuiltinCall::FloatFloor),
            _ => None,
        };
        if let Some(b) = builtin_opt {
            let mut full_args = Vec::with_capacity(1 + args.len());
            full_args.push(receiver.clone());
            full_args.extend_from_slice(args);
            return self.check_builtin(&b, &full_args, expected, span);
        }

        // 5. 任意の型に対するフォールバック .to_string()
        if method == "to_string" && args.is_empty() {
            let full_args = vec![receiver.clone()];
            return self.check_builtin(&BuiltinCall::ToString, &full_args, expected, span);
        }

        self.g
            .err(format!("未定義のメソッドまたは関数: {method}"), span)
    }
}
