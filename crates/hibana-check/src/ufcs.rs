//! UFCS（Uniform Function Call Syntax）メソッド呼び出し解決。
//!
//! `x.f(a, b)` / `x.f<T>(a, b)` を以下の優先順で一意解決する：
//! 1. 組み込み `Ref<T>` の `.get()` / `.set(v)`、プリミティブ `.to_string()`、`String.contains(needle)`
//! 2. 型の関連関数 `Owner::f(x, ...)`（2 パス推論・明示型引数対応）および `impl Trait for Type` のトレイトメソッド
//! 3. 構造体の関数型フィールド呼び出し `s.cb(args...)`（`FieldGet` + `CallIndirect`）
//! 4. 呼び出し元モジュール `from_mod` で可視な自由関数 `f(x, ...)`（`x.f<T>(...)` 対応）
//! 5. 組み込み構造・文字列・UTF-8・浮動小数点プリミティブ
//! 6. 任意の型に対するフォールバック `.to_string()`

use crate::mono::{CheckedExpr, FnChecker};
use crate::refine::{cast_expr_rep, expr_to_block};
use crate::smt::SymTerm;
use crate::ty::{Ty, collect_type_facts};
use hibana_core::{CmpOp, Expr, ExprKind, Lit, PhysicalRep, TagArm};
use hibana_hir::{BuiltinCall, HirExpr, HirExprKind, HirType, ModuleId};
use hibana_span::{R, Span};
use std::rc::Rc;

