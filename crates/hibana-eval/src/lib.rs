//! Typed Core IR 直接評価器。
//!
//! `hibana-core::Program` のみを受け取って実行し、Surface AST・HIR・ソルバに一切依存しない。

mod expr;
mod expr_control;
mod expr_data;
mod host;
mod ops;
mod value;

pub use host::{HostEffectOutcome, HostExterns, HostValue};
pub use ops::format_float;

use hibana_core::{
    Block, CONSOLE_PRINTLN_OP, EffectOpId, FnId, Function, HandlerArm, LocalId, PhysicalRep,
    Program, STDERR_EPRINTLN_OP, Stmt,
};
use hibana_span::{Error, R, Span};
use host::{host_to_value, value_to_host};
use std::collections::HashMap;
use std::rc::Rc;
use value::{ClosureVal, CtxNode, Flow, Value, lookup_ctx};

/// 評価結果（標準出力・標準エラー出力・`Env::exit` 終了コード）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvalOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
}

pub(crate) struct Evaluator<'a> {
    pub(crate) program: &'a Program,
    pub(crate) funcs: HashMap<FnId, &'a Function>,
    pub(crate) host: Option<&'a HostExterns>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

/// Core IR プログラムを直接評価し、キャプチャした出力を返す。
pub fn eval_program(program: &Program) -> R<EvalOutput> {
    let Some(entry_id) = program.entry else {
        return Ok(EvalOutput::default());
    };
    eval_fn(program, entry_id)
}

/// 外部ホスト実装（`HostExterns`）付きで Core IR プログラムを評価する。
pub fn eval_program_with_host(program: &Program, host: &HostExterns) -> R<EvalOutput> {
    let Some(entry_id) = program.entry else {
        return Ok(EvalOutput::default());
    };
    eval_fn_with_host(program, entry_id, host)
}

/// 指定した引数なし関数（`main` または `test` ブロック）を基底 `Console` / `Stderr` ハンドラ付きで実行する。
pub fn eval_fn(program: &Program, fn_id: FnId) -> R<EvalOutput> {
    eval_fn_inner(program, fn_id, None)
}

/// 外部ホスト実装（`HostExterns`）付きで指定した引数なし関数を実行する。
pub fn eval_fn_with_host(program: &Program, fn_id: FnId, host: &HostExterns) -> R<EvalOutput> {
    eval_fn_inner(program, fn_id, Some(host))
}

fn eval_fn_inner(program: &Program, fn_id: FnId, host: Option<&HostExterns>) -> R<EvalOutput> {
    let funcs: HashMap<FnId, &Function> = program.functions.iter().map(|f| (f.id, f)).collect();
    let target_fn = funcs
        .get(&fn_id)
        .copied()
        .ok_or_else(|| Error::new("対象関数が見つかりません"))?;

    let mut ev = Evaluator {
        program,
        funcs,
        host,
        stdout: String::new(),
        stderr: String::new(),
    };
    let root_ctx = if program.entry_provides_console {
        Some(Rc::new(CtxNode::RootConsole))
    } else {
        None
    };
    let exit_code = match ev.call_fn(target_fn, Vec::new(), root_ctx, target_fn.span)? {
        Flow::ProcessExit(code) => Some(code),
        _ => None,
    };
    Ok(EvalOutput {
        stdout: ev.stdout,
        stderr: ev.stderr,
        exit_code,
    })
}

impl<'a> Evaluator<'a> {
    pub(crate) fn call_fn(
        &mut self,
        func: &'a Function,
        args: Vec<Value>,
        ctx: Option<Rc<CtxNode>>,
        call_span: Span,
    ) -> R<Flow> {
        if args.len() != func.params.len() {
            return Err(Error::new("引数の数が一致しません").at(call_span));
        }
        let mut locals = HashMap::with_capacity(func.params.len() + 8);
        for (p, v) in func.params.iter().zip(args) {
            locals.insert(p.id, v);
        }
        let active_ctx = if func.takes_ctx { ctx } else { None };
        match self.eval_block(&func.body, &mut locals, &active_ctx)? {
            Flow::Normal(v) | Flow::Return(v) => Ok(Flow::Normal(v)),
            Flow::Exit(hid, v) => Ok(Flow::Exit(hid, v)),
            Flow::ProcessExit(code) => Ok(Flow::ProcessExit(code)),
            Flow::Break | Flow::Continue => {
                Err(Error::new("ループ外での break または continue").at(func.span))
            }
        }
    }

