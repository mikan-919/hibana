//! 外部関数境界（`extern`）と実行時細分化検査 `refine<T>(value) -> Result<T, String>` の展開。

use crate::mono::{CheckedExpr, FnChecker};
use crate::refine::{cast_expr_rep, expr_to_block};
use crate::smt::{SymTerm, SymVar};
use crate::ty::{Ty, collect_type_facts};
use hibana_core::{
    Block, CmpOp, Expr, ExprKind, ExternFnDef, ExternFnId, IntRep, Lit, LocalId, NativeSysOp,
    PhysicalRep, Stmt,
};
use hibana_hir::{HirExpr, HirExternFnId, HirNativeSysOp, HirType};
use hibana_span::{R, Span};
use std::collections::HashMap;

impl<'g, 'a> FnChecker<'g, 'a> {
    pub(crate) fn check_extern_builtin(
        &mut self,
        ext_id: HirExternFnId,
        args: &[HirExpr],
        span: Span,
    ) -> R<CheckedExpr> {
        let ext = self.g.externs_hir[&ext_id];
        let mut core_args = Vec::with_capacity(args.len());
        let mut param_reps = Vec::with_capacity(args.len());
        for a in args {
            let ca = self.check_expr(a, None)?;
            param_reps.push(ca.core.rep.clone());
            core_args.push(ca.core);
        }
        let ret_ty = self.ret_ty.clone();
        // 外部境界からは未検証の整数が返りうるため、物理受け口は基底幅（Int なら Int64）で受け取ってから必要なら契約検査・縮小する
        let raw_ret_rep = self.g.physical_rep_of_ty(ret_ty.unrefine(), &[])?;
        let core_ext_id = if let Some(&cid) = self.g.extern_map.get(&ext_id) {
            cid
        } else {
            let cid = ExternFnId(self.g.core_externs.len() as u32);
            self.g.extern_map.insert(ext_id, cid);
            self.g.core_externs.push(ExternFnDef {
                id: cid,
                module: ext.js_module.clone(),
                name: ext.js_name.clone(),
                params: param_reps,
                ret: raw_ret_rep.clone(),
                is_async: ext.is_async,
            });
            cid
        };
        let raw_call = Expr::new(
            ExprKind::CallExtern {
                extern_id: core_ext_id,
                args: core_args,
            },
            raw_ret_rep.clone(),
            span,
        );
        let res_sym = self.g.fresh_opaque();
        collect_type_facts(&ret_ty, &res_sym, &mut self.facts);

        // 戻り値に細分化述語が付いている場合、外部ホストからの戻り値を境界で実行時検証してから狭小表現へキャストする
        if matches!(ret_ty, Ty::Refine { .. }) {
            let tmp_local = self.g.fresh_core_local();
            let mut sym_to_local: HashMap<SymVar, (LocalId, PhysicalRep)> = HashMap::new();
            for entry in self.locals.values() {
                if let SymTerm::Var(sv) | SymTerm::FloatVar(sv) = entry.sym {
                    sym_to_local.insert(sv, (entry.core_id, entry.rep.clone()));
                }
            }
            let mut cond_opt: Option<Expr> = None;
            let mut cur = &ret_ty;
            while let Ty::Refine { base, binder, pred } = cur {
                let one = self.g.build_runtime_pred_expr(
                    pred,
                    *binder,
                    tmp_local,
                    &raw_ret_rep,
                    &sym_to_local,
                    span,
                )?;
                cond_opt = Some(match cond_opt {
                    None => one,
                    Some(prev) => Expr::new(
                        ExprKind::And(Box::new(prev), Box::new(one)),
                        PhysicalRep::Bool,
                        span,
                    ),
                });
                cur = base;
            }
            let target_rep = self.ret_rep.clone();
            let ok_val = cast_expr_rep(
                Expr::new(ExprKind::Local(tmp_local), raw_ret_rep.clone(), span),
                &target_rep,
                span,
            );
            let fail_expr = Expr::new(
                ExprKind::Panic(Box::new(Expr::new(
                    ExprKind::Lit(Lit::Str(
                        "外部関数の戻り値が細分化型の条件を満たしません".into(),
                    )),
                    PhysicalRep::Str,
                    span,
                ))),
                PhysicalRep::Never,
                span,
            );
            let guarded = Expr::new(
                ExprKind::If {
                    cond: Box::new(cond_opt.unwrap()),
                    then_branch: expr_to_block(ok_val, target_rep.clone()),
                    else_branch: Some(expr_to_block(fail_expr, PhysicalRep::Never)),
                },
                target_rep.clone(),
                span,
            );
            return Ok(CheckedExpr {
                core: Expr::new(
                    ExprKind::Block(Block {
                        stmts: vec![Stmt::Let {
                            id: tmp_local,
                            name: "$ext_ret".into(),
                            mutable: false,
                            rep: raw_ret_rep,
                            init: raw_call,
                            span,
                        }],
                        tail: Some(Box::new(guarded)),
                        rep: target_rep.clone(),
                    }),
                    target_rep,
                    span,
                ),
                ty: ret_ty,
                sym: res_sym,
            });
        }

        Ok(CheckedExpr {
            core: raw_call,
            ty: ret_ty,
            sym: res_sym,
        })
    }

