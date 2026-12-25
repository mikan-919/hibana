//! Typed Core IR -> JavaScript コード生成器。
//!
//! - `Int(UInt8 | Int32 | Int53)` は JS `Number`（配列は `Uint8Array` / `Int32Array` / `Array`）へアンボクシングする。
//! - `Int(Int64)` は JS `BigInt` を使い、`OverflowMode::Checked64` の演算にのみ 64bit 境界検査 `$chk64` を挿入する。
//! - 呼び出しグラフの最小不動点解析（`async_plan.rs`）により、非同期プリミティブに到達しない純粋な同期関数は
//!   ゼロオーバーヘッドの通常の `function` のまま出力し、到達しうる関数・ハンドラのみを自動で `async`/`await` 化する。
//! - Surface AST・HIR・型検査器・ソルバに一切依存しない。

use hibana_core::{Block, FnId, Function, IntRep, LocalId, PhysicalRep, Program, Stmt};
use hibana_span::{R, Span};

mod async_plan;
mod expr;
mod expr_control;
mod runtime;

use async_plan::AsyncPlan;
use runtime::JS_RUNTIME_PRELUDE;

/// Core IR プログラムから自己完結した JavaScript を生成する。
pub fn emit_js(program: &Program) -> R<String> {
    let plan = AsyncPlan::analyze(program);
    let mut emitter = Emitter {
        program,
        plan,
        out: String::with_capacity(4096),
        indent: 0,
        next_tmp: 0,
        next_label: 0,
        loop_label: None,
        in_async: false,
    };
    emitter.emit_all();
    Ok(emitter.out)
}

pub(crate) struct Emitter<'a> {
    pub(crate) program: &'a Program,
    pub(crate) plan: AsyncPlan,
    pub(crate) out: String,
    pub(crate) indent: usize,
    pub(crate) next_tmp: u32,
    pub(crate) next_label: u32,
    pub(crate) loop_label: Option<String>,
    pub(crate) in_async: bool,
}

impl<'a> Emitter<'a> {
    pub(crate) fn fresh_tmp(&mut self) -> String {
        let id = self.next_tmp;
        self.next_tmp += 1;
        format!("$t{id}")
    }

    pub(crate) fn fresh_label(&mut self) -> String {
        let id = self.next_label;
        self.next_label += 1;
        format!("$w{id}")
    }

