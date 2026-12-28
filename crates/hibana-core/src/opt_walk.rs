//! 1-Walk Quick Optimizer の式ウォーク・定数畳み込み・インライン展開。

use crate::opt::QuickWalker;
use crate::opt_util::{prune_dead_lit_lets, rename_block_locals};
use crate::{
    Block, CmpOp, Expr, ExprKind, FloatBinOp, IntBinOp, IntBitOp, Lit, LocalId, OverflowMode,
    PhysicalRep, Stmt, TagArm,
};
use std::collections::HashMap;

impl<'a> QuickWalker<'a> {
    pub(crate) fn walk_expr(&mut self, expr: &Expr) -> Expr {
        let span = expr.span;
        let rep = expr.rep.clone();
        match &expr.kind {
            ExprKind::Lit(l) => Expr::new(ExprKind::Lit(l.clone()), rep, span),
            ExprKind::Local(id) => {
                if let Some(lit) = self.const_env.get(id) {
                    self.stats.folded_exprs += 1;
                    Expr::new(ExprKind::Lit(lit.clone()), rep, span)
                } else {
                    Expr::new(ExprKind::Local(*id), rep, span)
                }
            }
            ExprKind::IntCast {
                expr: inner,
                from,
                to,
                mode,
            } => {
                let x = self.walk_expr(inner);
                if from == to && *mode == OverflowMode::ProvenInBounds {
                    self.stats.eliminated_casts += 1;
                    return x;
                }
                if let ExprKind::Lit(Lit::Int(n)) = x.kind
                    && to.contains(n)
                {
                    self.stats.eliminated_casts += 1;
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Int(n)), PhysicalRep::Int(*to), span);
                }
                Expr::new(
                    ExprKind::IntCast {
                        expr: Box::new(x),
                        from: *from,
                        to: *to,
                        mode: *mode,
                    },
                    rep,
                    span,
                )
            }
            ExprKind::IntNeg { expr: inner, mode } => {
                let x = self.walk_expr(inner);
                if let ExprKind::Lit(Lit::Int(n)) = x.kind
                    && let Some(v) = n.checked_neg()
                    && rep.as_int().is_some_and(|r| r.contains(v))
                {
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Int(v)), rep, span);
                }
                Expr::new(
                    ExprKind::IntNeg {
                        expr: Box::new(x),
                        mode: *mode,
                    },
                    rep,
                    span,
                )
            }
            ExprKind::FloatNeg(inner) => {
                let x = self.walk_expr(inner);
                if let ExprKind::Lit(Lit::Float(v)) = x.kind
                    && (-v).is_finite()
                {
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Float(-v)), rep, span);
                }
                Expr::new(ExprKind::FloatNeg(Box::new(x)), rep, span)
            }
            ExprKind::Not(inner) => {
                let x = self.walk_expr(inner);
                if let ExprKind::Lit(Lit::Bool(b)) = x.kind {
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Bool(!b)), rep, span);
                }
                Expr::new(ExprKind::Not(Box::new(x)), rep, span)
            }
            ExprKind::IntBitNot(inner) => {
                let x = self.walk_expr(inner);
                if let ExprKind::Lit(Lit::Int(n)) = x.kind {
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Int(!n)), rep, span);
                }
                Expr::new(ExprKind::IntBitNot(Box::new(x)), rep, span)
            }
            ExprKind::IntU8Mask(inner) => {
                let x = self.walk_expr(inner);
                if let ExprKind::Lit(Lit::Int(n)) = x.kind {
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Int(n & 0xFF)), rep, span);
                }
                Expr::new(ExprKind::IntU8Mask(Box::new(x)), rep, span)
            }
            ExprKind::IntBitBin { op, lhs, rhs } => {
                let a = self.walk_expr(lhs);
                let b = self.walk_expr(rhs);
                if let (ExprKind::Lit(Lit::Int(x)), ExprKind::Lit(Lit::Int(y))) = (&a.kind, &b.kind)
                {
                    self.stats.folded_exprs += 1;
                    return Expr::new(
                        ExprKind::Lit(Lit::Int(eval_bit_bin(*op, *x, *y))),
                        rep,
                        span,
                    );
                }
                Expr::new(
                    ExprKind::IntBitBin {
                        op: *op,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                    },
                    rep,
                    span,
                )
            }
            ExprKind::IntBin {
                op,
                lhs,
                rhs,
                operand_rep,
                mode,
            } => {
                let a = self.walk_expr(lhs);
                let b = self.walk_expr(rhs);
                if let (ExprKind::Lit(Lit::Int(x)), ExprKind::Lit(Lit::Int(y))) = (&a.kind, &b.kind)
                    && let Some(res) = fold_int_bin(*op, *x, *y, *operand_rep)
                {
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Int(res)), rep, span);
                }
                Expr::new(
                    ExprKind::IntBin {
                        op: *op,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                        operand_rep: *operand_rep,
                        mode: *mode,
                    },
                    rep,
                    span,
                )
            }
            ExprKind::FloatBin { op, lhs, rhs } => {
                let a = self.walk_expr(lhs);
                let b = self.walk_expr(rhs);
                if let (ExprKind::Lit(Lit::Float(x)), ExprKind::Lit(Lit::Float(y))) =
                    (&a.kind, &b.kind)
                    && let Some(res) = fold_float_bin(*op, *x, *y)
                {
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Float(res)), rep, span);
                }
                Expr::new(
                    ExprKind::FloatBin {
                        op: *op,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                    },
                    rep,
                    span,
                )
            }
            ExprKind::IntCmp {
                op,
                lhs,
                rhs,
                operand_rep,
            } => {
                let a = self.walk_expr(lhs);
                let b = self.walk_expr(rhs);
                if let (ExprKind::Lit(Lit::Int(x)), ExprKind::Lit(Lit::Int(y))) = (&a.kind, &b.kind)
                {
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Bool(eval_cmp(*op, x, y))), rep, span);
                }
                Expr::new(
                    ExprKind::IntCmp {
                        op: *op,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                        operand_rep: *operand_rep,
                    },
                    rep,
                    span,
                )
            }
            ExprKind::FloatCmp { op, lhs, rhs } => {
                let a = self.walk_expr(lhs);
                let b = self.walk_expr(rhs);
                if let (ExprKind::Lit(Lit::Float(x)), ExprKind::Lit(Lit::Float(y))) =
                    (&a.kind, &b.kind)
                    && x.is_finite()
                    && y.is_finite()
                {
                    let r = match op {
                        CmpOp::Eq => x == y,
                        CmpOp::Ne => x != y,
                        CmpOp::Lt => x < y,
                        CmpOp::Le => x <= y,
                        CmpOp::Gt => x > y,
                        CmpOp::Ge => x >= y,
                    };
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Bool(r)), rep, span);
                }
                Expr::new(
                    ExprKind::FloatCmp {
                        op: *op,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                    },
                    rep,
                    span,
                )
            }
            ExprKind::BoolEq { eq, lhs, rhs } => {
                let a = self.walk_expr(lhs);
                let b = self.walk_expr(rhs);
                if let (ExprKind::Lit(Lit::Bool(x)), ExprKind::Lit(Lit::Bool(y))) =
                    (&a.kind, &b.kind)
                {
                    self.stats.folded_exprs += 1;
                    let r = if *eq { x == y } else { x != y };
                    return Expr::new(ExprKind::Lit(Lit::Bool(r)), rep, span);
                }
                Expr::new(
                    ExprKind::BoolEq {
                        eq: *eq,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                    },
                    rep,
                    span,
                )
            }
            ExprKind::StrCmp { op, lhs, rhs } => {
                let a = self.walk_expr(lhs);
                let b = self.walk_expr(rhs);
                if let (ExprKind::Lit(Lit::Str(x)), ExprKind::Lit(Lit::Str(y))) = (&a.kind, &b.kind)
                {
                    self.stats.folded_exprs += 1;
                    return Expr::new(ExprKind::Lit(Lit::Bool(eval_cmp(*op, x, y))), rep, span);
                }
                Expr::new(
                    ExprKind::StrCmp {
                        op: *op,
                        lhs: Box::new(a),
                        rhs: Box::new(b),
                    },
                    rep,
                    span,
                )
            }
            ExprKind::StrConcat(lhs, rhs) => {
                let a = self.walk_expr(lhs);
                let b = self.walk_expr(rhs);
                if let (ExprKind::Lit(Lit::Str(x)), ExprKind::Lit(Lit::Str(y))) = (&a.kind, &b.kind)
                {
                    self.stats.folded_exprs += 1;
                    let mut s = String::with_capacity(x.len() + y.len());
                    s.push_str(x);
                    s.push_str(y);
                    return Expr::new(ExprKind::Lit(Lit::Str(s)), rep, span);
                }
                Expr::new(ExprKind::StrConcat(Box::new(a), Box::new(b)), rep, span)
            }
            ExprKind::And(lhs, rhs) => {
                let a = self.walk_expr(lhs);
                if let ExprKind::Lit(Lit::Bool(b)) = a.kind {
                    self.stats.eliminated_branches += 1;
                    return if b {
                        self.walk_expr(rhs)
                    } else {
                        Expr::new(ExprKind::Lit(Lit::Bool(false)), rep, span)
                    };
                }
                let b = self.walk_expr(rhs);
                Expr::new(ExprKind::And(Box::new(a), Box::new(b)), rep, span)
            }
            ExprKind::Or(lhs, rhs) => {
                let a = self.walk_expr(lhs);
                if let ExprKind::Lit(Lit::Bool(b)) = a.kind {
                    self.stats.eliminated_branches += 1;
                    return if b {
                        Expr::new(ExprKind::Lit(Lit::Bool(true)), rep, span)
                    } else {
                        self.walk_expr(rhs)
                    };
                }
                let b = self.walk_expr(rhs);
                Expr::new(ExprKind::Or(Box::new(a), Box::new(b)), rep, span)
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let c = self.walk_expr(cond);
                if let ExprKind::Lit(Lit::Bool(b)) = c.kind {
                    self.stats.eliminated_branches += 1;
                    if b {
                        let tb = self.walk_block(then_branch);
                        return collapse_block_expr(tb, rep, span);
                    } else if let Some(eb) = else_branch {
                        let ob = self.walk_block(eb);
                        return collapse_block_expr(ob, rep, span);
                    } else {
                        return Expr::new(ExprKind::Lit(Lit::Unit), PhysicalRep::Unit, span);
                    }
                }
                let tb = self.walk_block(then_branch);
                let eb = else_branch.as_ref().map(|e| self.walk_block(e));
                Expr::new(
                    ExprKind::If {
                        cond: Box::new(c),
                        then_branch: tb,
                        else_branch: eb,
                    },
                    rep,
                    span,
                )
            }
            ExprKind::SwitchTag {
                scrutinee,
                enum_id,
                arms,
                default,
            } => {
                let sc = self.walk_expr(scrutinee);
                if let ExprKind::EnumLit {
                    variant_index,
                    fields,
                    ..
                } = &sc.kind
                {
                    if let Some(arm) = arms.iter().find(|a| a.variant_index == *variant_index) {
                        self.stats.eliminated_branches += 1;
                        let mut synth_stmts =
                            Vec::with_capacity(fields.len() + arm.body.stmts.len());
                        let mut pushed = Vec::new();
                        for (fexpr, (bind_opt, brep)) in fields.iter().zip(&arm.bindings) {
                            if let Some(bid) = bind_opt {
                                if let ExprKind::Lit(lit) = &fexpr.kind {
                                    self.const_env.insert(*bid, lit.clone());
                                    pushed.push(*bid);
                                }
                                synth_stmts.push(Stmt::Let {
                                    id: *bid,
                                    name: "$match_bind".into(),
                                    mutable: false,
                                    rep: brep.clone(),
                                    init: fexpr.clone(),
                                    span,
                                });
                            } else if !matches!(fexpr.kind, ExprKind::Lit(_)) {
                                synth_stmts.push(Stmt::Expr(fexpr.clone()));
                            }
                        }
                        let mut walked_arm = self.walk_block(&arm.body);
                        for id in pushed {
                            self.const_env.remove(&id);
                        }
                        synth_stmts.append(&mut walked_arm.stmts);
                        prune_dead_lit_lets(&mut synth_stmts, walked_arm.tail.as_deref());
                        return collapse_block_expr(
                            Block {
                                stmts: synth_stmts,
                                tail: walked_arm.tail,
                                rep: rep.clone(),
                            },
                            rep,
                            span,
                        );
                    } else if let Some(def_blk) = default {
                        self.stats.eliminated_branches += 1;
                        let mut synth_stmts = Vec::new();
                        for fexpr in fields {
                            if !matches!(fexpr.kind, ExprKind::Lit(_)) {
                                synth_stmts.push(Stmt::Expr(fexpr.clone()));
                            }
                        }
                        let mut walked_def = self.walk_block(def_blk);
                        synth_stmts.append(&mut walked_def.stmts);
                        return collapse_block_expr(
                            Block {
                                stmts: synth_stmts,
                                tail: walked_def.tail,
                                rep: rep.clone(),
                            },
                            rep,
                            span,
                        );
                    }
                }
                let new_arms = arms
                    .iter()
                    .map(|a| TagArm {
                        variant_index: a.variant_index,
                        bindings: a.bindings.clone(),
                        body: self.walk_block(&a.body),
                    })
                    .collect();
                let new_def = default.as_ref().map(|d| self.walk_block(d));
                Expr::new(
                    ExprKind::SwitchTag {
                        scrutinee: Box::new(sc),
                        enum_id: *enum_id,
                        arms: new_arms,
                        default: new_def,
                    },
                    rep,
                    span,
                )
            }
            ExprKind::CallDirect { callee, args } => {
                let walked_args: Vec<Expr> = args.iter().map(|a| self.walk_expr(a)).collect();
                if walked_args.iter().all(|a| a.rep != PhysicalRep::Never)
                    && !self.active_callees.contains(callee)
                    && let Some(cand) = self.candidates.get(callee).cloned()
                    && cand.params.len() == walked_args.len()
                    && self.fuel >= cand.cost
                {
                    self.fuel -= cand.cost;
                    self.stats.inlined_calls += 1;
                    let mut rename_map = HashMap::new();
                    for p in &cand.params {
                        rename_map.insert(p.id, self.fresh_local());
                    }
                    let renamed_body =
                        rename_block_locals(&cand.body, &mut rename_map, &mut || {
                            let id = LocalId(self.next_local);
                            self.next_local += 1;
                            id
                        });
                    let mut arg_stmts = Vec::with_capacity(cand.params.len());
                    let mut pushed = Vec::new();
                    for (p, arg_e) in cand.params.iter().zip(walked_args) {
                        let new_pid = rename_map[&p.id];
                        if let ExprKind::Lit(lit) = &arg_e.kind {
                            self.const_env.insert(new_pid, lit.clone());
                            pushed.push(new_pid);
                        }
                        arg_stmts.push(Stmt::Let {
                            id: new_pid,
                            name: p.name.clone(),
                            mutable: false,
                            rep: p.rep.clone(),
                            init: arg_e,
                            span,
                        });
                    }
                    self.active_callees.insert(*callee);
                    let mut inlined_blk = self.walk_block(&renamed_body);
                    self.active_callees.remove(callee);
                    for id in pushed {
                        self.const_env.remove(&id);
                    }
                    arg_stmts.append(&mut inlined_blk.stmts);
                    prune_dead_lit_lets(&mut arg_stmts, inlined_blk.tail.as_deref());
                    return collapse_block_expr(
                        Block {
                            stmts: arg_stmts,
                            tail: inlined_blk.tail,
                            rep: cand.ret,
                        },
                        rep,
                        span,
                    );
                }
                Expr::new(
                    ExprKind::CallDirect {
                        callee: *callee,
                        args: walked_args,
                    },
                    rep,
                    span,
                )
            }
            ExprKind::Block(b) => collapse_block_expr(self.walk_block(b), rep, span),
            other => self.walk_other_expr(other, rep, span),
        }
    }

    fn walk_other_expr(
        &mut self,
        kind: &ExprKind,
        rep: PhysicalRep,
        span: hibana_span::Span,
    ) -> Expr {
        let new_kind = match kind {
            ExprKind::IntPow {
                lhs,
                rhs,
                operand_rep,
                mode,
            } => ExprKind::IntPow {
                lhs: Box::new(self.walk_expr(lhs)),
                rhs: Box::new(self.walk_expr(rhs)),
                operand_rep: *operand_rep,
                mode: *mode,
            },
            ExprKind::FloatPow { lhs, rhs } => ExprKind::FloatPow {
                lhs: Box::new(self.walk_expr(lhs)),
                rhs: Box::new(self.walk_expr(rhs)),
            },
            ExprKind::DeepEq { eq, lhs, rhs } => ExprKind::DeepEq {
                eq: *eq,
                lhs: Box::new(self.walk_expr(lhs)),
                rhs: Box::new(self.walk_expr(rhs)),
            },
            ExprKind::ToString(x) => ExprKind::ToString(Box::new(self.walk_expr(x))),
            ExprKind::StrSplit { s, sep } => ExprKind::StrSplit {
                s: Box::new(self.walk_expr(s)),
                sep: Box::new(self.walk_expr(sep)),
            },
            ExprKind::StrSlice { s, start, end } => ExprKind::StrSlice {
                s: Box::new(self.walk_expr(s)),
                start: Box::new(self.walk_expr(start)),
                end: Box::new(self.walk_expr(end)),
            },
            ExprKind::StrStartsWith { s, prefix } => ExprKind::StrStartsWith {
                s: Box::new(self.walk_expr(s)),
                prefix: Box::new(self.walk_expr(prefix)),
            },
            ExprKind::StrEndsWith { s, suffix } => ExprKind::StrEndsWith {
                s: Box::new(self.walk_expr(s)),
                suffix: Box::new(self.walk_expr(suffix)),
            },
            ExprKind::StrContains { s, needle } => ExprKind::StrContains {
                s: Box::new(self.walk_expr(s)),
                needle: Box::new(self.walk_expr(needle)),
            },
            ExprKind::StrIndexOf {
                s,
                needle,
                option_enum_id,
            } => ExprKind::StrIndexOf {
                s: Box::new(self.walk_expr(s)),
                needle: Box::new(self.walk_expr(needle)),
                option_enum_id: *option_enum_id,
            },
            ExprKind::StrChars(x) => ExprKind::StrChars(Box::new(self.walk_expr(x))),
            ExprKind::StrCode(x) => ExprKind::StrCode(Box::new(self.walk_expr(x))),
            ExprKind::StrCharFromCode {
                code,
                result_enum_id,
            } => ExprKind::StrCharFromCode {
                code: Box::new(self.walk_expr(code)),
                result_enum_id: *result_enum_id,
            },
            ExprKind::StrParseInt { s, result_enum_id } => ExprKind::StrParseInt {
                s: Box::new(self.walk_expr(s)),
                result_enum_id: *result_enum_id,
            },
            ExprKind::StrParseFloat { s, result_enum_id } => ExprKind::StrParseFloat {
                s: Box::new(self.walk_expr(s)),
                result_enum_id: *result_enum_id,
            },
            ExprKind::StrToUtf8Bytes(x) => ExprKind::StrToUtf8Bytes(Box::new(self.walk_expr(x))),
            ExprKind::StrFromUtf8Bytes {
                bytes,
                result_enum_id,
            } => ExprKind::StrFromUtf8Bytes {
                bytes: Box::new(self.walk_expr(bytes)),
                result_enum_id: *result_enum_id,
            },
            ExprKind::IntToFloat(x) => ExprKind::IntToFloat(Box::new(self.walk_expr(x))),
            ExprKind::FloatAbs(x) => ExprKind::FloatAbs(Box::new(self.walk_expr(x))),
            ExprKind::FloatSqrt(x) => ExprKind::FloatSqrt(Box::new(self.walk_expr(x))),
            ExprKind::FloatFloor(x) => ExprKind::FloatFloor(Box::new(self.walk_expr(x))),
            ExprKind::FloatCeil(x) => ExprKind::FloatCeil(Box::new(self.walk_expr(x))),
            ExprKind::FloatRound(x) => ExprKind::FloatRound(Box::new(self.walk_expr(x))),
            ExprKind::RefNew(x) => ExprKind::RefNew(Box::new(self.walk_expr(x))),
            ExprKind::RefGet(x) => ExprKind::RefGet(Box::new(self.walk_expr(x))),
            ExprKind::RefSet { cell, value } => ExprKind::RefSet {
                cell: Box::new(self.walk_expr(cell)),
                value: Box::new(self.walk_expr(value)),
            },
            ExprKind::VecLit { elem_rep, elems } => ExprKind::VecLit {
                elem_rep: elem_rep.clone(),
                elems: elems.iter().map(|e| self.walk_expr(e)).collect(),
            },
            ExprKind::VecLen(x) => ExprKind::VecLen(Box::new(self.walk_expr(x))),
            ExprKind::StrLen(x) => ExprKind::StrLen(Box::new(self.walk_expr(x))),
            ExprKind::VecGet {
                vec,
                index,
                proven_in_bounds,
            } => ExprKind::VecGet {
                vec: Box::new(self.walk_expr(vec)),
                index: Box::new(self.walk_expr(index)),
                proven_in_bounds: *proven_in_bounds,
            },
            ExprKind::VecPush { vec, elem } => ExprKind::VecPush {
                vec: Box::new(self.walk_expr(vec)),
                elem: Box::new(self.walk_expr(elem)),
            },
            ExprKind::VecSet {
                vec,
                index,
                elem,
                proven_in_bounds,
            } => ExprKind::VecSet {
                vec: Box::new(self.walk_expr(vec)),
                index: Box::new(self.walk_expr(index)),
                elem: Box::new(self.walk_expr(elem)),
                proven_in_bounds: *proven_in_bounds,
            },
            ExprKind::StructLit { struct_id, fields } => ExprKind::StructLit {
                struct_id: *struct_id,
                fields: fields.iter().map(|f| self.walk_expr(f)).collect(),
            },
            ExprKind::FieldGet {
                base,
                struct_id,
                field_index,
            } => ExprKind::FieldGet {
                base: Box::new(self.walk_expr(base)),
                struct_id: *struct_id,
                field_index: *field_index,
            },
            ExprKind::EnumLit {
                enum_id,
                variant_index,
                fields,
            } => ExprKind::EnumLit {
                enum_id: *enum_id,
                variant_index: *variant_index,
                fields: fields.iter().map(|f| self.walk_expr(f)).collect(),
            },
            ExprKind::CallExtern { extern_id, args } => ExprKind::CallExtern {
                extern_id: *extern_id,
                args: args.iter().map(|a| self.walk_expr(a)).collect(),
            },
            ExprKind::NativeSys {
                op,
                args,
                aux_enum_id,
            } => ExprKind::NativeSys {
                op: *op,
                args: args.iter().map(|a| self.walk_expr(a)).collect(),
                aux_enum_id: *aux_enum_id,
            },
            ExprKind::AsyncSleep(x) => ExprKind::AsyncSleep(Box::new(self.walk_expr(x))),
            ExprKind::AsyncYield => ExprKind::AsyncYield,
            ExprKind::ParallelAll { jobs, elem_rep } => ExprKind::ParallelAll {
                jobs: Box::new(self.walk_expr(jobs)),
                elem_rep: elem_rep.clone(),
            },
            ExprKind::ParallelJoin {
                left,
                right,
                combine,
            } => ExprKind::ParallelJoin {
                left: Box::new(self.walk_expr(left)),
                right: Box::new(self.walk_expr(right)),
                combine: Box::new(self.walk_expr(combine)),
            },
            ExprKind::Closure {
                captures,
                params,
                ret: cret,
                takes_ctx,
                body,
            } => {
                let new_caps = captures
                    .iter()
                    .map(|(id, n, r, ce)| (*id, n.clone(), r.clone(), self.walk_expr(ce)))
                    .collect();
                let saved = self.const_env.clone();
                self.const_env.clear();
                let new_body = self.walk_block(body);
                self.const_env = saved;
                ExprKind::Closure {
                    captures: new_caps,
                    params: params.clone(),
                    ret: cret.clone(),
                    takes_ctx: *takes_ctx,
                    body: new_body,
                }
            }
            ExprKind::CallIndirect { callee, args } => ExprKind::CallIndirect {
                callee: Box::new(self.walk_expr(callee)),
                args: args.iter().map(|a| self.walk_expr(a)).collect(),
            },
            ExprKind::Perform { op, args } => ExprKind::Perform {
                op: op.clone(),
                args: args.iter().map(|a| self.walk_expr(a)).collect(),
            },
            ExprKind::Handle {
                handler_id,
                arms,
                body,
            } => {
                let new_arms = arms
                    .iter()
                    .map(|arm| {
                        let caps = arm
                            .captures
                            .iter()
                            .map(|(id, n, r, ce)| (*id, n.clone(), r.clone(), self.walk_expr(ce)))
                            .collect();
                        let saved = self.const_env.clone();
                        self.const_env.clear();
                        let b = self.walk_block(&arm.body);
                        self.const_env = saved;
                        crate::HandlerArm {
                            op: arm.op.clone(),
                            captures: caps,
                            params: arm.params.clone(),
                            ret: arm.ret.clone(),
                            body: b,
                            span: arm.span,
                        }
                    })
                    .collect();
                let new_body = self.walk_block(body);
                ExprKind::Handle {
                    handler_id: *handler_id,
                    arms: new_arms,
                    body: new_body,
                }
            }
            ExprKind::Exit { handler_id, value } => ExprKind::Exit {
                handler_id: *handler_id,
                value: Box::new(self.walk_expr(value)),
            },
            ExprKind::Panic(x) => ExprKind::Panic(Box::new(self.walk_expr(x))),
            _ => unreachable!(),
        };
        Expr::new(new_kind, rep, span)
    }
}

