//! Core IR 式の JavaScript コード生成（リテラル・算術・文字列・数値変換・データ構造）。

use crate::{Emitter, emit_num_check, js_str_lit, local_js_name, rep_descriptor, span_line};
use hibana_core::{
    CmpOp, Expr, ExprKind, FloatBinOp, IntBinOp, IntBitOp, IntRep, Lit, OverflowMode, PhysicalRep,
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
            ExprKind::IntBitNot(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = BigInt.asIntN(64, ~({v}));"));
                tmp
            }
            ExprKind::IntU8Mask(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = Number(BigInt.asUintN(8, {v}));"));
                tmp
            }
            ExprKind::IntBitBin { op, lhs, rhs } => {
                let a = self.emit_expr(lhs, ctx_var);
                let b = self.emit_expr(rhs, ctx_var);
                let tmp = self.fresh_tmp();
                let code = match op {
                    IntBitOp::And => format!("BigInt.asIntN(64, ({a} & {b}))"),
                    IntBitOp::Or => format!("BigInt.asIntN(64, ({a} | {b}))"),
                    IntBitOp::Xor => format!("BigInt.asIntN(64, ({a} ^ {b}))"),
                    IntBitOp::Shl => format!("BigInt.asIntN(64, ({a} << ({b} & 63n)))"),
                    IntBitOp::ShrU => {
                        format!("BigInt.asIntN(64, (BigInt.asUintN(64, {a}) >> ({b} & 63n)))")
                    }
                    IntBitOp::Sar => format!("BigInt.asIntN(64, ({a} >> ({b} & 63n)))"),
                    IntBitOp::WrappingAdd => format!("BigInt.asIntN(64, ({a} + {b}))"),
                    IntBitOp::WrappingSub => format!("BigInt.asIntN(64, ({a} - {b}))"),
                    IntBitOp::WrappingMul => format!("BigInt.asIntN(64, ({a} * {b}))"),
                };
                self.line(&format!("const {tmp} = {code};"));
                tmp
            }
            ExprKind::NativeSys { .. } => {
                let tmp = self.fresh_tmp();
                self.line(&format!(
                    "const {tmp} = $fail(\"ネイティブ専用内部プリミティブは JS では実行できません\", {ln});"
                ));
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
            ExprKind::StrEndsWith { s, suffix } => {
                let sv = self.emit_expr(s, ctx_var);
                let pv = self.emit_expr(suffix, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = {sv}.endsWith({pv});"));
                tmp
            }
            ExprKind::StrContains { s, needle } => {
                let sv = self.emit_expr(s, ctx_var);
                let nv = self.emit_expr(needle, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = {sv}.includes({nv});"));
                tmp
            }
            ExprKind::StrIndexOf { s, needle, .. } => {
                let sv = self.emit_expr(s, ctx_var);
                let nv = self.emit_expr(needle, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $indexOfOpt({sv}, {nv});"));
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
            ExprKind::StrCharFromCode { code, .. } => {
                let cv = self.emit_expr(code, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $charFromCodeRes({cv});"));
                tmp
            }
            ExprKind::StrParseInt { s, .. } => {
                let sv = self.emit_expr(s, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $parseIntRes({sv});"));
                tmp
            }
            ExprKind::StrParseFloat { s, .. } => {
                let sv = self.emit_expr(s, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $parseFloatRes({sv});"));
                tmp
            }
            ExprKind::StrToUtf8Bytes(inner) => {
                let sv = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $toUtf8Bytes({sv});"));
                tmp
            }
            ExprKind::StrFromUtf8Bytes { bytes, .. } => {
                let bv = self.emit_expr(bytes, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $fromUtf8BytesRes({bv});"));
                tmp
            }
            ExprKind::IntToFloat(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = Number({v});"));
                tmp
            }
            ExprKind::FloatAbs(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                self.line(&format!("const {tmp} = $fabs({v});"));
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
            ExprKind::FloatCeil(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                let is_big = expr.rep.as_int().is_none_or(IntRep::is_js_bigint);
                if is_big {
                    self.line(&format!("const {tmp} = $fceilBig({v}, {ln});"));
                } else {
                    self.line(&format!("const {tmp} = Number($fceilBig({v}, {ln}));"));
                }
                tmp
            }
            ExprKind::FloatRound(inner) => {
                let v = self.emit_expr(inner, ctx_var);
                let tmp = self.fresh_tmp();
                let is_big = expr.rep.as_int().is_none_or(IntRep::is_js_bigint);
                if is_big {
                    self.line(&format!("const {tmp} = $froundBig({v}, {ln});"));
                } else {
                    self.line(&format!("const {tmp} = Number($froundBig({v}, {ln}));"));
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
            ExprKind::VecGet { vec, index, .. } => {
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
                    _ => format!("$arrpush({v}, {el})"),
                };
                self.line(&format!("const {tmp} = {code};"));
                tmp
            }
            ExprKind::VecSet {
                vec, index, elem, ..
            } => {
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
            _ => self.emit_control_expr(expr, ctx_var),
        }
    }
}
