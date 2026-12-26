//! Core IR 制御フロー・関数呼び出し・クロージャ・ハンドラ（`with` / `exit`）の評価。

use crate::Evaluator;
use crate::host::{host_to_value, value_to_host};
use crate::value::{ClosureVal, CtxNode, Flow, Value, VecVal, show_value};
use hibana_core::{Expr, ExprKind, LocalId};
use hibana_span::{Error, R};
use std::collections::HashMap;
use std::rc::Rc;

impl<'a> Evaluator<'a> {
    #[inline(never)]
    pub(crate) fn eval_control_and_calls(
        &mut self,
        expr: &Expr,
        locals: &mut HashMap<LocalId, Value>,
        ctx: &Option<Rc<CtxNode>>,
    ) -> R<Flow> {
        let span = expr.span;
        match &expr.kind {
            ExprKind::SwitchTag {
                scrutinee,
                arms,
                default,
                ..
            } => {
                let (v_idx, v_fields) = match self.eval_expr(scrutinee, locals, ctx)? {
                    Flow::Normal(Value::Enum {
                        variant_index,
                        fields,
                        ..
                    }) => (variant_index, fields),
                    Flow::Normal(_) => return Err(Error::new("列挙型が必要です").at(span)),
                    other => return Ok(other),
                };
                if let Some(arm) = arms.iter().find(|a| a.variant_index == v_idx) {
                    for ((bind_opt, _), fval) in arm.bindings.iter().zip(v_fields.iter()) {
                        if let Some(bid) = bind_opt {
                            locals.insert(*bid, fval.clone());
                        }
                    }
                    self.eval_block(&arm.body, locals, ctx)
                } else if let Some(def_blk) = default {
                    self.eval_block(def_blk, locals, ctx)
                } else {
                    Err(Error::new("一致する match の腕がありません").at(span))
                }
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c = match self.eval_expr(cond, locals, ctx)? {
                    Flow::Normal(Value::Bool(b)) => b,
                    Flow::Normal(_) => return Err(Error::new("if 条件が bool でない").at(span)),
                    other => return Ok(other),
                };
                if c {
                    self.eval_block(then_branch, locals, ctx)
                } else if let Some(els) = else_branch {
                    self.eval_block(els, locals, ctx)
                } else {
                    Ok(Flow::Normal(Value::Unit))
                }
            }
            ExprKind::Block(block) => self.eval_block(block, locals, ctx),
            ExprKind::CallDirect { callee, args } => {
                let mut arg_vals = Vec::with_capacity(args.len());
                for a in args {
                    match self.eval_expr(a, locals, ctx)? {
                        Flow::Normal(v) => arg_vals.push(v),
                        other => return Ok(other),
                    }
                }
                let func = self
                    .funcs
                    .get(callee)
                    .copied()
                    .ok_or_else(|| Error::new("呼び出し先の関数が見つかりません").at(span))?;
                self.call_fn(func, arg_vals, ctx.clone(), span)
            }
            ExprKind::CallExtern { extern_id, args } => {
                let ext = self
                    .program
                    .extern_fn(*extern_id)
                    .ok_or_else(|| Error::new("未定義の extern 関数").at(span))?;
                let mut host_args = Vec::with_capacity(args.len());
                for (a, prep) in args.iter().zip(&ext.params) {
                    match self.eval_expr(a, locals, ctx)? {
                        Flow::Normal(v) => {
                            host_args.push(value_to_host(self.program, &v, prep, a.span)?);
                        }
                        other => return Ok(other),
                    }
                }
                let Some(host) = self.host else {
                    let label = if ext.module.is_empty() {
                        ext.name.clone()
                    } else {
                        format!("{}::{}", ext.module, ext.name)
                    };
                    return Err(Error::new(format!(
                        "外部関数 {label} のホスト実装が登録されていません"
                    ))
                    .at(span));
                };
                let hres = host.call(&ext.module, &ext.name, &host_args, span)?;
                let val = host_to_value(self.program, hres, &ext.ret, span)?;
                Ok(Flow::Normal(val))
            }
            ExprKind::AsyncSleep(ms_expr) => match self.eval_expr(ms_expr, locals, ctx)? {
                Flow::Normal(Value::Int(ms)) => {
                    if ms < 0 {
                        return Err(Error::new("sleep_ms の引数が負").at(span));
                    }
                    Ok(Flow::Normal(Value::Unit))
                }
                Flow::Normal(_) => Err(Error::new("整数型が必要です").at(span)),
                other => Ok(other),
            },
            ExprKind::AsyncYield => Ok(Flow::Normal(Value::Unit)),
            ExprKind::ParallelAll { jobs, .. } => {
                let xs = match self.eval_expr(jobs, locals, ctx)? {
                    Flow::Normal(Value::Vec(xs)) => xs,
                    Flow::Normal(_) => return Err(Error::new("Vec 型が必要です").at(span)),
                    other => return Ok(other),
                };
                let job_items = xs.to_vec_slice();
                let mut results = Vec::with_capacity(job_items.len());
                for item in &job_items {
                    let Value::Closure(clos) = item else {
                        return Err(Error::new("all の要素は関数値が必要です").at(span));
                    };
                    match self.invoke_closure(clos, Vec::new(), ctx, span)? {
                        Flow::Normal(v) => results.push(v),
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(Value::Vec(VecVal::from_vec(results))))
            }
            ExprKind::ParallelJoin {
                left,
                right,
                combine,
            } => {
                let l_clos = match self.eval_expr(left, locals, ctx)? {
                    Flow::Normal(Value::Closure(c)) => c,
                    Flow::Normal(_) => return Err(Error::new("関数値が必要です").at(span)),
                    other => return Ok(other),
                };
                let r_clos = match self.eval_expr(right, locals, ctx)? {
                    Flow::Normal(Value::Closure(c)) => c,
                    Flow::Normal(_) => return Err(Error::new("関数値が必要です").at(span)),
                    other => return Ok(other),
                };
                let c_clos = match self.eval_expr(combine, locals, ctx)? {
                    Flow::Normal(Value::Closure(c)) => c,
                    Flow::Normal(_) => return Err(Error::new("関数値が必要です").at(span)),
                    other => return Ok(other),
                };
                let lv = match self.invoke_closure(&l_clos, Vec::new(), ctx, span)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let rv = match self.invoke_closure(&r_clos, Vec::new(), ctx, span)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                self.invoke_closure(&c_clos, vec![lv, rv], ctx, span)
            }
            ExprKind::Closure {
                captures,
                params,
                takes_ctx,
                body,
                ..
            } => {
                let mut captured = Vec::with_capacity(captures.len());
                for (id, _, _, cap_expr) in captures {
                    match self.eval_expr(cap_expr, locals, ctx)? {
                        Flow::Normal(v) => captured.push((*id, v)),
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(Value::Closure(Rc::new(ClosureVal {
                    captured,
                    params: params.iter().map(|p| p.id).collect(),
                    takes_ctx: *takes_ctx,
                    body: body.clone(),
                }))))
            }
            ExprKind::CallIndirect { callee, args } => {
                let clos = match self.eval_expr(callee, locals, ctx)? {
                    Flow::Normal(Value::Closure(c)) => c,
                    Flow::Normal(_) => return Err(Error::new("関数値が必要です").at(span)),
                    other => return Ok(other),
                };
                let mut arg_vals = Vec::with_capacity(args.len());
                for a in args {
                    match self.eval_expr(a, locals, ctx)? {
                        Flow::Normal(v) => arg_vals.push(v),
                        other => return Ok(other),
                    }
                }
                self.invoke_closure(&clos, arg_vals, ctx, span)
            }
            ExprKind::Perform { op, args } => {
                let mut arg_vals = Vec::with_capacity(args.len());
                for a in args {
                    match self.eval_expr(a, locals, ctx)? {
                        Flow::Normal(v) => arg_vals.push((v, a.rep.clone())),
                        other => return Ok(other),
                    }
                }
                self.perform_op(op, arg_vals, &expr.rep, ctx, span)
            }
            ExprKind::Handle {
                handler_id,
                arms,
                body,
            } => {
                let outer_ctx = ctx.clone();
                let mut inner_ctx = outer_ctx.clone();
                for arm in arms {
                    let node = self.build_arm_node(arm, locals, &outer_ctx)?;
                    match node {
                        Ok(arm_rc) => {
                            inner_ctx = Some(Rc::new(CtxNode::Link {
                                head: arm_rc,
                                tail: inner_ctx,
                            }));
                        }
                        Err(flow) => return Ok(flow),
                    }
                }
                match self.eval_block(body, locals, &inner_ctx)? {
                    Flow::Exit(hid, v) if hid == *handler_id => Ok(Flow::Normal(v)),
                    other => Ok(other),
                }
            }
            ExprKind::Exit { handler_id, value } => match self.eval_expr(value, locals, ctx)? {
                Flow::Normal(v) => Ok(Flow::Exit(*handler_id, v)),
                other => Ok(other),
            },
            ExprKind::Panic(inner) => match self.eval_expr(inner, locals, ctx)? {
                Flow::Normal(Value::Str(msg)) => Err(Error::new(msg.as_ref()).at(span)),
                Flow::Normal(v) => {
                    Err(Error::new(show_value(self.program, &v, &inner.rep)).at(span))
                }
                other => Ok(other),
            },
            ExprKind::NativeSys { .. } => Err(Error::new(
                "ネイティブ専用内部プリミティブはインタプリタでは実行できません",
            )
            .at(span)),
            _ => unreachable!(),
        }
    }
}
