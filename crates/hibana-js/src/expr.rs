//! Core IR 式の JavaScript コード生成（物理表現アンボクシング＋色なし非同期 `await` 自動挿入）。

use crate::{
    Emitter, emit_num_check, fn_js_name, js_str_lit, local_js_name, rep_descriptor, span_line,
};
use hibana_core::{
    CmpOp, Expr, ExprKind, FloatBinOp, IntBinOp, IntRep, Lit, OverflowMode, PhysicalRep,
};

impl<'a> Emitter<'a> {
    /// 式を評価する JS 文を必要に応じて先行出力し、結果を表す純粋な JS 式（一時変数またはリテラル）を返す。
    pub(crate) fn emit_expr(&mut self, expr: &Expr, ctx_var: &str) -> String {
        let ln = span_line(expr.span);
        match &expr.kind {
            ExprKind::Lit(lit) => match lit {
                Lit::Unit => "undefined".into(),
                Lit::Bool(b) => b.to_string(),
                Lit::Int(n) => {
                    let is_big = expr.rep.as_int().is_none_or(IntRep::is_js_bigint);
                    if is_big {
                        if *n < 0 {
                            format!("({n}n)")
                        } else {
                            format!("{n}n")
                        }
                    } else if *n < 0 {
                        format!("({n})")
                    } else {
                        n.to_string()
                    }
                }
                Lit::Float(x) => {
                    if *x == 0.0 && x.is_sign_negative() {
                        "(-0.0)".into()
                    } else if !x.is_finite() {
                        let tmp = self.fresh_tmp();
                        self.line(&format!(
                            "const {tmp} = $fail(\"float の演算結果が有限でない\", {ln});"
                        ));
                        tmp
                    } else if *x < 0.0 {
                        format!("({x:?})")
                    } else {
                        format!("{x:?}")
                    }
                }
                Lit::Str(s) => js_str_lit(s),
            },
            ExprKind::Local(id) => local_js_name(*id),
            ExprKind::IntCast {
                expr: inner,
                from,
                to,
                mode,
            } => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                let rhs = match (from.is_js_bigint(), to.is_js_bigint(), mode) {
                    (false, true, _) => format!("BigInt({v})"),
                    (true, false, OverflowMode::ProvenInBounds) => {
                        format!("(Number({v}) || 0)")
                    }
                    (true, false, OverflowMode::Checked64) => match to {
                        IntRep::UInt8 => format!("$chkBigToNum({v}, 0, 255, {ln})"),
                        IntRep::Int32 => format!("$chkBigToNum({v}, $I32_MIN, $I32_MAX, {ln})"),
                        IntRep::Int53 => format!("$chkBigToNum({v}, $I53_MIN, $I53_MAX, {ln})"),
                        IntRep::Int64 => unreachable!(),
                    },
                    (false, false, OverflowMode::ProvenInBounds)
                    | (true, true, OverflowMode::ProvenInBounds) => v,
                    (false, false, OverflowMode::Checked64) => emit_num_check(&v, *to, ln),
                    (true, true, OverflowMode::Checked64) => format!("$chk64({v}, {ln})"),
                };
                self.line(&format!("const {tmp} = {rhs};"));
                tmp
            }
            ExprKind::IntNeg { expr: inner, mode } => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                let rep = expr.rep.as_int().unwrap_or(IntRep::Int64);
                let rhs = if rep.is_js_bigint() {
                    match mode {
                        OverflowMode::ProvenInBounds => format!("(-{v})"),
                        OverflowMode::Checked64 => format!("$chk64(-{v}, {ln})"),
                    }
                } else {
                    let raw = format!("((-{v}) || 0)");
                    match mode {
                        OverflowMode::ProvenInBounds => raw,
                        OverflowMode::Checked64 => emit_num_check(&raw, rep, ln),
                    }
                };
                self.line(&format!("const {tmp} = {rhs};"));
                tmp
            }
            ExprKind::FloatNeg(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $fchk(-{v}, {ln});"));
                tmp
            }
            ExprKind::Not(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = !{v};"));
                tmp
            }
            ExprKind::IntBin {
                op,
                lhs,
                rhs,
                operand_rep,
                mode,
            } => {
                let a = self.emit_expr(lhs, ctx_var);
                let b = self.emit_expr(rhs, ctx_var);
                let tmp = self.fresh_tmp();
                let checked = *mode == OverflowMode::Checked64;
                let code = if operand_rep.is_js_bigint() {
                    match op {
                        IntBinOp::Add => {
                            let raw = format!("({a} + {b})");
                            if checked {
                                format!("$chk64({raw}, {ln})")
                            } else {
                                raw
                            }
                        }
                        IntBinOp::Sub => {
                            let raw = format!("({a} - {b})");
                            if checked {
                                format!("$chk64({raw}, {ln})")
                            } else {
                                raw
                            }
                        }
                        IntBinOp::Mul => {
                            let raw = format!("({a} * {b})");
                            if checked {
                                format!("$chk64({raw}, {ln})")
                            } else {
                                raw
                            }
                        }
                        IntBinOp::Div => format!("$idivBig({a}, {b}, {checked}, {ln})"),
                        IntBinOp::Rem => format!("$iremBig({a}, {b}, {checked}, {ln})"),
                    }
                } else {
                    let raw = match op {
                        IntBinOp::Add => format!("({a} + {b})"),
                        IntBinOp::Sub => format!("({a} - {b})"),
                        IntBinOp::Mul => format!("(({a} * {b}) || 0)"),
                        IntBinOp::Div => format!("$idivNum({a}, {b}, {ln})"),
                        IntBinOp::Rem => format!("$iremNum({a}, {b}, {ln})"),
                    };
                    if checked {
                        emit_num_check(&raw, *operand_rep, ln)
                    } else {
                        raw
                    }
                };
                self.line(&format!("const {tmp} = {code};"));
                tmp
            }
            ExprKind::FloatBin { op, lhs, rhs } => {
                let a = self.emit_expr(lhs, ctx_var);
                let b = self.emit_expr(rhs, ctx_var);
                let tmp = self.fresh_tmp();
                let code = match op {
                    FloatBinOp::Add => format!("$fchk({a} + {b}, {ln})"),
                    FloatBinOp::Sub => format!("$fchk({a} - {b}, {ln})"),
                    FloatBinOp::Mul => format!("$fchk({a} * {b}, {ln})"),
                    FloatBinOp::Div => format!("$fdiv({a}, {b}, {ln})"),
                    FloatBinOp::Rem => format!("$frem({a}, {b}, {ln})"),
                };
                self.line(&format!("const {tmp} = {code};"));
                tmp
            }
            ExprKind::IntPow {
                lhs,
                rhs,
                operand_rep,
                ..
            } => {
                let a = self.emit_expr(lhs, ctx_var);
                let b = self.emit_expr(rhs, ctx_var);
                let tmp = self.fresh_tmp();
                let code = match operand_rep {
                    IntRep::Int64 => format!("$ipowBig({a}, {b}, {ln})"),
                    IntRep::Int53 => format!("$ipowNum({a}, {b}, $I53_MIN, $I53_MAX, {ln})"),
                    IntRep::Int32 => format!("$ipowNum({a}, {b}, $I32_MIN, $I32_MAX, {ln})"),
                    IntRep::UInt8 => format!("$ipowNum({a}, {b}, 0, 255, {ln})"),
                };
                self.line(&format!("const {tmp} = {code};"));
                tmp
            }
            ExprKind::FloatPow { lhs, rhs } => {
                let a = self.emit_expr(lhs, ctx_var);
                let b = self.emit_expr(rhs, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $fchk(({a} ** {b}), {ln});"));
                tmp
            }
            ExprKind::IntCmp { op, lhs, rhs, .. }
            | ExprKind::FloatCmp { op, lhs, rhs }
            | ExprKind::StrCmp { op, lhs, rhs } => {
                let a = self.emit_expr(lhs, ctx_var);
                let b = self.emit_expr(rhs, ctx_var);
                let tmp = self.fresh_tmp();
                let js_op = match op {
                    CmpOp::Eq => "===",
                    CmpOp::Ne => "!==",
                    CmpOp::Lt => "<",
                    CmpOp::Le => "<=",
                    CmpOp::Gt => ">",
                    CmpOp::Ge => ">=",
                };
                self.line(&format!("const {tmp} = ({a} {js_op} {b});"));
                tmp
            }
            ExprKind::BoolEq { eq, lhs, rhs } => {
                let a = self.emit_expr(lhs, ctx_var);
                let b = self.emit_expr(rhs, ctx_var);
                let tmp = self.fresh_tmp();
                let js_op = if *eq { "===" } else { "!==" };
                self.line(&format!("const {tmp} = ({a} {js_op} {b});"));
                tmp
            }
            ExprKind::DeepEq { eq, lhs, rhs } => {
                let a = self.emit_expr(lhs, ctx_var);
                let b = self.emit_expr(rhs, ctx_var);
                let tmp = self.fresh_tmp();
                if *eq {
                    self.line(&format!("const {tmp} = $deepEq({a}, {b});"));
                } else {
                    self.line(&format!("const {tmp} = !$deepEq({a}, {b});"));
                }
                tmp
            }
            ExprKind::And(lhs, rhs) => {
                let tmp = self.fresh_tmp();
                let a = self.emit_expr(lhs, ctx_var);
                self.line(&format!("let {tmp} = false;"));
                self.line(&format!("if ({a}) {{"));
                self.indent += 1;
                let b = self.emit_expr(rhs, ctx_var);
                self.line(&format!("{tmp} = {b};"));
                self.indent -= 1;
                self.line("}");
                tmp
            }
            ExprKind::Or(lhs, rhs) => {
                let tmp = self.fresh_tmp();
                let a = self.emit_expr(lhs, ctx_var);
                self.line(&format!("let {tmp} = true;"));
                self.line(&format!("if (!({a})) {{"));
                self.indent += 1;
                let b = self.emit_expr(rhs, ctx_var);
                self.line(&format!("{tmp} = {b};"));
                self.indent -= 1;
                self.line("}");
                tmp
            }
            ExprKind::StrConcat(lhs, rhs) => {
                let a = self.emit_expr(lhs, ctx_var);
                let b = self.emit_expr(rhs, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = ({a} + {b});"));
                tmp
            }
            ExprKind::ToString(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                if inner.rep == PhysicalRep::Str {
                    return v;
                }
                let tmp = self.fresh_tmp();
                let desc = rep_descriptor(&inner.rep);
                self.line(&format!("const {tmp} = $show({v}, {desc});"));
                tmp
            }
            ExprKind::StrSplit { s, sep } => {
                let sv = self.emit_expr(s, ctx_var);
                let pv = self.emit_expr(sep, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $split({sv}, {pv});"));
                tmp
            }
            ExprKind::StrSlice { s, start, end } => {
                let sv = self.emit_expr(s, ctx_var);
                let st = self.emit_expr(start, ctx_var);
                let en = self.emit_expr(end, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $slice({sv}, {st}, {en}, {ln});"));
                tmp
            }
            ExprKind::StrStartsWith { s, prefix } => {
                let sv = self.emit_expr(s, ctx_var);
                let pv = self.emit_expr(prefix, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = {sv}.startsWith({pv});"));
                tmp
            }
            ExprKind::StrChars(inner) => {
                let sv = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = Array.from({sv});"));
                tmp
            }
            ExprKind::StrCode(inner) => {
                let sv = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                let is_big = expr.rep.as_int().is_none_or(IntRep::is_js_bigint);
                self.line(&format!("const {tmp} = $strCode({sv}, {is_big});"));
                tmp
            }
            ExprKind::StrParseInt { s, .. } => {
                let sv = self.emit_expr(s, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $parseIntRes({sv});"));
                tmp
            }
            ExprKind::FloatSqrt(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $fsqrt({v}, {ln});"));
                tmp
            }
            ExprKind::FloatFloor(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                let is_big = expr.rep.as_int().is_none_or(IntRep::is_js_bigint);
                if is_big {
                    self.line(&format!("const {tmp} = $ffloorBig({v}, {ln});"));
                } else {
                    self.line(&format!("const {tmp} = Number($ffloorBig({v}, {ln}));"));
                }
                tmp
            }
            ExprKind::RefNew(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = {{ $ref: {v} }};"));
                tmp
            }
            ExprKind::RefGet(inner) => {
                let c = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = {c}.$ref;"));
                tmp
            }
            ExprKind::RefSet { cell, value } => {
                let c = self.emit_expr(cell, ctx_var);
                let v = self.emit_expr(value, ctx_var);
                self.line(&format!("{c}.$ref = {v};"));
                "undefined".into()
            }
            ExprKind::VecLit { elem_rep, elems } => {
                let mut js_elems = Vec::with_capacity(elems.len());
                for e in elems {
                    js_elems.push(self.emit_expr(e, ctx_var));
                }
                let tmp = self.fresh_tmp();
                let list = js_elems.join(", ");
                let code = match elem_rep {
                    PhysicalRep::Int(IntRep::UInt8) => format!("Uint8Array.from([{list}])"),
                    PhysicalRep::Int(IntRep::Int32) => format!("Int32Array.from([{list}])"),
                    _ => format!("[{list}]"),
                };
                self.line(&format!("const {tmp} = {code};"));
                tmp
            }
            ExprKind::VecLen(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                let is_big = expr.rep.as_int().is_none_or(IntRep::is_js_bigint);
                let code = if is_big {
                    format!("BigInt({v}.length)")
                } else {
                    format!("{v}.length")
                };
                self.line(&format!("const {tmp} = {code};"));
                tmp
            }
            ExprKind::StrLen(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                let is_big = expr.rep.as_int().is_none_or(IntRep::is_js_bigint);
                let code = if is_big {
                    format!("BigInt([...{v}].length)")
                } else {
                    format!("[...{v}].length")
                };
                self.line(&format!("const {tmp} = {code};"));
                tmp
            }
            ExprKind::VecGet { vec, index } => {
                let v = self.emit_expr(vec, ctx_var);
                let idx = self.emit_expr(index, ctx_var);
                let idx_num = if index.rep.as_int().is_some_and(IntRep::is_js_bigint) {
                    format!("Number({idx})")
                } else {
                    idx
                };
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $vget({v}, {idx_num}, {ln});"));
                tmp
            }
            ExprKind::VecPush { vec, elem } => {
                let v = self.emit_expr(vec, ctx_var);
                let el = self.emit_expr(elem, ctx_var);
                let tmp = self.fresh_tmp();
                let code = match &vec.rep {
                    PhysicalRep::Vec(inner) if **inner == PhysicalRep::Int(IntRep::UInt8) => {
                        format!("$u8push({v}, {el})")
                    }
                    PhysicalRep::Vec(inner) if **inner == PhysicalRep::Int(IntRep::Int32) => {
                        format!("$i32push({v}, {el})")
                    }
                    _ => format!("[...{v}, {el}]"),
                };
                self.line(&format!("const {tmp} = {code};"));
                tmp
            }
            ExprKind::VecSet { vec, index, elem } => {
                let v = self.emit_expr(vec, ctx_var);
                let idx = self.emit_expr(index, ctx_var);
                let el = self.emit_expr(elem, ctx_var);
                let idx_num = if index.rep.as_int().is_some_and(IntRep::is_js_bigint) {
                    format!("Number({idx})")
                } else {
                    idx
                };
                let tmp = self.fresh_tmp();
                let helper = match &vec.rep {
                    PhysicalRep::Vec(inner) if **inner == PhysicalRep::Int(IntRep::UInt8) => {
                        "$u8set"
                    }
                    PhysicalRep::Vec(inner) if **inner == PhysicalRep::Int(IntRep::Int32) => {
                        "$i32set"
                    }
                    _ => "$arrset",
                };
                self.line(&format!(
                    "const {tmp} = {helper}({v}, {idx_num}, {el}, {ln});"
                ));
                tmp
            }
            ExprKind::StructLit { fields, .. } => {
                let mut js_fields = Vec::with_capacity(fields.len());
                for f in fields {
                    js_fields.push(self.emit_expr(f, ctx_var));
                }
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = [{}];", js_fields.join(", ")));
                tmp
            }
            ExprKind::FieldGet {
                base, field_index, ..
            } => {
                let b = self.emit_expr(base, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = {b}[{field_index}];"));
                tmp
            }
            ExprKind::EnumLit {
                variant_index,
                fields,
                ..
            } => {
                let mut js_fields = Vec::with_capacity(fields.len());
                for f in fields {
                    js_fields.push(self.emit_expr(f, ctx_var));
                }
                let tmp = self.fresh_tmp();
                self.line(&format!(
                    "const {tmp} = {{ $t: {variant_index}, f: [{}] }};",
                    js_fields.join(", ")
                ));
                tmp
            }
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
                    format!("await Promise.all({jv}.map(($f) => $f({ctx_var})))")
                } else {
                    format!("{jv}.map(($f) => $f({ctx_var}))")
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
        }
    }
}