    pub(crate) fn line(&mut self, text: &str) {
        for _ in 0..self.indent {
            self.out.push_str("  ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn emit_all(&mut self) {
        self.out.push_str(JS_RUNTIME_PRELUDE);
        self.out.push('\n');
        self.emit_struct_table();
        self.out.push('\n');
        self.emit_enum_table();
        self.out.push('\n');
        for idx in 0..self.plan.extern_modules.len() {
            self.line(&format!("let $ext_mod{idx};"));
        }
        if !self.plan.extern_modules.is_empty() {
            self.out.push('\n');
        }
        for func in &self.program.functions {
            self.emit_function(func);
            self.out.push('\n');
        }
        if let Some(entry_id) = self.program.entry
            && let Some(entry_fn) = self.program.func(entry_id)
        {
            let entry_async = self.plan.is_fn_async(entry_id);
            let needs_async_boot = entry_async || !self.plan.extern_modules.is_empty();
            let ctx_arg = if self.program.entry_provides_console {
                "$ROOT_CONSOLE_CTX"
            } else {
                "null"
            };
            let wait = if entry_async { "await " } else { "" };
            let call = if entry_fn.takes_ctx {
                format!("{wait}{}({ctx_arg});", fn_js_name(entry_id))
            } else {
                format!("{wait}{}();", fn_js_name(entry_id))
            };
            if needs_async_boot {
                self.line("(async () => {");
                self.indent += 1;
                self.line("try {");
                self.indent += 1;
                let mods = self.plan.extern_modules.clone();
                for (idx, mspec) in mods.iter().enumerate() {
                    self.line(&format!(
                        "$ext_mod{idx} = await import({});",
                        js_str_lit(mspec)
                    ));
                }
                self.line(&call);
                self.indent -= 1;
                self.line("} catch ($e) {");
                self.indent += 1;
                self.line("$reportError($e);");
                self.indent -= 1;
                self.line("}");
                self.indent -= 1;
                self.line("})();");
            } else {
                self.line("try {");
                self.indent += 1;
                self.line(&call);
                self.indent -= 1;
                self.line("} catch ($e) {");
                self.indent += 1;
                self.line("$reportError($e);");
                self.indent -= 1;
                self.line("}");
            }
        }
    }

    fn emit_struct_table(&mut self) {
        self.line("const $STRUCTS = {");
        self.indent += 1;
        for def in &self.program.structs {
            let fields_js: Vec<String> = def
                .fields
                .iter()
                .map(|(fname, frep)| format!("[{}, {}]", js_str_lit(fname), rep_descriptor(frep)))
                .collect();
            self.line(&format!(
                "{}: {{ name: {}, tuple: {}, fields: [{}] }},",
                def.id.0,
                js_str_lit(&def.name),
                def.is_tuple,
                fields_js.join(", ")
            ));
        }
        self.indent -= 1;
        self.line("};");
    }

    fn emit_enum_table(&mut self) {
        self.line("const $ENUMS = {");
        self.indent += 1;
        for edef in &self.program.enums {
            let variants_js: Vec<String> = edef
                .variants
                .iter()
                .map(|v| {
                    let fields_js: Vec<String> = v.fields.iter().map(rep_descriptor).collect();
                    format!(
                        "{{ name: {}, fields: [{}] }}",
                        js_str_lit(&v.name),
                        fields_js.join(", ")
                    )
                })
                .collect();
            self.line(&format!(
                "{}: {{ name: {}, variants: [{}] }},",
                edef.id.0,
                js_str_lit(&edef.name),
                variants_js.join(", ")
            ));
        }
        self.indent -= 1;
        self.line("};");
    }

    fn emit_function(&mut self, func: &Function) {
        let mut params_js: Vec<String> = func.params.iter().map(|p| local_js_name(p.id)).collect();
        let ctx_var = if func.takes_ctx {
            params_js.push("$ctx0".into());
            "$ctx0"
        } else {
            "null"
        };
        let is_async = self.plan.is_fn_async(func.id);
        let kw = if is_async {
            "async function"
        } else {
            "function"
        };
        self.line(&format!(
            "{kw} {}({}) {{",
            fn_js_name(func.id),
            params_js.join(", ")
        ));
        self.indent += 1;
        self.in_async = is_async;
        let ret_val = self.emit_block_value(&func.body, ctx_var);
        if !matches!(func.ret, PhysicalRep::Unit | PhysicalRep::Never) {
            self.line(&format!("return {ret_val};"));
        }
        self.in_async = false;
        self.indent -= 1;
        self.line("}");
    }

    pub(crate) fn emit_block_value(&mut self, block: &Block, ctx_var: &str) -> String {
        for stmt in &block.stmts {
            self.emit_stmt(stmt, ctx_var);
        }
        if let Some(tail) = &block.tail {
            self.emit_expr(tail, ctx_var)
        } else {
            "undefined".into()
        }
    }

    fn emit_stmt(&mut self, stmt: &Stmt, ctx_var: &str) {
        match stmt {
            Stmt::Let { id, init, .. } => {
                let val = self.emit_expr(init, ctx_var);
                self.line(&format!("let {} = {val};", local_js_name(*id)));
            }
            Stmt::Assign { target, value, .. } => {
                let val = self.emit_expr(value, ctx_var);
                self.line(&format!("{} = {val};", local_js_name(*target)));
            }
            Stmt::While { cond, body, .. } => {
                let label = self.fresh_label();
                self.line(&format!("{label}: for (;;) {{"));
                self.indent += 1;
                let c = self.emit_expr(cond, ctx_var);
                self.line(&format!("if (!({c})) break {label};"));
                let saved = self.loop_label.replace(label);
                let _ = self.emit_block_value(body, ctx_var);
                self.loop_label = saved;
                self.indent -= 1;
                self.line("}");
            }
            Stmt::Break { .. } => {
                if let Some(lbl) = &self.loop_label {
                    self.line(&format!("break {lbl};"));
                } else {
                    self.line("break;");
                }
            }
            Stmt::Continue { .. } => {
                if let Some(lbl) = &self.loop_label {
                    self.line(&format!("continue {lbl};"));
                } else {
                    self.line("continue;");
                }
            }
            Stmt::Return { value, .. } => match value {
                Some(e) => {
                    let v = self.emit_expr(e, ctx_var);
                    self.line(&format!("return {v};"));
                }
                None => self.line("return;"),
            },
            Stmt::Expr(e) => {
                let v = self.emit_expr(e, ctx_var);
                self.line(&format!("{v};"));
            }
        }
    }
}

pub(crate) fn fn_js_name(id: FnId) -> String {
    format!("$fn{}", id.0)
}

pub(crate) fn local_js_name(id: LocalId) -> String {
    format!("$l{}", id.0)
}

pub(crate) fn span_line(span: Span) -> u32 {
    span.start.line
}

pub(crate) fn emit_num_check(expr_js: &str, rep: IntRep, line: u32) -> String {
    match rep {
        IntRep::UInt8 => format!("$chku8({expr_js}, {line})"),
        IntRep::Int32 => format!("$chk32({expr_js}, {line})"),
        IntRep::Int53 => format!("$chk53({expr_js}, {line})"),
        IntRep::Int64 => format!("$chk64({expr_js}, {line})"),
    }
}

pub(crate) fn rep_descriptor(rep: &PhysicalRep) -> String {
    match rep {
        PhysicalRep::Unit | PhysicalRep::Never => "{ k: \"unit\" }".into(),
        PhysicalRep::Bool => "{ k: \"bool\" }".into(),
        PhysicalRep::Int(w) => {
            let wtag = match w {
                IntRep::UInt8 => "u8",
                IntRep::Int32 => "i32",
                IntRep::Int53 => "i53",
                IntRep::Int64 => "i64",
            };
            format!("{{ k: \"int\", w: \"{wtag}\" }}")
        }
        PhysicalRep::Float64 => "{ k: \"float\" }".into(),
        PhysicalRep::Str => "{ k: \"str\" }".into(),
        PhysicalRep::Fn { params, ret, .. } => {
            let ps: Vec<String> = params.iter().map(rep_descriptor).collect();
            format!(
                "{{ k: \"fn\", p: [{}], r: {} }}",
                ps.join(", "),
                rep_descriptor(ret)
            )
        }
        PhysicalRep::Ref(_) => "{ k: \"ref\" }".into(),
        PhysicalRep::Vec(elem) => format!("{{ k: \"vec\", e: {} }}", rep_descriptor(elem)),
        PhysicalRep::Struct(sid) => format!("{{ k: \"struct\", s: {} }}", sid.0),
        PhysicalRep::Enum(eid) => format!("{{ k: \"enum\", e: {} }}", eid.0),
    }
}

pub(crate) fn js_str_lit(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