    pub(crate) fn invoke_closure(
        &mut self,
        clos: &ClosureVal,
        arg_vals: Vec<Value>,
        ctx: &Option<Rc<CtxNode>>,
        span: Span,
    ) -> R<Flow> {
        if arg_vals.len() != clos.params.len() {
            return Err(Error::new("引数の数が一致しません").at(span));
        }
        let mut inner_locals = HashMap::with_capacity(clos.captured.len() + clos.params.len() + 4);
        for (id, v) in &clos.captured {
            inner_locals.insert(*id, v.clone());
        }
        for (pid, v) in clos.params.iter().zip(arg_vals) {
            inner_locals.insert(*pid, v);
        }
        let active_ctx = if clos.takes_ctx { ctx.clone() } else { None };
        match self.eval_block(&clos.body, &mut inner_locals, &active_ctx)? {
            Flow::Normal(v) | Flow::Return(v) => Ok(Flow::Normal(v)),
            Flow::Exit(hid, v) => Ok(Flow::Exit(hid, v)),
            Flow::ProcessExit(code) => Ok(Flow::ProcessExit(code)),
            Flow::Break | Flow::Continue => {
                Err(Error::new("ループ外での break または continue").at(span))
            }
        }
    }

    pub(crate) fn eval_block(
        &mut self,
        block: &Block,
        locals: &mut HashMap<LocalId, Value>,
        ctx: &Option<Rc<CtxNode>>,
    ) -> R<Flow> {
        for stmt in &block.stmts {
            match self.eval_stmt(stmt, locals, ctx)? {
                Flow::Normal(_) => {}
                other => return Ok(other),
            }
        }
        if let Some(tail) = &block.tail {
            self.eval_expr(tail, locals, ctx)
        } else {
            Ok(Flow::Normal(Value::Unit))
        }
    }

    fn eval_stmt(
        &mut self,
        stmt: &Stmt,
        locals: &mut HashMap<LocalId, Value>,
        ctx: &Option<Rc<CtxNode>>,
    ) -> R<Flow> {
        match stmt {
            Stmt::Let { id, init, .. } => match self.eval_expr(init, locals, ctx)? {
                Flow::Normal(v) => {
                    locals.insert(*id, v);
                    Ok(Flow::Normal(Value::Unit))
                }
                other => Ok(other),
            },
            Stmt::Assign { target, value, .. } => match self.eval_expr(value, locals, ctx)? {
                Flow::Normal(v) => {
                    locals.insert(*target, v);
                    Ok(Flow::Normal(Value::Unit))
                }
                other => Ok(other),
            },
            Stmt::While { cond, body, span } => loop {
                let c = match self.eval_expr(cond, locals, ctx)? {
                    Flow::Normal(Value::Bool(b)) => b,
                    Flow::Normal(_) => {
                        return Err(Error::new("while 条件が bool でない").at(*span));
                    }
                    other @ (Flow::Break
                    | Flow::Continue
                    | Flow::Return(_)
                    | Flow::Exit(..)
                    | Flow::ProcessExit(_)) => {
                        return Ok(other);
                    }
                };
                if !c {
                    return Ok(Flow::Normal(Value::Unit));
                }
                match self.eval_block(body, locals, ctx)? {
                    Flow::Normal(_) | Flow::Continue => {}
                    Flow::Break => return Ok(Flow::Normal(Value::Unit)),
                    other @ (Flow::Return(_) | Flow::Exit(..) | Flow::ProcessExit(_)) => {
                        return Ok(other);
                    }
                }
            },
            Stmt::Break { .. } => Ok(Flow::Break),
            Stmt::Continue { .. } => Ok(Flow::Continue),
            Stmt::Return { value, .. } => match value {
                Some(e) => match self.eval_expr(e, locals, ctx)? {
                    Flow::Normal(v) => Ok(Flow::Return(v)),
                    other => Ok(other),
                },
                None => Ok(Flow::Return(Value::Unit)),
            },
            Stmt::Expr(e) => match self.eval_expr(e, locals, ctx)? {
                Flow::Normal(_) => Ok(Flow::Normal(Value::Unit)),
                other => Ok(other),
            },
        }
    }

