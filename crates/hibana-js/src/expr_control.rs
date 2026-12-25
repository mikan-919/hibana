//! Core IR 制御構文・関数呼び出し・色なし非同期・クロージャ・ハンドラの JavaScript コード生成。

use crate::{Emitter, fn_js_name, js_str_lit, local_js_name, rep_descriptor, span_line};
use hibana_core::{Expr, ExprKind, IntRep, PhysicalRep};

impl<'a> Emitter<'a> {
    pub(crate) fn emit_control_expr(&mut self, expr: &Expr, ctx_var: &str) -> String {
        let ln = span_line(expr.span);
        match &expr.kind {
            ExprKind::SwitchTag {
                scrutinee,
                arms,
                default,
                ..
            } => {
                let sc = self.emit_expr(scrutinee, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("let {tmp};"));
                if arms.is_empty() {
                    if let Some(def_blk) = default {
                        self.line("{");
                        self.indent += 1;
                        let dv = self.emit_block_value(def_blk, ctx_var);
                        self.line(&format!("{tmp} = {dv};"));
                        self.indent -= 1;
                        self.line("}");
                    } else {
                        self.line(&format!(
                            "$fail(\"一致する match の腕がありません\", {ln});"
                        ));
                    }
                    return tmp;
                }
                for (i, arm) in arms.iter().enumerate() {
                    let prefix = if i == 0 { "if" } else { "} else if" };
                    self.line(&format!("{prefix} ({sc}.$t === {}) {{", arm.variant_index));
                    self.indent += 1;
                    for (fidx, (bind_opt, _)) in arm.bindings.iter().enumerate() {
                        if let Some(bid) = bind_opt {
                            self.line(&format!("let {} = {sc}.f[{fidx}];", local_js_name(*bid)));
                        }
                    }
                    let av = self.emit_block_value(&arm.body, ctx_var);
                    self.line(&format!("{tmp} = {av};"));
                    self.indent -= 1;
                }
                if let Some(def_blk) = default {
                    self.line("} else {");
                    self.indent += 1;
                    let dv = self.emit_block_value(def_blk, ctx_var);
                    self.line(&format!("{tmp} = {dv};"));
                    self.indent -= 1;
                } else {
                    self.line("} else {");
                    self.indent += 1;
                    self.line(&format!(
                        "$fail(\"一致する match の腕がありません\", {ln});"
                    ));
                    self.indent -= 1;
                }
                self.line("}");
                tmp
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c = self.emit_expr(cond, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("let {tmp};"));
                self.line(&format!("if ({c}) {{"));
                self.indent += 1;
                let tv = self.emit_block_value(then_branch, ctx_var);
                self.line(&format!("{tmp} = {tv};"));
                self.indent -= 1;
                if let Some(els) = else_branch {
                    self.line("} else {");
                    self.indent += 1;
                    let ev = self.emit_block_value(els, ctx_var);
                    self.line(&format!("{tmp} = {ev};"));
                    self.indent -= 1;
                }
                self.line("}");
                tmp
            }
            ExprKind::Block(b) => {
                let tmp = self.fresh_tmp();
                self.line(&format!("let {tmp};"));
                self.line("{");
                self.indent += 1;
                let v = self.emit_block_value(b, ctx_var);
                self.line(&format!("{tmp} = {v};"));
                self.indent -= 1;
                self.line("}");
                tmp
            }
            ExprKind::CallDirect { callee, args } => {
                let mut js_args = Vec::with_capacity(args.len() + 1);
                for a in args {
                    js_args.push(self.emit_expr(a, ctx_var));
                }
                let takes_ctx = self.program.func(*callee).is_some_and(|f| f.takes_ctx);
                if takes_ctx {
                    js_args.push(ctx_var.into());
                }
                let tmp = self.fresh_tmp();
                let wait = if self.in_async && self.plan.is_fn_async(*callee) {
                    "await "
                } else {
                    ""
                };
                self.line(&format!(
                    "const {tmp} = {wait}{}({});",
                    fn_js_name(*callee),
                    js_args.join(", ")
                ));
                tmp
            }
            ExprKind::CallExtern { extern_id, args } => {
                let ext = self
                    .program
                    .extern_fn(*extern_id)
                    .expect("extern_fn exists");
                let mut host_args = Vec::with_capacity(args.len());
                for (a, prep) in args.iter().zip(&ext.params) {
                    let av = self.emit_expr(a, ctx_var);
                    host_args.push(format!(
                        "$toHost({av}, {}, {ctx_var}, {ln})",
                        rep_descriptor(prep)
                    ));
                }
                let fn_ref = if ext.module.is_empty() {
                    format!("globalThis[{}]", js_str_lit(&ext.name))
                } else {
                    let midx = self.plan.extern_mod_idx[&ext.module];
                    format!("$ext_mod{midx}[{}]", js_str_lit(&ext.name))
                };
                let ret_desc = rep_descriptor(&ext.ret);
                let tmp = self.fresh_tmp();
                if self.in_async && ext.is_async {
                    self.line(&format!(
                        "const {tmp} = await $callExtAsync({fn_ref}, {}, [{}], {ret_desc}, {ln});",
                        js_str_lit(&ext.name),
                        host_args.join(", ")
                    ));
                } else {
                    self.line(&format!(
                        "const {tmp} = $callExtSync({fn_ref}, {}, [{}], {ret_desc}, {ln});",
                        js_str_lit(&ext.name),
                        host_args.join(", ")
                    ));
                }
                tmp
            }
            ExprKind::AsyncSleep(ms_expr) => {
                let ms = self.emit_expr(ms_expr, ctx_var);
                if self.in_async {
                    self.line(&format!("await $sleepMs({ms}, {ln});"));
                }
                "undefined".into()
            }
            ExprKind::AsyncYield => {
                if self.in_async {
                    self.line("await Promise.resolve();");
                }
                "undefined".into()
            }
            ExprKind::ParallelAll { jobs, elem_rep } => {
                let jv = self.emit_expr(jobs, ctx_var);
                let tmp = self.fresh_tmp();
                let raw_arr = if self.in_async {
                    format!("await Promise.all($vasarr({jv}).map(($f) => $f({ctx_var})))")
                } else {
                    format!("$vasarr({jv}).map(($f) => $f({ctx_var}))")
                };
                let code = match elem_rep {
                    PhysicalRep::Int(IntRep::UInt8) => format!("Uint8Array.from({raw_arr})"),
                    PhysicalRep::Int(IntRep::Int32) => format!("Int32Array.from({raw_arr})"),
                    _ => raw_arr,
                };
                self.line(&format!("const {tmp} = {code};"));
                tmp
            }
            ExprKind::ParallelJoin {
                left,
                right,
                combine,
            } => {
                let lv = self.emit_expr(left, ctx_var);
                let rv = self.emit_expr(right, ctx_var);
                let cv = self.emit_expr(combine, ctx_var);
                let tmp = self.fresh_tmp();
                if self.in_async {
                    let pair_tmp = self.fresh_tmp();
                    self.line(&format!(
                        "const {pair_tmp} = await Promise.all([{lv}({ctx_var}), {rv}({ctx_var})]);"
                    ));
                    self.line(&format!(
                        "const {tmp} = {cv}({pair_tmp}[0], {pair_tmp}[1], null);"
                    ));
                } else {
                    self.line(&format!(
                        "const {tmp} = {cv}({lv}({ctx_var}), {rv}({ctx_var}), null);"
                    ));
                }
                tmp
            }
            ExprKind::Closure {
                captures,
                params,
                ret,
                takes_ctx,
                body,
            } => {
                let mut cap_inits = Vec::with_capacity(captures.len());
                for (id, _, _, cap_expr) in captures {
                    let v = self.emit_expr(cap_expr, ctx_var);
                    cap_inits.push((*id, v));
                }
                let clos_async = self.plan.block_awaits(self.program, body);
                let async_kw = if clos_async { "async " } else { "" };
                let tmp = self.fresh_tmp();
                self.line(&format!("let {tmp};"));
                self.line("{");
                self.indent += 1;
                for (idx, (_, v)) in cap_inits.iter().enumerate() {
                    self.line(&format!("const $cap{idx} = {v};"));
                }
                let mut js_params: Vec<String> =
                    params.iter().map(|p| local_js_name(p.id)).collect();
                js_params.push("$c_in".into());
                let inner_ctx = if *takes_ctx { "$c_in" } else { "null" };
                self.line(&format!(
                    "{tmp} = {async_kw}({}) => {{",
                    js_params.join(", ")
                ));
                self.indent += 1;
                for (idx, (id, _)) in cap_inits.iter().enumerate() {
                    self.line(&format!("let {} = $cap{idx};", local_js_name(*id)));
                }
                let saved_lbl = self.loop_label.take();
                let saved_async = self.in_async;
                self.in_async = clos_async;
                let rv = self.emit_block_value(body, inner_ctx);
                self.in_async = saved_async;
                self.loop_label = saved_lbl;
                if !matches!(ret, PhysicalRep::Unit | PhysicalRep::Never) {
                    self.line(&format!("return {rv};"));
                }
                self.indent -= 1;
                self.line("};");
                self.indent -= 1;
                self.line("}");
                tmp
            }
            ExprKind::CallIndirect { callee, args } => {
                let f = self.emit_expr(callee, ctx_var);
                let mut js_args = Vec::with_capacity(args.len() + 1);
                for a in args {
                    js_args.push(self.emit_expr(a, ctx_var));
                }
                js_args.push(ctx_var.into());
                let tmp = self.fresh_tmp();
                let wait = if self.in_async && self.plan.is_indirect_call_async(&callee.rep) {
                    "await "
                } else {
                    ""
                };
                self.line(&format!("const {tmp} = {wait}{f}({});", js_args.join(", ")));
                tmp
            }
            ExprKind::Perform { op, args } => {
                let mut js_args = Vec::with_capacity(args.len());
                for a in args {
                    js_args.push(self.emit_expr(a, ctx_var));
                }
                let tmp = self.fresh_tmp();
                let wait = if self.in_async && self.plan.is_op_async(op) {
                    "await "
                } else {
                    ""
                };
                self.line(&format!(
                    "const {tmp} = {wait}$cperform({ctx_var}, {}, [{}], {ln});",
                    js_str_lit(&op.0),
                    js_args.join(", ")
                ));
                tmp
            }
            ExprKind::Handle {
                handler_id,
                arms,
                body,
            } => {
                let res_tmp = self.fresh_tmp();
                let outer_ctx_var = self.fresh_tmp();
                let inner_ctx_var = self.fresh_tmp();
                self.line(&format!("let {res_tmp};"));
                self.line("{");
                self.indent += 1;
                self.line(&format!("const {outer_ctx_var} = {ctx_var};"));
                self.line(&format!("let {inner_ctx_var} = {outer_ctx_var};"));
                for arm in arms {
                    let mut cap_vals = Vec::with_capacity(arm.captures.len());
                    for (id, _, _, cap_expr) in &arm.captures {
                        let v = self.emit_expr(cap_expr, &outer_ctx_var);
                        cap_vals.push((*id, v));
                    }
                    let arm_async = self.plan.block_awaits(self.program, &arm.body);
                    let async_kw = if arm_async { "async " } else { "" };
                    let arm_fn = self.fresh_tmp();
                    self.line("{");
                    self.indent += 1;
                    for (idx, (_, v)) in cap_vals.iter().enumerate() {
                        self.line(&format!("const $hcap{idx} = {v};"));
                    }
                    let params_js: Vec<String> =
                        arm.params.iter().map(|p| local_js_name(p.id)).collect();
                    self.line(&format!(
                        "const {arm_fn} = {async_kw}({}) => {{",
                        params_js.join(", ")
                    ));
                    self.indent += 1;
                    for (idx, (id, _)) in cap_vals.iter().enumerate() {
                        self.line(&format!("let {} = $hcap{idx};", local_js_name(*id)));
                    }
                    let saved_lbl = self.loop_label.take();
                    let saved_async = self.in_async;
                    self.in_async = arm_async;
                    let arm_ret = self.emit_block_value(&arm.body, &outer_ctx_var);
                    self.in_async = saved_async;
                    self.loop_label = saved_lbl;
                    if !matches!(arm.ret, PhysicalRep::Unit | PhysicalRep::Never) {
                        self.line(&format!("return {arm_ret};"));
                    }
                    self.indent -= 1;
                    self.line("};");
                    self.line(&format!(
                        "{inner_ctx_var} = $cput({inner_ctx_var}, {}, {arm_fn});",
                        js_str_lit(&arm.op.0)
                    ));
                    self.indent -= 1;
                    self.line("}");
                }
                self.line("try {");
                self.indent += 1;
                let bv = self.emit_block_value(body, &inner_ctx_var);
                self.line(&format!("{res_tmp} = {bv};"));
                self.indent -= 1;
                self.line("} catch ($e) {");
                self.indent += 1;
                self.line(&format!(
                    "if ($e instanceof $Exit && $e.id === {}) {{ {res_tmp} = $e.val; }} else {{ throw $e; }}",
                    handler_id.0
                ));
                self.indent -= 1;
                self.line("}");
                self.indent -= 1;
                self.line("}");
                res_tmp
            }
            ExprKind::Exit { handler_id, value } => {
                let v = self.emit_expr(value, ctx_var);
                self.line(&format!("throw new $Exit({}, {v});", handler_id.0));
                "undefined".into()
            }
            ExprKind::Panic(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                self.line(&format!("$fail({v}, {ln});"));
                "undefined".into()
            }
            _ => unreachable!(),
        }
    }
}