impl<'g, 'a> FnChecker<'g, 'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn check_method_call(
        &mut self,
        from_mod: ModuleId,
        receiver: &HirExpr,
        method: &str,
        type_args: &[HirType],
        args: &[HirExpr],
        expected: Option<&Ty>,
        span: Span,
    ) -> R<CheckedExpr> {
        let c_recv = self.check_expr(receiver, None)?;

        // 1a. Ref<T> の組み込み .get() / .set(v)
        if matches!(c_recv.ty.unrefine(), Ty::Ref(_)) {
            if method == "get" && args.is_empty() {
                if !type_args.is_empty() {
                    return self.g.err("Ref::get に型引数は指定できません", span);
                }
                let full_args = vec![receiver.clone()];
                return self.check_builtin(&BuiltinCall::RefRead, &full_args, expected, span);
            }
            if method == "set" && args.len() == 1 {
                if !type_args.is_empty() {
                    return self.g.err("Ref::set に型引数は指定できません", span);
                }
                let full_args = vec![receiver.clone(), args[0].clone()];
                return self.check_builtin(&BuiltinCall::RefWrite, &full_args, expected, span);
            }
        }

        // 1b. プリミティブ型の .to_string()
        if method == "to_string"
            && args.is_empty()
            && type_args.is_empty()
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

        // 1c. String の .contains(needle)（std::contains(Vec<T>, T) と衝突させないため型指向解決）
        if method == "contains"
            && args.len() == 1
            && type_args.is_empty()
            && *c_recv.ty.unrefine() == Ty::Str
        {
            let full_args = vec![receiver.clone(), args[0].clone()];
            return self.check_builtin(&BuiltinCall::StrContains, &full_args, expected, span);
        }

        // 1d. 列挙型の組み込み `.tag()` / `.is('Variant')`（同名の明示関連関数が無い場合）
        if let Ty::Enum(eid, ref targs) = c_recv.ty.unrefine().clone()
            && self.g.find_assoc_fn_id(&c_recv.ty, method).is_none()
        {
            if method == "tag" && args.is_empty() {
                if !type_args.is_empty() {
                    return self.g.err(".tag() に型引数は指定できません", span);
                }
                let mono_en = self.g.ensure_mono_enum(eid, targs)?;
                let hen = self.g.enums_hir[&eid];
                let mut arms = Vec::with_capacity(mono_en.variants.len());
                for (v_idx, mv) in mono_en.variants.iter().enumerate() {
                    let bindings = mv
                        .fields
                        .iter()
                        .map(|(_, _, r)| (None, r.clone()))
                        .collect();
                    let s_expr = Expr::new(
                        ExprKind::Lit(Lit::Str(hen.variants[v_idx].name.clone())),
                        PhysicalRep::Str,
                        span,
                    );
                    arms.push(TagArm {
                        variant_index: v_idx,
                        bindings,
                        body: expr_to_block(s_expr, PhysicalRep::Str),
                    });
                }
                return Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::SwitchTag {
                            scrutinee: Box::new(c_recv.core),
                            enum_id: mono_en.core_id,
                            arms,
                            default: None,
                        },
                        PhysicalRep::Str,
                        span,
                    ),
                    ty: Ty::Str,
                    sym: SymTerm::VariantTag(Rc::new(c_recv.sym)),
                });
            }
            if method == "is" && args.len() == 1 {
                if !type_args.is_empty() {
                    return self.g.err(".is(...) に型引数は指定できません", span);
                }
                let HirExprKind::Str(ref target_vname) = args[0].kind else {
                    return self.g.err(
                        "列挙型の .is(...) にはバリアント名の文字列リテラルが必要です",
                        args[0].span,
                    );
                };
                let hen = self.g.enums_hir[&eid];
                let Some(v_idx) = hen.variants.iter().position(|v| v.name == *target_vname) else {
                    return self.g.err(
                        format!(
                            "列挙型 {} にバリアント '{target_vname}' はありません",
                            hen.name
                        ),
                        args[0].span,
                    );
                };
                let mono_en = self.g.ensure_mono_enum(eid, targs)?;
                let bindings = mono_en.variants[v_idx]
                    .fields
                    .iter()
                    .map(|(_, _, r)| (None, r.clone()))
                    .collect();
                let default = if mono_en.variants.len() <= 1 {
                    None
                } else {
                    Some(expr_to_block(
                        Expr::new(ExprKind::Lit(Lit::Bool(false)), PhysicalRep::Bool, span),
                        PhysicalRep::Bool,
                    ))
                };
                return Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::SwitchTag {
                            scrutinee: Box::new(c_recv.core),
                            enum_id: mono_en.core_id,
                            arms: vec![TagArm {
                                variant_index: v_idx,
                                bindings,
                                body: expr_to_block(
                                    Expr::new(
                                        ExprKind::Lit(Lit::Bool(true)),
                                        PhysicalRep::Bool,
                                        span,
                                    ),
                                    PhysicalRep::Bool,
                                ),
                            }],
                            default,
                        },
                        PhysicalRep::Bool,
                        span,
                    ),
                    ty: Ty::Bool,
                    sym: SymTerm::cmp(
                        CmpOp::Eq,
                        SymTerm::VariantTag(Rc::new(c_recv.sym)),
                        SymTerm::Str(target_vname.as_str().into()),
                    ),
                });
            }
        }

        // 2a. 型に属する関連関数 `Owner::method`（クロージャ 2 パス推論・明示型引数をすべて通す）
        if let Some(assoc_fid) = self.g.find_assoc_fn_id(&c_recv.ty, method) {
            let mut full_args = Vec::with_capacity(1 + args.len());
            full_args.push(receiver.clone());
            full_args.extend_from_slice(args);
            return self.check_call_fn(assoc_fid, type_args, &full_args, expected, span);
        }

        // 2b. `impl Trait for ReceiverType` のトレイトメソッド
        if type_args.is_empty()
            && let Some(sig) = self
                .g
                .resolve_trait_method_call(&c_recv.ty, method, expected, span)?
        {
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

        // 3. 構造体の関数型フィールド呼び出し `s.cb(args...)` -> `FieldGet` + `CallIndirect`
        if type_args.is_empty()
            && let Ty::Struct(sid, st_targs) = c_recv.ty.unrefine().clone()
        {
            let mono_st = self.g.ensure_mono_struct(sid, &st_targs)?;
            if let Some((field_index, (_, fty, frep))) = mono_st
                .fields
                .iter()
                .enumerate()
                .find(|(_, (fname, _, _))| fname == method)
                && let Ty::Fn {
                    params: p_tys,
                    ret: r_ty,
                    effects: fn_effs,
                    ..
                } = fty.unrefine().clone()
            {
                if args.len() != p_tys.len() {
                    return self
                        .g
                        .err("関数フィールド呼び出しの引数数が一致しません", span);
                }
                for eff in &fn_effs {
                    self.require_effect_inst(eff, span)?;
                }
                let PhysicalRep::Fn {
                    params: p_reps,
                    ret: r_rep,
                    ..
                } = frep.clone()
                else {
                    return self
                        .g
                        .err("内部エラー: 関数フィールドの物理表現が不正", span);
                };
                let field_expr = Expr::new(
                    ExprKind::FieldGet {
                        base: Box::new(c_recv.core),
                        struct_id: mono_st.core_id,
                        field_index,
                    },
                    frep.clone(),
                    span,
                );
                let mut core_args = Vec::with_capacity(args.len());
                for ((a, pty), prep) in args.iter().zip(&p_tys).zip(&p_reps) {
                    let ca = self.check_expr(a, Some(pty))?;
                    core_args.push(self.coerce_to(ca, pty, prep, a.span)?);
                }
                let sym = self.g.fresh_opaque();
                collect_type_facts(&r_ty, &sym, &mut self.facts);
                return Ok(CheckedExpr {
                    core: Expr::new(
                        ExprKind::CallIndirect {
                            callee: Box::new(field_expr),
                            args: core_args,
                        },
                        *r_rep,
                        span,
                    ),
                    ty: *r_ty,
                    sym,
                });
            }
        }

        // 4. 呼び出し元モジュール `from_mod` で可視な自由関数 UFCS: `x.f<T>(a, b)` -> `f<T>(x, a, b)`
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
                return self.check_call_fn(fid, type_args, &full_args, expected, span);
            }
        }

        // 5. 組み込みプリミティブ UFCS
        let builtin_opt = match method {
            "len" => Some(BuiltinCall::Len),
            "push" => Some(BuiltinCall::Push),
            "set_at" => Some(BuiltinCall::SetAt),
            "split" => Some(BuiltinCall::StrSplit),
            "slice" => Some(BuiltinCall::StrSlice),
            "starts_with" => Some(BuiltinCall::StrStartsWith),
            "ends_with" => Some(BuiltinCall::StrEndsWith),
            "str_contains" => Some(BuiltinCall::StrContains),
            "index_of" => Some(BuiltinCall::StrIndexOf),
            "chars" => Some(BuiltinCall::StrChars),
            "code" => Some(BuiltinCall::StrCode),
            "char_from_code" => Some(BuiltinCall::StrCharFromCode),
            "parse_int" => Some(BuiltinCall::StrParseInt),
            "parse_float" => Some(BuiltinCall::StrParseFloat),
            "to_utf8_bytes" => Some(BuiltinCall::StrToUtf8Bytes),
            "from_utf8_bytes" => Some(BuiltinCall::StrFromUtf8Bytes),
            "to_float" => Some(BuiltinCall::IntToFloat),
            "abs_float" => Some(BuiltinCall::FloatAbs),
            "sqrt" => Some(BuiltinCall::FloatSqrt),
            "floor" => Some(BuiltinCall::FloatFloor),
            "ceil" => Some(BuiltinCall::FloatCeil),
            "round" => Some(BuiltinCall::FloatRound),
            "bit_and" => Some(BuiltinCall::IntBitBin(hibana_hir::HirBitOp::And)),
            "bit_or" => Some(BuiltinCall::IntBitBin(hibana_hir::HirBitOp::Or)),
            "bit_xor" => Some(BuiltinCall::IntBitBin(hibana_hir::HirBitOp::Xor)),
            "bit_shl" => Some(BuiltinCall::IntBitBin(hibana_hir::HirBitOp::Shl)),
            "bit_shr" => Some(BuiltinCall::IntBitBin(hibana_hir::HirBitOp::ShrU)),
            "bit_sar" => Some(BuiltinCall::IntBitBin(hibana_hir::HirBitOp::Sar)),
            "wrapping_add" => Some(BuiltinCall::IntBitBin(hibana_hir::HirBitOp::WrappingAdd)),
            "wrapping_sub" => Some(BuiltinCall::IntBitBin(hibana_hir::HirBitOp::WrappingSub)),
            "wrapping_mul" => Some(BuiltinCall::IntBitBin(hibana_hir::HirBitOp::WrappingMul)),
            "bit_not" => Some(BuiltinCall::IntBitNot),
            "u8_mask" => Some(BuiltinCall::IntU8Mask),
            _ => None,
        };
        if let Some(b) = builtin_opt {
            if !type_args.is_empty() {
                return self.g.err(
                    format!("組み込みメソッド .{method} に型引数は指定できません"),
                    span,
                );
            }
            let mut full_args = Vec::with_capacity(1 + args.len());
            full_args.push(receiver.clone());
            full_args.extend_from_slice(args);
            return self.check_builtin(&b, &full_args, expected, span);
        }

        // 6. 任意の型に対するフォールバック .to_string()
        if method == "to_string" && args.is_empty() && type_args.is_empty() {
            let full_args = vec![receiver.clone()];
            return self.check_builtin(&BuiltinCall::ToString, &full_args, expected, span);
        }

        self.g
            .err(format!("未定義のメソッドまたは関数: {method}"), span)
    }
}