    /// 実行時細分化検査 `refine<T>(value) -> Result<T, String>` を Core IR の分岐へ展開する。
    pub(crate) fn check_runtime_refine(
        &mut self,
        target_hty: &HirType,
        arg_expr: &HirExpr,
        span: Span,
    ) -> R<CheckedExpr> {
        let mut snap_stmts = Vec::new();
        let mut sym_to_local: HashMap<SymVar, (LocalId, PhysicalRep)> = HashMap::new();
        for entry in self.locals.values() {
            if let SymTerm::Var(sv) | SymTerm::FloatVar(sv) = entry.sym {
                if entry.mutable {
                    let snap_id = self.g.fresh_core_local();
                    snap_stmts.push(Stmt::Let {
                        id: snap_id,
                        name: format!("$snap_{}", entry.name),
                        mutable: false,
                        rep: entry.rep.clone(),
                        init: Expr::new(ExprKind::Local(entry.core_id), entry.rep.clone(), span),
                        span,
                    });
                    sym_to_local.insert(sv, (snap_id, entry.rep.clone()));
                } else {
                    sym_to_local.insert(sv, (entry.core_id, entry.rep.clone()));
                }
            }
        }

        let target_ty = self.resolve_local_type(target_hty)?;
        let target_rep = self.g.physical_rep_of_ty(&target_ty, &self.facts)?;
        let c_val = self.check_expr(arg_expr, None)?;
        self.g
            .verify_base_compatible(c_val.ty.unrefine(), target_ty.unrefine(), arg_expr.span)?;

        let val_local = self.g.fresh_core_local();
        let val_rep = c_val.core.rep.clone();
        snap_stmts.push(Stmt::Let {
            id: val_local,
            name: "$refine_v".into(),
            mutable: false,
            rep: val_rep.clone(),
            init: c_val.core,
            span: arg_expr.span,
        });

        let mut cond_opt: Option<Expr> = None;
        let mut cur = &target_ty;
        while let Ty::Refine { base, binder, pred } = cur {
            let one = self.g.build_runtime_pred_expr(
                pred,
                *binder,
                val_local,
                &val_rep,
                &sym_to_local,
                span,
            )?;
            cond_opt = Some(match cond_opt {
                None => one,
                Some(prev) => Expr::new(
                    ExprKind::And(Box::new(prev), Box::new(one)),
                    PhysicalRep::Bool,
                    span,
                ),
            });
            cur = base;
        }
        let cond_expr = cond_opt
            .unwrap_or_else(|| Expr::new(ExprKind::Lit(Lit::Bool(true)), PhysicalRep::Bool, span));

        let res_enum_id = self.g.hir.result_enum;
        let res_targs = vec![target_ty.clone(), Ty::Str];
        let mono_res = self.g.ensure_mono_enum(res_enum_id, &res_targs)?;
        let res_rep = PhysicalRep::Enum(mono_res.core_id);

        let ok_payload = self.g.coerce_expr_rep(
            Expr::new(ExprKind::Local(val_local), val_rep, span),
            &target_rep,
            span,
        );
        let ok_payload =
            self.g
                .coerce_expr_rep(ok_payload, &mono_res.variants[0].fields[0].2, span);
        let ok_expr = Expr::new(
            ExprKind::EnumLit {
                enum_id: mono_res.core_id,
                variant_index: 0,
                fields: vec![ok_payload],
            },
            res_rep.clone(),
            span,
        );
        let err_expr = Expr::new(
            ExprKind::EnumLit {
                enum_id: mono_res.core_id,
                variant_index: 1,
                fields: vec![Expr::new(
                    ExprKind::Lit(Lit::Str("細分化型の条件を満たさない".into())),
                    PhysicalRep::Str,
                    span,
                )],
            },
            res_rep.clone(),
            span,
        );
        let branch = Expr::new(
            ExprKind::If {
                cond: Box::new(cond_expr),
                then_branch: expr_to_block(ok_expr, res_rep.clone()),
                else_branch: Some(expr_to_block(err_expr, res_rep.clone())),
            },
            res_rep.clone(),
            span,
        );

        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::Block(Block {
                    stmts: snap_stmts,
                    tail: Some(Box::new(branch)),
                    rep: res_rep.clone(),
                }),
                res_rep,
                span,
            ),
            ty: Ty::Enum(res_enum_id, res_targs),
            sym: self.g.fresh_opaque(),
        })
    }

    fn make_byte_vec_ty_rep(&mut self) -> (Ty, PhysicalRep) {
        let b = self.g.fresh_sym_var();
        let byte_ty = Ty::Refine {
            base: Box::new(Ty::Int),
            binder: b,
            pred: SymTerm::and(
                SymTerm::cmp(CmpOp::Le, SymTerm::Int(0), SymTerm::Var(b)),
                SymTerm::cmp(CmpOp::Le, SymTerm::Var(b), SymTerm::Int(255)),
            ),
        };
        (
            Ty::Vec(Box::new(byte_ty)),
            PhysicalRep::Vec(Box::new(PhysicalRep::Int(IntRep::UInt8))),
        )
    }

    fn check_int64_arg(&mut self, arg: &HirExpr) -> R<Expr> {
        let c = self.check_expr(arg, Some(&Ty::Int))?;
        self.coerce_to(c, &Ty::Int, &PhysicalRep::Int(IntRep::Int64), arg.span)
    }

    fn check_str_arg(&mut self, arg: &HirExpr) -> R<Expr> {
        let c = self.check_expr(arg, Some(&Ty::Str))?;
        self.coerce_to(c, &Ty::Str, &PhysicalRep::Str, arg.span)
    }

    fn check_byte_vec_arg(&mut self, arg: &HirExpr) -> R<Expr> {
        let (vty, vrep) = self.make_byte_vec_ty_rep();
        let c = self.check_expr(arg, Some(&vty))?;
        self.coerce_to(c, &vty, &vrep, arg.span)
    }

    pub(crate) fn check_native_sys_builtin(
        &mut self,
        op: HirNativeSysOp,
        args: &[HirExpr],
        span: Span,
    ) -> R<CheckedExpr> {
        let (vb_ty, vb_rep) = self.make_byte_vec_ty_rep();
        let i64_rep = PhysicalRep::Int(IntRep::Int64);
        let (core_op, core_args, ret_ty, ret_rep, aux_enum_id) = match op {
            HirNativeSysOp::BufU64New => {
                if args.len() != 1 {
                    return self.g.err("__buf_u64_new の引数は 1 個です", span);
                }
                (
                    NativeSysOp::BufU64New,
                    vec![self.check_int64_arg(&args[0])?],
                    Ty::Int,
                    i64_rep,
                    None,
                )
            }
            HirNativeSysOp::BufU64Get => {
                if args.len() != 2 {
                    return self.g.err("__buf_u64_get の引数は 2 個です", span);
                }
                (
                    NativeSysOp::BufU64Get,
                    vec![
                        self.check_int64_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                    ],
                    Ty::Int,
                    i64_rep,
                    None,
                )
            }
            HirNativeSysOp::BufU64Set => {
                if args.len() != 3 {
                    return self.g.err("__buf_u64_set の引数は 3 個です", span);
                }
                (
                    NativeSysOp::BufU64Set,
                    vec![
                        self.check_int64_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                        self.check_int64_arg(&args[2])?,
                    ],
                    Ty::Unit,
                    PhysicalRep::Unit,
                    None,
                )
            }
            HirNativeSysOp::BufU8New => {
                if args.len() != 1 {
                    return self.g.err("__buf_u8_new の引数は 1 個です", span);
                }
                (
                    NativeSysOp::BufU8New,
                    vec![self.check_int64_arg(&args[0])?],
                    Ty::Int,
                    i64_rep,
                    None,
                )
            }
            HirNativeSysOp::BufU8Get => {
                if args.len() != 2 {
                    return self.g.err("__buf_u8_get の引数は 2 個です", span);
                }
                (
                    NativeSysOp::BufU8Get,
                    vec![
                        self.check_int64_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                    ],
                    Ty::Int,
                    i64_rep,
                    None,
                )
            }
            HirNativeSysOp::BufU8Set => {
                if args.len() != 3 {
                    return self.g.err("__buf_u8_set の引数は 3 個です", span);
                }
                (
                    NativeSysOp::BufU8Set,
                    vec![
                        self.check_int64_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                        self.check_int64_arg(&args[2])?,
                    ],
                    Ty::Unit,
                    PhysicalRep::Unit,
                    None,
                )
            }
            HirNativeSysOp::BufU8ToVec => {
                if args.len() != 2 {
                    return self.g.err("__buf_u8_to_vec の引数は 2 個です", span);
                }
                (
                    NativeSysOp::BufU8ToVec,
                    vec![
                        self.check_int64_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                    ],
                    vb_ty,
                    vb_rep,
                    None,
                )
            }
            HirNativeSysOp::VecU8At => {
                if args.len() != 2 {
                    return self.g.err("__vec_u8_at の引数は 2 個です", span);
                }
                (
                    NativeSysOp::VecU8At,
                    vec![
                        self.check_byte_vec_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                    ],
                    Ty::Int,
                    i64_rep,
                    None,
                )
            }
            HirNativeSysOp::VecU8Slice => {
                if args.len() != 3 {
                    return self.g.err("__vec_u8_slice の引数は 3 個です", span);
                }
                (
                    NativeSysOp::VecU8Slice,
                    vec![
                        self.check_byte_vec_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                        self.check_int64_arg(&args[2])?,
                    ],
                    vb_ty,
                    vb_rep,
                    None,
                )
            }
            HirNativeSysOp::VecU8Concat => {
                if args.len() != 2 {
                    return self.g.err("__vec_u8_concat の引数は 2 個です", span);
                }
                (
                    NativeSysOp::VecU8Concat,
                    vec![
                        self.check_byte_vec_arg(&args[0])?,
                        self.check_byte_vec_arg(&args[1])?,
                    ],
                    vb_ty,
                    vb_rep,
                    None,
                )
            }
            HirNativeSysOp::LinuxGetRandom => {
                if args.len() != 1 {
                    return self.g.err("__linux_getrandom の引数は 1 個です", span);
                }
                (
                    NativeSysOp::LinuxGetRandom,
                    vec![self.check_int64_arg(&args[0])?],
                    vb_ty,
                    vb_rep,
                    None,
                )
            }
            HirNativeSysOp::LinuxUnixTime => {
                if !args.is_empty() {
                    return self.g.err("__linux_unix_time の引数は 0 個です", span);
                }
                (
                    NativeSysOp::LinuxUnixTime,
                    Vec::new(),
                    Ty::Int,
                    i64_rep,
                    None,
                )
            }
            HirNativeSysOp::LinuxReadFile => {
                if args.len() != 1 {
                    return self.g.err("__linux_read_file_opt の引数は 1 個です", span);
                }
                let opt_enum = self.g.hir.option_enum;
                let targs = vec![vb_ty];
                let mono = self.g.ensure_mono_enum(opt_enum, &targs)?;
                (
                    NativeSysOp::LinuxReadFile,
                    vec![self.check_str_arg(&args[0])?],
                    Ty::Enum(opt_enum, targs),
                    PhysicalRep::Enum(mono.core_id),
                    Some(mono.core_id),
                )
            }
            HirNativeSysOp::LinuxEnvVar => {
                if args.len() != 1 {
                    return self.g.err("__linux_env_opt の引数は 1 個です", span);
                }
                let opt_enum = self.g.hir.option_enum;
                let targs = vec![Ty::Str];
                let mono = self.g.ensure_mono_enum(opt_enum, &targs)?;
                (
                    NativeSysOp::LinuxEnvVar,
                    vec![self.check_str_arg(&args[0])?],
                    Ty::Enum(opt_enum, targs),
                    PhysicalRep::Enum(mono.core_id),
                    Some(mono.core_id),
                )
            }
            HirNativeSysOp::LinuxUdpQuery => {
                if args.len() != 4 {
                    return self.g.err("__linux_udp_exchange の引数は 4 個です", span);
                }
                let res_enum = self.g.hir.result_enum;
                let targs = vec![vb_ty, Ty::Str];
                let mono = self.g.ensure_mono_enum(res_enum, &targs)?;
                (
                    NativeSysOp::LinuxUdpQuery,
                    vec![
                        self.check_int64_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                        self.check_byte_vec_arg(&args[2])?,
                        self.check_int64_arg(&args[3])?,
                    ],
                    Ty::Enum(res_enum, targs),
                    PhysicalRep::Enum(mono.core_id),
                    Some(mono.core_id),
                )
            }
            HirNativeSysOp::LinuxTcpConnect => {
                if args.len() != 3 {
                    return self.g.err("__linux_tcp_connect の引数は 3 個です", span);
                }
                let res_enum = self.g.hir.result_enum;
                let targs = vec![Ty::Int, Ty::Str];
                let mono = self.g.ensure_mono_enum(res_enum, &targs)?;
                (
                    NativeSysOp::LinuxTcpConnect,
                    vec![
                        self.check_byte_vec_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                        self.check_int64_arg(&args[2])?,
                    ],
                    Ty::Enum(res_enum, targs),
                    PhysicalRep::Enum(mono.core_id),
                    Some(mono.core_id),
                )
            }
            HirNativeSysOp::LinuxTcpWrite => {
                if args.len() != 2 {
                    return self.g.err("__linux_tcp_write_all の引数は 2 個です", span);
                }
                let res_enum = self.g.hir.result_enum;
                let targs = vec![Ty::Unit, Ty::Str];
                let mono = self.g.ensure_mono_enum(res_enum, &targs)?;
                (
                    NativeSysOp::LinuxTcpWrite,
                    vec![
                        self.check_int64_arg(&args[0])?,
                        self.check_byte_vec_arg(&args[1])?,
                    ],
                    Ty::Enum(res_enum, targs),
                    PhysicalRep::Enum(mono.core_id),
                    Some(mono.core_id),
                )
            }
            HirNativeSysOp::LinuxTcpRead => {
                if args.len() != 2 {
                    return self.g.err("__linux_tcp_read の引数は 2 個です", span);
                }
                let res_enum = self.g.hir.result_enum;
                let targs = vec![vb_ty, Ty::Str];
                let mono = self.g.ensure_mono_enum(res_enum, &targs)?;
                (
                    NativeSysOp::LinuxTcpRead,
                    vec![
                        self.check_int64_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                    ],
                    Ty::Enum(res_enum, targs),
                    PhysicalRep::Enum(mono.core_id),
                    Some(mono.core_id),
                )
            }
            HirNativeSysOp::LinuxTcpClose => {
                if args.len() != 1 {
                    return self.g.err("__linux_tcp_close の引数は 1 個です", span);
                }
                (
                    NativeSysOp::LinuxTcpClose,
                    vec![self.check_int64_arg(&args[0])?],
                    Ty::Unit,
                    PhysicalRep::Unit,
                    None,
                )
            }
            HirNativeSysOp::WinHttpRaw => {
                if args.len() != 8 {
                    return self.g.err("__win_http_raw の引数は 8 個です", span);
                }
                let res_enum = self.g.hir.result_enum;
                let targs = vec![vb_ty, Ty::Str];
                let mono = self.g.ensure_mono_enum(res_enum, &targs)?;
                (
                    NativeSysOp::WinHttpRaw,
                    vec![
                        self.check_byte_vec_arg(&args[0])?,
                        self.check_int64_arg(&args[1])?,
                        self.check_int64_arg(&args[2])?,
                        self.check_int64_arg(&args[3])?,
                        self.check_byte_vec_arg(&args[4])?,
                        self.check_byte_vec_arg(&args[5])?,
                        self.check_byte_vec_arg(&args[6])?,
                        self.check_byte_vec_arg(&args[7])?,
                    ],
                    Ty::Enum(res_enum, targs),
                    PhysicalRep::Enum(mono.core_id),
                    Some(mono.core_id),
                )
            }
        };
        Ok(CheckedExpr {
            core: Expr::new(
                ExprKind::NativeSys {
                    op: core_op,
                    args: core_args,
                    aux_enum_id,
                },
                ret_rep,
                span,
            ),
            ty: ret_ty,
            sym: self.g.fresh_opaque(),
        })
    }
}