    pub(crate) fn build_arm_node(
        &mut self,
        arm: &HandlerArm,
        locals: &mut HashMap<LocalId, Value>,
        outer_ctx: &Option<Rc<CtxNode>>,
    ) -> R<Result<Rc<CtxNode>, Flow>> {
        let mut captured = Vec::with_capacity(arm.captures.len());
        for (id, _, _, cap_expr) in &arm.captures {
            match self.eval_expr(cap_expr, locals, outer_ctx)? {
                Flow::Normal(v) => captured.push((*id, v)),
                other => return Ok(Err(other)),
            }
        }
        Ok(Ok(Rc::new(CtxNode::Arm {
            op: arm.op.clone(),
            outer_ctx: outer_ctx.clone(),
            captured,
            params: arm.params.iter().map(|p| p.id).collect(),
            body: arm.body.clone(),
        })))
    }

    pub(crate) fn perform_op(
        &mut self,
        op: &EffectOpId,
        args: Vec<(Value, PhysicalRep)>,
        ret_rep: &PhysicalRep,
        ctx: &Option<Rc<CtxNode>>,
        span: Span,
    ) -> R<Flow> {
        let found = lookup_ctx(ctx, op);
        match found.as_deref() {
            Some(CtxNode::RootConsole) if op.0 == CONSOLE_PRINTLN_OP => {
                let Some((Value::Str(s), _)) = args.first() else {
                    return Err(Error::new("Console::println には String が必要です").at(span));
                };
                self.stdout.push_str(s);
                self.stdout.push('\n');
                Ok(Flow::Normal(Value::Unit))
            }
            Some(CtxNode::RootConsole) if op.0 == STDERR_EPRINTLN_OP => {
                let Some((Value::Str(s), _)) = args.first() else {
                    return Err(Error::new("Stderr::eprintln には String が必要です").at(span));
                };
                self.stderr.push_str(s);
                self.stderr.push('\n');
                Ok(Flow::Normal(Value::Unit))
            }
            Some(CtxNode::Arm {
                outer_ctx,
                captured,
                params,
                body,
                ..
            }) => {
                if args.len() != params.len() {
                    return Err(Error::new("ハンドラ引数の数が一致しません").at(span));
                }
                let mut arm_locals = HashMap::with_capacity(captured.len() + params.len() + 4);
                for (id, v) in captured {
                    arm_locals.insert(*id, v.clone());
                }
                for (pid, (v, _)) in params.iter().zip(args) {
                    arm_locals.insert(*pid, v);
                }
                match self.eval_block(body, &mut arm_locals, outer_ctx)? {
                    Flow::Normal(v) | Flow::Return(v) => Ok(Flow::Normal(v)),
                    Flow::Exit(hid, v) => Ok(Flow::Exit(hid, v)),
                    Flow::ProcessExit(code) => Ok(Flow::ProcessExit(code)),
                    Flow::Break | Flow::Continue => {
                        Err(Error::new("ハンドラ内での不正なループ脱出").at(span))
                    }
                }
            }
            _ => {
                if let Some(host) = self.host {
                    let mut hargs = Vec::with_capacity(args.len());
                    for (v, rep) in &args {
                        hargs.push(value_to_host(self.program, v, rep, span)?);
                    }
                    if let Some(res) = host.call_effect(&op.0, &hargs, span) {
                        return match res? {
                            HostEffectOutcome::Value(hv) => {
                                let val = host_to_value(self.program, hv, ret_rep, span)?;
                                Ok(Flow::Normal(val))
                            }
                            HostEffectOutcome::Exit(code) => Ok(Flow::ProcessExit(code)),
                        };
                    }
                }
                Err(Error::new(format!("未提供の要求操作: {}", op.0)).at(span))
            }
        }
    }
}