fn collapse_block_expr(mut block: Block, rep: PhysicalRep, span: hibana_span::Span) -> Expr {
    if block.stmts.is_empty() {
        let can_unwrap = block
            .tail
            .as_ref()
            .is_some_and(|t| t.rep == rep || rep == PhysicalRep::Unit);
        if can_unwrap {
            let tail = block.tail.take().expect("tail checked");
            if rep == PhysicalRep::Unit
                && tail.rep != PhysicalRep::Unit
                && tail.rep != PhysicalRep::Never
            {
                return Expr::new(
                    ExprKind::Block(Block {
                        stmts: vec![Stmt::Expr(*tail)],
                        tail: None,
                        rep: PhysicalRep::Unit,
                    }),
                    PhysicalRep::Unit,
                    span,
                );
            }
            return *tail;
        } else if block.tail.is_none() && rep == PhysicalRep::Unit {
            return Expr::new(ExprKind::Lit(Lit::Unit), PhysicalRep::Unit, span);
        }
    }
    Expr::new(ExprKind::Block(block), rep, span)
}

fn eval_bit_bin(op: IntBitOp, a: i64, b: i64) -> i64 {
    let sh = (b as u32) & 63;
    match op {
        IntBitOp::And => a & b,
        IntBitOp::Or => a | b,
        IntBitOp::Xor => a ^ b,
        IntBitOp::Shl => ((a as u64).wrapping_shl(sh)) as i64,
        IntBitOp::ShrU => ((a as u64).wrapping_shr(sh)) as i64,
        IntBitOp::Sar => a.wrapping_shr(sh),
        IntBitOp::WrappingAdd => a.wrapping_add(b),
        IntBitOp::WrappingSub => a.wrapping_sub(b),
        IntBitOp::WrappingMul => a.wrapping_mul(b),
    }
}

