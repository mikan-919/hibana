//! パス呼び出し（自由関数・構築子・関連関数・`Cap::op` ケイパビリティ操作・組み込みプリミティブ）の降下。

use super::{CtorRef, LowerCtx};
use crate::{
    BUILTIN_CONSOLE_TRAIT, BUILTIN_FAIL_TRAIT, BUILTIN_STDERR_TRAIT, BuiltinCall, HirBitOp,
    HirExpr, HirExprKind, HirNativeSysOp, HirType,
};
use hibana_span::{R, Span};
use hibana_syntax::lexer::SyntaxContext;
use hibana_syntax::{Expr, TypeExpr};

impl LowerCtx {
    pub(crate) fn lower_path_call(
        &mut self,
        path: &[String],
        ctx: SyntaxContext,
        type_args: &[TypeExpr],
        args: &[Expr],
        span: Span,
    ) -> R<HirExpr> {
        let from_mod = self.eff_mod(ctx);
        let mut htype_args = Vec::with_capacity(type_args.len());
        for ta in type_args {
            htype_args.push(self.lower_type(ta)?);
        }
        let hargs = self.lower_expr_list(args)?;

        if let [name] = path {
            if (self.in_verify_block || self.spec_only_mods.contains(&self.cur_mod))
                && matches!(name.as_str(), "assume" | "assert")
            {
                if name == "assume" && !self.in_verify_block {
                    return self.err("assume は verify ブロック内でのみ使用できます", span);
                }
                if !htype_args.is_empty() || hargs.len() != 1 {
                    return self.err(
                        format!("{name} は {name}(条件式) の形で 1 引数で呼び出してください"),
                        span,
                    );
                }
                let b = if name == "assume" {
                    BuiltinCall::VerifyAssume
                } else {
                    BuiltinCall::VerifyAssert
                };
                return Ok(HirExpr {
                    kind: HirExprKind::CallBuiltin {
                        builtin: b,
                        args: hargs,
                    },
                    span,
                });
            }
            if !self.in_verify_block && name == "assume" {
                return self.err("assume は verify ブロック内でのみ使用できます", span);
            }
            if name == "refine" {
                if htype_args.len() != 1 || hargs.len() != 1 {
                    return self.err("refine は refine<型>(値) の形で呼び出してください", span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallBuiltin {
                        builtin: BuiltinCall::Refine(Box::new(htype_args.pop().unwrap())),
                        args: hargs,
                    },
                    span,
                });
            }
            if name == "__json_to_value" && htype_args.len() == 1 && hargs.len() == 1 {
                return Ok(HirExpr {
                    kind: HirExprKind::CallBuiltin {
                        builtin: BuiltinCall::JsonToValue(Box::new(htype_args.pop().unwrap())),
                        args: hargs,
                    },
                    span,
                });
            }
            if name == "__json_from_value" && htype_args.len() == 1 && hargs.len() == 1 {
                return Ok(HirExpr {
                    kind: HirExprKind::CallBuiltin {
                        builtin: BuiltinCall::JsonFromValue(Box::new(htype_args.pop().unwrap())),
                        args: hargs,
                    },
                    span,
                });
            }
            if name == "__json_schema" && htype_args.len() == 1 && hargs.is_empty() {
                return Ok(HirExpr {
                    kind: HirExprKind::CallBuiltin {
                        builtin: BuiltinCall::JsonSchema(Box::new(htype_args.pop().unwrap())),
                        args: Vec::new(),
                    },
                    span,
                });
            }
            if htype_args.is_empty()
                && let Some((local_id, _)) = self.lookup_local(name, ctx)
            {
                return Ok(HirExpr {
                    kind: HirExprKind::CallIndirect {
                        callee: Box::new(HirExpr {
                            kind: HirExprKind::Local(local_id),
                            span,
                        }),
                        args: hargs,
                    },
                    span,
                });
            }
            if let Some(cref) = self.lookup_ctor_unqualified_ctx(ctx, name, span)? {
                return self.build_ctor_expr(cref, htype_args, hargs, span);
            }
            if let Some(&(fid, _)) = self.exports[&from_mod].fns.get(name) {
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: fid,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
            if let Some(cands) = self.imports[&from_mod].imported_fns.get(name) {
                if cands.len() > 1 {
                    return self.err(
                        format!("インポートされた関数 {name} が複数のモジュールにあり曖昧です"),
                        span,
                    );
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: cands[0].1,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
            if !htype_args.is_empty() {
                return self.err(
                    format!("組み込みまたは未定義の関数 {name} に型引数は指定できません"),
                    span,
                );
            }
            return self.lower_builtin_call(name, ctx, hargs, span);
        }

        if let Some(cref) = self.lookup_ctor_path_ctx(ctx, path, span)? {
            return self.build_ctor_expr(cref, htype_args, hargs, span);
        }

        if let [a, b] = path {
            if a == "Ref" {
                if self.in_verify_block || self.spec_only_mods.contains(&self.cur_mod) {
                    return self.err(
                        "verify ブロックおよび .spec.hb 仕様ファイル内では Ref による状態変更は使用できません",
                        span,
                    );
                }
                match b.as_str() {
                    "new" => {
                        return Ok(HirExpr {
                            kind: HirExprKind::CallBuiltin {
                                builtin: BuiltinCall::RefNew,
                                args: hargs,
                            },
                            span,
                        });
                    }
                    "get" => {
                        return Ok(HirExpr {
                            kind: HirExprKind::CallBuiltin {
                                builtin: BuiltinCall::RefRead,
                                args: hargs,
                            },
                            span,
                        });
                    }
                    "set" => {
                        return Ok(HirExpr {
                            kind: HirExprKind::CallBuiltin {
                                builtin: BuiltinCall::RefWrite,
                                args: hargs,
                            },
                            span,
                        });
                    }
                    "update" => {
                        if let Some(&(fid, _)) = self.exports[&self.std_mod_id]
                            .assoc_fns
                            .get(&("Ref".into(), "update".into()))
                        {
                            return Ok(HirExpr {
                                kind: HirExprKind::CallFn {
                                    callee: fid,
                                    type_args: htype_args,
                                    args: hargs,
                                },
                                span,
                            });
                        }
                    }
                    _ => {}
                }
            }
            if a == "Async" {
                match b.as_str() {
                    "sleep_ms" => {
                        return Ok(HirExpr {
                            kind: HirExprKind::CallBuiltin {
                                builtin: BuiltinCall::AsyncSleep,
                                args: hargs,
                            },
                            span,
                        });
                    }
                    "yield_now" => {
                        return Ok(HirExpr {
                            kind: HirExprKind::CallBuiltin {
                                builtin: BuiltinCall::AsyncYield,
                                args: hargs,
                            },
                            span,
                        });
                    }
                    _ => {
                        return self.err(
                            format!("ケイパビリティ Async に操作 {b} はありません"),
                            span,
                        );
                    }
                }
            }
            if a == "Fail" {
                if b == "fail" {
                    return Ok(HirExpr {
                        kind: HirExprKind::CallEffect {
                            trait_id: BUILTIN_FAIL_TRAIT,
                            type_args: htype_args,
                            alias: None,
                            method: "fail".into(),
                            args: hargs,
                        },
                        span,
                    });
                }
                return self.err(format!("ケイパビリティ Fail に操作 {b} はありません"), span);
            }

            if let Some(&(fid, _)) = self.exports[&from_mod]
                .assoc_fns
                .get(&(a.clone(), b.clone()))
            {
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: fid,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
            if let Some(cands) = self.imports[&from_mod]
                .imported_assoc_fns
                .get(&(a.clone(), b.clone()))
            {
                if cands.len() > 1 {
                    return self.err(
                        format!("関連関数 {a}::{b} が複数のモジュールにあり曖昧です"),
                        span,
                    );
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: cands[0].1,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
            if matches!(a.as_str(), "Option" | "Result")
                && let Some(&(fid, _)) = self.exports[&self.std_mod_id]
                    .assoc_fns
                    .get(&(a.clone(), b.clone()))
            {
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: fid,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
            if matches!(a.as_str(), "Console" | "Stderr")
                || self.exports[&from_mod].traits.contains_key(a)
                || self.imports[&from_mod].imported_traits.contains_key(a)
            {
                let (trait_id, _) = self.lookup_trait_def_ctx(ctx, None, a, span)?;
                if !self.trait_is_cap.get(&trait_id).copied().unwrap_or(false) {
                    return self.err(
                        format!(
                            "{a} は trait です。trait メソッドは UFCS（'x.{b}(...)'）で呼び出してください"
                        ),
                        span,
                    );
                }
                let has_m = self
                    .trait_methods
                    .get(&trait_id)
                    .is_some_and(|ms| ms.iter().any(|m| m == b));
                if !has_m {
                    return self.err(format!("ケイパビリティ {a} に操作 {b} はありません"), span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallEffect {
                        trait_id,
                        type_args: htype_args,
                        alias: None,
                        method: b.clone(),
                        args: hargs,
                    },
                    span,
                });
            }
            let target_id = match self.resolve_qualified_mod_from(from_mod, a, span) {
                Ok(tid) => tid,
                Err(e) => {
                    if matches!(
                        a.as_str(),
                        "int" | "float" | "bool" | "String" | "Vec" | "Option" | "Result"
                    ) || self.exports[&from_mod].types.contains_key(a)
                    {
                        return self.err(format!("型 {a} に関連関数 {b} はありません"), span);
                    }
                    return Err(e);
                }
            };
            if let Some(&(fid, is_pub)) = self.exports[&target_id].fns.get(b) {
                if target_id != from_mod && !is_pub {
                    return self.err(format!("関数 {a}::{b} は非公開です"), span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: fid,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
            return self.err(format!("未定義の関数: {a}::{b}"), span);
        }

        if let [mname, tname, fname] = path {
            let target_id = self.resolve_qualified_mod_from(from_mod, mname, span)?;
            if let Some(&(fid, is_pub)) = self.exports[&target_id]
                .assoc_fns
                .get(&(tname.clone(), fname.clone()))
            {
                if target_id != from_mod && !is_pub {
                    return self.err(format!("関数 {mname}::{tname}::{fname} は非公開です"), span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallFn {
                        callee: fid,
                        type_args: htype_args,
                        args: hargs,
                    },
                    span,
                });
            }
            if let Some(&(trait_id, is_pub, _)) = self.exports[&target_id].traits.get(tname) {
                if target_id != from_mod && !is_pub {
                    return self.err(
                        format!("ケイパビリティ {mname}::{tname} は非公開です"),
                        span,
                    );
                }
                if !self.trait_is_cap.get(&trait_id).copied().unwrap_or(false) {
                    return self.err(
                        format!(
                            "{mname}::{tname} は trait です。UFCS（'x.{fname}(...)'）で呼び出してください"
                        ),
                        span,
                    );
                }
                let has_m = self
                    .trait_methods
                    .get(&trait_id)
                    .is_some_and(|ms| ms.iter().any(|m| m == fname));
                if !has_m {
                    return self.err(
                        format!("ケイパビリティ {mname}::{tname} に操作 {fname} はありません"),
                        span,
                    );
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallEffect {
                        trait_id,
                        type_args: htype_args,
                        alias: None,
                        method: fname.clone(),
                        args: hargs,
                    },
                    span,
                });
            }
        }

        self.err(format!("未定義の呼び出し: {}", path.join("::")), span)
    }

    fn build_ctor_expr(
        &self,
        cref: CtorRef,
        type_args: Vec<HirType>,
        args: Vec<HirExpr>,
        span: Span,
    ) -> R<HirExpr> {
        match cref {
            CtorRef::TupleStruct {
                struct_id, arity, ..
            } => {
                if args.len() != arity {
                    return self.err("タプル構造体の引数数が一致しません", span);
                }
                let fields = args
                    .into_iter()
                    .enumerate()
                    .map(|(i, e)| (i.to_string(), e))
                    .collect();
                Ok(HirExpr {
                    kind: HirExprKind::StructLit {
                        struct_id,
                        type_args,
                        fields,
                    },
                    span,
                })
            }
            CtorRef::Variant {
                enum_id,
                variant_index,
                is_record,
                field_count,
                ..
            } => {
                if is_record {
                    return self.err("レコード構築子は { ... } で構築してください", span);
                }
                if args.len() != field_count {
                    return self.err("構築子の引数数が一致しません", span);
                }
                Ok(HirExpr {
                    kind: HirExprKind::EnumLit {
                        enum_id,
                        variant_index,
                        type_args,
                        fields: args,
                    },
                    span,
                })
            }
        }
    }

    fn lower_builtin_call(
        &mut self,
        name: &str,
        ctx: SyntaxContext,
        args: Vec<HirExpr>,
        span: Span,
    ) -> R<HirExpr> {
        let from_mod = self.eff_mod(ctx);
        if self.builtin_lib_mods.contains(&from_mod) {
            let internal_builtin = match name {
                "__int_to_float" => Some(BuiltinCall::IntToFloat),
                "__parse_int" => Some(BuiltinCall::StrParseInt),
                "__parse_float" => Some(BuiltinCall::StrParseFloat),
                "__char_from_code" => Some(BuiltinCall::StrCharFromCode),
                "__str_ends_with" => Some(BuiltinCall::StrEndsWith),
                "__str_contains" => Some(BuiltinCall::StrContains),
                "__str_index_of" => Some(BuiltinCall::StrIndexOf),
                "__to_utf8_bytes" => Some(BuiltinCall::StrToUtf8Bytes),
                "__from_utf8_bytes" => Some(BuiltinCall::StrFromUtf8Bytes),
                "__math_abs_float" => Some(BuiltinCall::FloatAbs),
                "__math_sqrt" => Some(BuiltinCall::FloatSqrt),
                "__math_floor" => Some(BuiltinCall::FloatFloor),
                "__math_ceil" => Some(BuiltinCall::FloatCeil),
                "__math_round" => Some(BuiltinCall::FloatRound),
                "__parallel_join" => Some(BuiltinCall::ParallelJoin),
                "__ref_get" => Some(BuiltinCall::RefRead),
                "__ref_set" => Some(BuiltinCall::RefWrite),
                "__int_bit_and" => Some(BuiltinCall::IntBitBin(HirBitOp::And)),
                "__int_bit_or" => Some(BuiltinCall::IntBitBin(HirBitOp::Or)),
                "__int_bit_xor" => Some(BuiltinCall::IntBitBin(HirBitOp::Xor)),
                "__int_bit_shl" => Some(BuiltinCall::IntBitBin(HirBitOp::Shl)),
                "__int_bit_shr" => Some(BuiltinCall::IntBitBin(HirBitOp::ShrU)),
                "__int_bit_sar" => Some(BuiltinCall::IntBitBin(HirBitOp::Sar)),
                "__int_wrapping_add" => Some(BuiltinCall::IntBitBin(HirBitOp::WrappingAdd)),
                "__int_wrapping_sub" => Some(BuiltinCall::IntBitBin(HirBitOp::WrappingSub)),
                "__int_wrapping_mul" => Some(BuiltinCall::IntBitBin(HirBitOp::WrappingMul)),
                "__int_bit_not" => Some(BuiltinCall::IntBitNot),
                "__u8_mask" => Some(BuiltinCall::IntU8Mask),
                "__buf_u64_new" => Some(BuiltinCall::NativeSys(HirNativeSysOp::BufU64New)),
                "__buf_u64_get" => Some(BuiltinCall::NativeSys(HirNativeSysOp::BufU64Get)),
                "__buf_u64_set" => Some(BuiltinCall::NativeSys(HirNativeSysOp::BufU64Set)),
                "__buf_u8_new" => Some(BuiltinCall::NativeSys(HirNativeSysOp::BufU8New)),
                "__buf_u8_get" => Some(BuiltinCall::NativeSys(HirNativeSysOp::BufU8Get)),
                "__buf_u8_set" => Some(BuiltinCall::NativeSys(HirNativeSysOp::BufU8Set)),
                "__buf_u8_to_vec" => Some(BuiltinCall::NativeSys(HirNativeSysOp::BufU8ToVec)),
                "__vec_u8_at" => Some(BuiltinCall::NativeSys(HirNativeSysOp::VecU8At)),
                "__vec_u8_slice" => Some(BuiltinCall::NativeSys(HirNativeSysOp::VecU8Slice)),
                "__vec_u8_concat" => Some(BuiltinCall::NativeSys(HirNativeSysOp::VecU8Concat)),
                "__linux_getrandom" => Some(BuiltinCall::NativeSys(HirNativeSysOp::LinuxGetRandom)),
                "__linux_unix_time" => Some(BuiltinCall::NativeSys(HirNativeSysOp::LinuxUnixTime)),
                "__linux_read_file_opt" => {
                    Some(BuiltinCall::NativeSys(HirNativeSysOp::LinuxReadFile))
                }
                "__linux_env_opt" => Some(BuiltinCall::NativeSys(HirNativeSysOp::LinuxEnvVar)),
                "__linux_udp_exchange" => {
                    Some(BuiltinCall::NativeSys(HirNativeSysOp::LinuxUdpQuery))
                }
                "__linux_tcp_connect" => {
                    Some(BuiltinCall::NativeSys(HirNativeSysOp::LinuxTcpConnect))
                }
                "__linux_tcp_write_all" => {
                    Some(BuiltinCall::NativeSys(HirNativeSysOp::LinuxTcpWrite))
                }
                "__linux_tcp_read" => Some(BuiltinCall::NativeSys(HirNativeSysOp::LinuxTcpRead)),
                "__linux_tcp_close" => Some(BuiltinCall::NativeSys(HirNativeSysOp::LinuxTcpClose)),
                "__win_http_raw" => Some(BuiltinCall::NativeSys(HirNativeSysOp::WinHttpRaw)),
                _ => None,
            };
            if let Some(builtin) = internal_builtin {
                return Ok(HirExpr {
                    kind: HirExprKind::CallBuiltin { builtin, args },
                    span,
                });
            }
        }

        if matches!(
            name,
            "parse_int"
                | "parse_float"
                | "to_float"
                | "abs"
                | "char_from_code"
                | "ends_with"
                | "str_contains"
                | "index_of"
                | "replace"
                | "join_str"
                | "to_utf8_bytes"
                | "from_utf8_bytes"
                | "bit_and"
                | "bit_or"
                | "bit_xor"
                | "bit_not"
                | "bit_shl"
                | "bit_shr"
                | "bit_sar"
                | "wrapping_add"
                | "wrapping_sub"
                | "wrapping_mul"
                | "u8_mask"
        ) && let Some(&(fid, _)) = self.exports[&self.std_mod_id].fns.get(name)
        {
            return Ok(HirExpr {
                kind: HirExprKind::CallFn {
                    callee: fid,
                    type_args: Vec::new(),
                    args,
                },
                span,
            });
        }

        let builtin = match name {
            "println" => {
                if args.len() != 1 {
                    return self.err("println の引数は 1 個です", span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallEffect {
                        trait_id: BUILTIN_CONSOLE_TRAIT,
                        type_args: Vec::new(),
                        alias: None,
                        method: "println".into(),
                        args,
                    },
                    span,
                });
            }
            "eprintln" => {
                if args.len() != 1 {
                    return self.err("eprintln の引数は 1 個です", span);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::CallEffect {
                        trait_id: BUILTIN_STDERR_TRAIT,
                        type_args: Vec::new(),
                        alias: None,
                        method: "eprintln".into(),
                        args,
                    },
                    span,
                });
            }
            "put" => {
                if args.len() != 1 {
                    return self.err("put の引数は 1 個です", span);
                }
                let to_str = HirExpr {
                    kind: HirExprKind::CallBuiltin {
                        builtin: BuiltinCall::ToString,
                        args,
                    },
                    span,
                };
                return Ok(HirExpr {
                    kind: HirExprKind::CallEffect {
                        trait_id: BUILTIN_CONSOLE_TRAIT,
                        type_args: Vec::new(),
                        alias: None,
                        method: "println".into(),
                        args: vec![to_str],
                    },
                    span,
                });
            }
            "eput" => {
                if args.len() != 1 {
                    return self.err("eput の引数は 1 個です", span);
                }
                let to_str = HirExpr {
                    kind: HirExprKind::CallBuiltin {
                        builtin: BuiltinCall::ToString,
                        args,
                    },
                    span,
                };
                return Ok(HirExpr {
                    kind: HirExprKind::CallEffect {
                        trait_id: BUILTIN_STDERR_TRAIT,
                        type_args: Vec::new(),
                        alias: None,
                        method: "eprintln".into(),
                        args: vec![to_str],
                    },
                    span,
                });
            }
            "len" => Some(BuiltinCall::Len),
            "push" => Some(BuiltinCall::Push),
            "set_at" => Some(BuiltinCall::SetAt),
            "panic" => Some(BuiltinCall::Panic),
            "split" => Some(BuiltinCall::StrSplit),
            "slice" => Some(BuiltinCall::StrSlice),
            "starts_with" => Some(BuiltinCall::StrStartsWith),
            "chars" => Some(BuiltinCall::StrChars),
            "code" => Some(BuiltinCall::StrCode),
            "all" => Some(BuiltinCall::ParallelAll),
            "new_ref" | "ref" => {
                return self.err(
                    "v0.3 では new_ref/ref は廃止されました。'Ref::new(初期値)' を使ってください",
                    span,
                );
            }
            "read" => {
                return self.err(
                    "v0.3 では read(cell) は廃止されました。'cell.get()' を使ってください",
                    span,
                );
            }
            "write" => {
                return self.err(
                    "v0.3 では write(cell, val) は廃止されました。'cell.set(val)' を使ってください",
                    span,
                );
            }
            "sleep_ms" | "yield_now" => {
                return self.err(
                    format!("v0.3 では 'Async::{name}(...)' で呼び出してください"),
                    span,
                );
            }
            _ => None,
        };
        if let Some(b) = builtin {
            return Ok(HirExpr {
                kind: HirExprKind::CallBuiltin { builtin: b, args },
                span,
            });
        }

        if !self.builtin_lib_mods.contains(&from_mod) {
            for (&mid, exp) in &self.exports {
                if mid != from_mod
                    && !self.builtin_lib_mods.contains(&mid)
                    && let Some(&(_, is_pub)) = exp.fns.get(name)
                    && !is_pub
                {
                    return self.err(format!("関数 {name} は非公開です"), span);
                }
            }
        }

        self.err(
            format!(
                "未定義の関数: {name}（capability 操作は 'Cap::{name}(...)' で呼び出してください）"
            ),
            span,
        )
    }
}