fn fold_int_bin(op: IntBinOp, a: i64, b: i64, rep: crate::IntRep) -> Option<i64> {
    if matches!(op, IntBinOp::Div | IntBinOp::Rem) && b == 0 {
        return None;
    }
    let v = match op {
        IntBinOp::Add => a.checked_add(b)?,
        IntBinOp::Sub => a.checked_sub(b)?,
        IntBinOp::Mul => a.checked_mul(b)?,
        IntBinOp::Div => a.checked_div(b)?,
        IntBinOp::Rem => a.checked_rem(b)?,
    };
    rep.contains(v).then_some(v)
}

fn fold_float_bin(op: FloatBinOp, a: f64, b: f64) -> Option<f64> {
    if !a.is_finite() || !b.is_finite() {
        return None;
    }
    if matches!(op, FloatBinOp::Div | FloatBinOp::Rem) && b == 0.0 {
        return None;
    }
    let r = match op {
        FloatBinOp::Add => a + b,
        FloatBinOp::Sub => a - b,
        FloatBinOp::Mul => a * b,
        FloatBinOp::Div => a / b,
        FloatBinOp::Rem => a % b,
    };
    r.is_finite().then_some(r)
}

fn eval_cmp<T: Ord>(op: CmpOp, a: &T, b: &T) -> bool {
    match op {
        CmpOp::Eq => a == b,
        CmpOp::Ne => a != b,
        CmpOp::Lt => a < b,
        CmpOp::Le => a <= b,
        CmpOp::Gt => a > b,
        CmpOp::Ge => a >= b,
    }
}
