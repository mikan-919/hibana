//! ネイティブ内蔵ランタイム `Program` の ID 非衝突マージと `Http::send` 使用検出。

use std::collections::HashSet;

use crate::{
    Block, EnumDef, EnumId, EnumVariantDef, Expr, ExprKind, FnId, Function, HTTP_SEND_OP,
    HandlerArm, HandlerId, Param, PhysicalRep, Program, Stmt, StructDef, StructId, TagArm,
};

impl Program {
    /// エントリから未ハンドルのまま基底に到達しうる `Perform("Http::send")` が含まれるか検査する。
    pub fn uses_http_send(&self) -> bool {
        let mut visited = HashSet::new();
        if let Some(entry) = self.entry {
            return fn_uses_unhandled_http(self, entry, false, &mut visited);
        }
        self.functions
            .iter()
            .any(|f| fn_uses_unhandled_http(self, f.id, false, &mut visited))
    }

    /// 補助ランタイム `helper` の型定義・関数群を ID 非衝突で `self` に合流し、
    /// 合流後の `helper_entry` に対応する新しい `FnId` を返す。
    pub fn merge_helper_program(&mut self, helper: &Program, helper_entry: FnId) -> FnId {
        let s_base = self.structs.iter().map(|s| s.id.0 + 1).max().unwrap_or(0);
        let e_base = self.enums.iter().map(|e| e.id.0 + 1).max().unwrap_or(0);
        let f_base = self.functions.iter().map(|f| f.id.0 + 1).max().unwrap_or(0);
        let h_base = self
            .functions
            .iter()
            .map(|f| max_handler_in_block(&f.body))
            .max()
            .unwrap_or(0);

        let off = IdOffsets {
            s_base,
            e_base,
            f_base,
            h_base,
        };

        for s in &helper.structs {
            self.structs.push(StructDef {
                id: off.map_struct(s.id),
                name: s.name.clone(),
                is_tuple: s.is_tuple,
                fields: s
                    .fields
                    .iter()
                    .map(|(n, r)| (n.clone(), off.map_rep(r)))
                    .collect(),
            });
        }

        for e in &helper.enums {
            self.enums.push(EnumDef {
                id: off.map_enum(e.id),
                name: e.name.clone(),
                variants: e
                    .variants
                    .iter()
                    .map(|v| EnumVariantDef {
                        name: v.name.clone(),
                        fields: v.fields.iter().map(|r| off.map_rep(r)).collect(),
                    })
                    .collect(),
            });
        }

        for f in &helper.functions {
            self.functions.push(Function {
                id: off.map_fn(f.id),
                name: format!("__rt_http_{}", f.name),
                params: f
                    .params
                    .iter()
                    .map(|p| Param {
                        id: p.id,
                        name: p.name.clone(),
                        rep: off.map_rep(&p.rep),
                    })
                    .collect(),
                ret: off.map_rep(&f.ret),
                takes_ctx: f.takes_ctx,
                body: off.map_block(&f.body),
                span: f.span,
            });
        }

        off.map_fn(helper_entry)
    }
}

#[derive(Clone, Copy)]
struct IdOffsets {
    s_base: u32,
    e_base: u32,
    f_base: u32,
    h_base: u32,
}

impl IdOffsets {
    fn map_struct(self, id: StructId) -> StructId {
        StructId(id.0 + self.s_base)
    }

    fn map_enum(self, id: EnumId) -> EnumId {
        EnumId(id.0 + self.e_base)
    }

    fn map_fn(self, id: FnId) -> FnId {
        FnId(id.0 + self.f_base)
    }

    fn map_handler(self, id: HandlerId) -> HandlerId {
        HandlerId(id.0 + self.h_base)
    }

    fn map_rep(self, rep: &PhysicalRep) -> PhysicalRep {
        match rep {
            PhysicalRep::Struct(sid) => PhysicalRep::Struct(self.map_struct(*sid)),
            PhysicalRep::Enum(eid) => PhysicalRep::Enum(self.map_enum(*eid)),
            PhysicalRep::Vec(inner) => PhysicalRep::Vec(Box::new(self.map_rep(inner))),
            PhysicalRep::Ref(inner) => PhysicalRep::Ref(Box::new(self.map_rep(inner))),
            PhysicalRep::Fn {
                params,
                ret,
                takes_ctx,
            } => PhysicalRep::Fn {
                params: params.iter().map(|p| self.map_rep(p)).collect(),
                ret: Box::new(self.map_rep(ret)),
                takes_ctx: *takes_ctx,
            },
            other => other.clone(),
        }
    }

    fn map_block(self, b: &Block) -> Block {
        Block {
            stmts: b.stmts.iter().map(|s| self.map_stmt(s)).collect(),
            tail: b.tail.as_ref().map(|t| Box::new(self.map_expr(t))),
            rep: self.map_rep(&b.rep),
        }
    }

    fn map_stmt(self, s: &Stmt) -> Stmt {
        match s {
            Stmt::Let {
                id,
                name,
                mutable,
                rep,
                init,
                span,
            } => Stmt::Let {
                id: *id,
                name: name.clone(),
                mutable: *mutable,
                rep: self.map_rep(rep),
                init: self.map_expr(init),
                span: *span,
            },
            Stmt::Assign {
                target,
                value,
                span,
            } => Stmt::Assign {
                target: *target,
                value: self.map_expr(value),
                span: *span,
            },
            Stmt::While { cond, body, span } => Stmt::While {
                cond: self.map_expr(cond),
                body: self.map_block(body),
                span: *span,
            },
            Stmt::Break { span } => Stmt::Break { span: *span },
            Stmt::Continue { span } => Stmt::Continue { span: *span },
            Stmt::Return { value, span } => Stmt::Return {
                value: value.as_ref().map(|v| self.map_expr(v)),
                span: *span,
            },
            Stmt::Expr(e) => Stmt::Expr(self.map_expr(e)),
        }
    }

    fn map_expr(self, expr: &Expr) -> Expr {
        let rep = self.map_rep(&expr.rep);
        let span = expr.span;
        let kind = match &expr.kind {
            ExprKind::Lit(l) => ExprKind::Lit(l.clone()),
            ExprKind::Local(id) => ExprKind::Local(*id),
            ExprKind::IntCast {
                expr: x,
                from,
                to,
                mode,
            } => ExprKind::IntCast {
                expr: Box::new(self.map_expr(x)),
                from: *from,
                to: *to,
                mode: *mode,
            },
            ExprKind::IntNeg { expr: x, mode } => ExprKind::IntNeg {
                expr: Box::new(self.map_expr(x)),
                mode: *mode,
            },
            ExprKind::IntBitNot(x) => ExprKind::IntBitNot(Box::new(self.map_expr(x))),
            ExprKind::IntU8Mask(x) => ExprKind::IntU8Mask(Box::new(self.map_expr(x))),
            ExprKind::FloatNeg(x) => ExprKind::FloatNeg(Box::new(self.map_expr(x))),
            ExprKind::Not(x) => ExprKind::Not(Box::new(self.map_expr(x))),
            ExprKind::IntBin {
                op,
                lhs,
                rhs,
                operand_rep,
                mode,
            } => ExprKind::IntBin {
                op: *op,
                lhs: Box::new(self.map_expr(lhs)),
                rhs: Box::new(self.map_expr(rhs)),
                operand_rep: *operand_rep,
                mode: *mode,
            },
            ExprKind::IntBitBin { op, lhs, rhs } => ExprKind::IntBitBin {
                op: *op,
                lhs: Box::new(self.map_expr(lhs)),
                rhs: Box::new(self.map_expr(rhs)),
            },
            ExprKind::NativeSys {
                op,
                args,
                aux_enum_id,
            } => ExprKind::NativeSys {
                op: *op,
                args: args.iter().map(|a| self.map_expr(a)).collect(),
                aux_enum_id: aux_enum_id.map(|eid| self.map_enum(eid)),
            },
            ExprKind::FloatBin { op, lhs, rhs } => ExprKind::FloatBin {
                op: *op,
                lhs: Box::new(self.map_expr(lhs)),
                rhs: Box::new(self.map_expr(rhs)),
            },
            ExprKind::IntPow {
                lhs,
                rhs,
                operand_rep,
                mode,
            } => ExprKind::IntPow {
                lhs: Box::new(self.map_expr(lhs)),
                rhs: Box::new(self.map_expr(rhs)),
                operand_rep: *operand_rep,
                mode: *mode,
            },
            ExprKind::FloatPow { lhs, rhs } => ExprKind::FloatPow {
                lhs: Box::new(self.map_expr(lhs)),
                rhs: Box::new(self.map_expr(rhs)),
            },
            ExprKind::IntCmp {
                op,
                lhs,
                rhs,
                operand_rep,
            } => ExprKind::IntCmp {
                op: *op,
                lhs: Box::new(self.map_expr(lhs)),
                rhs: Box::new(self.map_expr(rhs)),
                operand_rep: *operand_rep,
            },
            ExprKind::FloatCmp { op, lhs, rhs } => ExprKind::FloatCmp {
                op: *op,
                lhs: Box::new(self.map_expr(lhs)),
                rhs: Box::new(self.map_expr(rhs)),
            },
            ExprKind::BoolEq { eq, lhs, rhs } => ExprKind::BoolEq {
                eq: *eq,
                lhs: Box::new(self.map_expr(lhs)),
                rhs: Box::new(self.map_expr(rhs)),
            },
            ExprKind::StrCmp { op, lhs, rhs } => ExprKind::StrCmp {
                op: *op,
                lhs: Box::new(self.map_expr(lhs)),
                rhs: Box::new(self.map_expr(rhs)),
            },
            ExprKind::DeepEq { eq, lhs, rhs } => ExprKind::DeepEq {
                eq: *eq,
                lhs: Box::new(self.map_expr(lhs)),
                rhs: Box::new(self.map_expr(rhs)),
            },
            ExprKind::And(a, b) => {
                ExprKind::And(Box::new(self.map_expr(a)), Box::new(self.map_expr(b)))
            }
            ExprKind::Or(a, b) => {
                ExprKind::Or(Box::new(self.map_expr(a)), Box::new(self.map_expr(b)))
            }
            ExprKind::StrConcat(a, b) => {
                ExprKind::StrConcat(Box::new(self.map_expr(a)), Box::new(self.map_expr(b)))
            }
            ExprKind::ToString(x) => ExprKind::ToString(Box::new(self.map_expr(x))),
            ExprKind::StrSplit { s, sep } => ExprKind::StrSplit {
                s: Box::new(self.map_expr(s)),
                sep: Box::new(self.map_expr(sep)),
            },
            ExprKind::StrSlice { s, start, end } => ExprKind::StrSlice {
                s: Box::new(self.map_expr(s)),
                start: Box::new(self.map_expr(start)),
                end: Box::new(self.map_expr(end)),
            },
            ExprKind::StrStartsWith { s, prefix } => ExprKind::StrStartsWith {
                s: Box::new(self.map_expr(s)),
                prefix: Box::new(self.map_expr(prefix)),
            },
            ExprKind::StrEndsWith { s, suffix } => ExprKind::StrEndsWith {
                s: Box::new(self.map_expr(s)),
                suffix: Box::new(self.map_expr(suffix)),
            },
            ExprKind::StrContains { s, needle } => ExprKind::StrContains {
                s: Box::new(self.map_expr(s)),
                needle: Box::new(self.map_expr(needle)),
            },
            ExprKind::StrIndexOf {
                s,
                needle,
                option_enum_id,
            } => ExprKind::StrIndexOf {
                s: Box::new(self.map_expr(s)),
                needle: Box::new(self.map_expr(needle)),
                option_enum_id: self.map_enum(*option_enum_id),
            },
            ExprKind::StrChars(x) => ExprKind::StrChars(Box::new(self.map_expr(x))),
            ExprKind::StrCode(x) => ExprKind::StrCode(Box::new(self.map_expr(x))),
            ExprKind::StrCharFromCode {
                code,
                result_enum_id,
            } => ExprKind::StrCharFromCode {
                code: Box::new(self.map_expr(code)),
                result_enum_id: self.map_enum(*result_enum_id),
            },
            ExprKind::StrParseInt { s, result_enum_id } => ExprKind::StrParseInt {
                s: Box::new(self.map_expr(s)),
                result_enum_id: self.map_enum(*result_enum_id),
            },
            ExprKind::StrParseFloat { s, result_enum_id } => ExprKind::StrParseFloat {
                s: Box::new(self.map_expr(s)),
                result_enum_id: self.map_enum(*result_enum_id),
            },
            ExprKind::StrToUtf8Bytes(x) => ExprKind::StrToUtf8Bytes(Box::new(self.map_expr(x))),
            ExprKind::StrFromUtf8Bytes {
                bytes,
                result_enum_id,
            } => ExprKind::StrFromUtf8Bytes {
                bytes: Box::new(self.map_expr(bytes)),
                result_enum_id: self.map_enum(*result_enum_id),
            },
            ExprKind::IntToFloat(x) => ExprKind::IntToFloat(Box::new(self.map_expr(x))),
            ExprKind::FloatAbs(x) => ExprKind::FloatAbs(Box::new(self.map_expr(x))),
            ExprKind::FloatSqrt(x) => ExprKind::FloatSqrt(Box::new(self.map_expr(x))),
            ExprKind::FloatFloor(x) => ExprKind::FloatFloor(Box::new(self.map_expr(x))),
            ExprKind::FloatCeil(x) => ExprKind::FloatCeil(Box::new(self.map_expr(x))),
            ExprKind::FloatRound(x) => ExprKind::FloatRound(Box::new(self.map_expr(x))),
            ExprKind::RefNew(x) => ExprKind::RefNew(Box::new(self.map_expr(x))),
            ExprKind::RefGet(x) => ExprKind::RefGet(Box::new(self.map_expr(x))),
            ExprKind::RefSet { cell, value } => ExprKind::RefSet {
                cell: Box::new(self.map_expr(cell)),
                value: Box::new(self.map_expr(value)),
            },
            ExprKind::VecLit { elem_rep, elems } => ExprKind::VecLit {
                elem_rep: self.map_rep(elem_rep),
                elems: elems.iter().map(|e| self.map_expr(e)).collect(),
            },
            ExprKind::VecLen(x) => ExprKind::VecLen(Box::new(self.map_expr(x))),
            ExprKind::StrLen(x) => ExprKind::StrLen(Box::new(self.map_expr(x))),
            ExprKind::VecGet {
                vec,
                index,
                proven_in_bounds,
            } => ExprKind::VecGet {
                vec: Box::new(self.map_expr(vec)),
                index: Box::new(self.map_expr(index)),
                proven_in_bounds: *proven_in_bounds,
            },
            ExprKind::VecPush { vec, elem } => ExprKind::VecPush {
                vec: Box::new(self.map_expr(vec)),
                elem: Box::new(self.map_expr(elem)),
            },
            ExprKind::VecSet {
                vec,
                index,
                elem,
                proven_in_bounds,
            } => ExprKind::VecSet {
                vec: Box::new(self.map_expr(vec)),
                index: Box::new(self.map_expr(index)),
                elem: Box::new(self.map_expr(elem)),
                proven_in_bounds: *proven_in_bounds,
            },
            ExprKind::StructLit { struct_id, fields } => ExprKind::StructLit {
                struct_id: self.map_struct(*struct_id),
                fields: fields.iter().map(|f| self.map_expr(f)).collect(),
            },
            ExprKind::FieldGet {
                base,
                struct_id,
                field_index,
            } => ExprKind::FieldGet {
                base: Box::new(self.map_expr(base)),
                struct_id: self.map_struct(*struct_id),
                field_index: *field_index,
            },
            ExprKind::EnumLit {
                enum_id,
                variant_index,
                fields,
            } => ExprKind::EnumLit {
                enum_id: self.map_enum(*enum_id),
                variant_index: *variant_index,
                fields: fields.iter().map(|f| self.map_expr(f)).collect(),
            },
            ExprKind::SwitchTag {
                scrutinee,
                enum_id,
                arms,
                default,
            } => ExprKind::SwitchTag {
                scrutinee: Box::new(self.map_expr(scrutinee)),
                enum_id: self.map_enum(*enum_id),
                arms: arms
                    .iter()
                    .map(|a| TagArm {
                        variant_index: a.variant_index,
                        bindings: a
                            .bindings
                            .iter()
                            .map(|(lid, r)| (*lid, self.map_rep(r)))
                            .collect(),
                        body: self.map_block(&a.body),
                    })
                    .collect(),
                default: default.as_ref().map(|d| self.map_block(d)),
            },
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => ExprKind::If {
                cond: Box::new(self.map_expr(cond)),
                then_branch: self.map_block(then_branch),
                else_branch: else_branch.as_ref().map(|eb| self.map_block(eb)),
            },
            ExprKind::Block(b) => ExprKind::Block(self.map_block(b)),
            ExprKind::CallDirect { callee, args } => ExprKind::CallDirect {
                callee: self.map_fn(*callee),
                args: args.iter().map(|a| self.map_expr(a)).collect(),
            },
            ExprKind::CallExtern { extern_id, args } => ExprKind::CallExtern {
                extern_id: *extern_id,
                args: args.iter().map(|a| self.map_expr(a)).collect(),
            },
            ExprKind::AsyncSleep(x) => ExprKind::AsyncSleep(Box::new(self.map_expr(x))),
            ExprKind::AsyncYield => ExprKind::AsyncYield,
            ExprKind::ParallelAll { jobs, elem_rep } => ExprKind::ParallelAll {
                jobs: Box::new(self.map_expr(jobs)),
                elem_rep: self.map_rep(elem_rep),
            },
            ExprKind::ParallelJoin {
                left,
                right,
                combine,
            } => ExprKind::ParallelJoin {
                left: Box::new(self.map_expr(left)),
                right: Box::new(self.map_expr(right)),
                combine: Box::new(self.map_expr(combine)),
            },
            ExprKind::Closure {
                captures,
                params,
                ret,
                takes_ctx,
                body,
            } => ExprKind::Closure {
                captures: captures
                    .iter()
                    .map(|(lid, n, r, e)| (*lid, n.clone(), self.map_rep(r), self.map_expr(e)))
                    .collect(),
                params: params
                    .iter()
                    .map(|p| Param {
                        id: p.id,
                        name: p.name.clone(),
                        rep: self.map_rep(&p.rep),
                    })
                    .collect(),
                ret: self.map_rep(ret),
                takes_ctx: *takes_ctx,
                body: self.map_block(body),
            },
            ExprKind::CallIndirect { callee, args } => ExprKind::CallIndirect {
                callee: Box::new(self.map_expr(callee)),
                args: args.iter().map(|a| self.map_expr(a)).collect(),
            },
            ExprKind::Perform { op, args } => ExprKind::Perform {
                op: op.clone(),
                args: args.iter().map(|a| self.map_expr(a)).collect(),
            },
            ExprKind::Handle {
                handler_id,
                arms,
                body,
            } => ExprKind::Handle {
                handler_id: self.map_handler(*handler_id),
                arms: arms
                    .iter()
                    .map(|a| HandlerArm {
                        op: a.op.clone(),
                        captures: a
                            .captures
                            .iter()
                            .map(|(lid, n, r, e)| {
                                (*lid, n.clone(), self.map_rep(r), self.map_expr(e))
                            })
                            .collect(),
                        params: a
                            .params
                            .iter()
                            .map(|p| Param {
                                id: p.id,
                                name: p.name.clone(),
                                rep: self.map_rep(&p.rep),
                            })
                            .collect(),
                        ret: self.map_rep(&a.ret),
                        body: self.map_block(&a.body),
                        span: a.span,
                    })
                    .collect(),
                body: self.map_block(body),
            },
            ExprKind::Exit { handler_id, value } => ExprKind::Exit {
                handler_id: self.map_handler(*handler_id),
                value: Box::new(self.map_expr(value)),
            },
            ExprKind::Panic(x) => ExprKind::Panic(Box::new(self.map_expr(x))),
        };
        Expr::new(kind, rep, span)
    }
}

fn fn_uses_unhandled_http(
    prog: &Program,
    fid: FnId,
    handled: bool,
    visited: &mut HashSet<(FnId, bool)>,
) -> bool {
    if !visited.insert((fid, handled)) {
        return false;
    }
    let Some(f) = prog.func(fid) else {
        return false;
    };
    block_uses_http(prog, &f.body, handled, visited)
}

fn block_uses_http(
    prog: &Program,
    b: &Block,
    handled: bool,
    visited: &mut HashSet<(FnId, bool)>,
) -> bool {
    b.stmts.iter().any(|s| match s {
        Stmt::Let { init: e, .. }
        | Stmt::Assign { value: e, .. }
        | Stmt::Return { value: Some(e), .. }
        | Stmt::Expr(e) => expr_uses_http(prog, e, handled, visited),
        Stmt::While { cond, body, .. } => {
            expr_uses_http(prog, cond, handled, visited)
                || block_uses_http(prog, body, handled, visited)
        }
        Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => false,
    }) || b
        .tail
        .as_deref()
        .is_some_and(|e| expr_uses_http(prog, e, handled, visited))
}

fn expr_uses_http(
    prog: &Program,
    e: &Expr,
    handled: bool,
    visited: &mut HashSet<(FnId, bool)>,
) -> bool {
    match &e.kind {
        ExprKind::Perform { op, args } => {
            (op.0 == HTTP_SEND_OP && !handled)
                || args
                    .iter()
                    .any(|a| expr_uses_http(prog, a, handled, visited))
        }
        ExprKind::Handle { arms, body, .. } => {
            let body_handled = handled || arms.iter().any(|a| a.op.0 == HTTP_SEND_OP);
            arms.iter().any(|a| {
                a.captures
                    .iter()
                    .any(|(_, _, _, ce)| expr_uses_http(prog, ce, handled, visited))
                    || block_uses_http(prog, &a.body, handled, visited)
            }) || block_uses_http(prog, body, body_handled, visited)
        }
        ExprKind::Closure { captures, body, .. } => {
            captures
                .iter()
                .any(|(_, _, _, ce)| expr_uses_http(prog, ce, handled, visited))
                || block_uses_http(prog, body, false, visited)
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_uses_http(prog, cond, handled, visited)
                || block_uses_http(prog, then_branch, handled, visited)
                || else_branch
                    .as_ref()
                    .is_some_and(|b| block_uses_http(prog, b, handled, visited))
        }
        ExprKind::SwitchTag {
            scrutinee,
            arms,
            default,
            ..
        } => {
            expr_uses_http(prog, scrutinee, handled, visited)
                || arms
                    .iter()
                    .any(|a| block_uses_http(prog, &a.body, handled, visited))
                || default
                    .as_ref()
                    .is_some_and(|b| block_uses_http(prog, b, handled, visited))
        }
        ExprKind::Block(b) => block_uses_http(prog, b, handled, visited),
        ExprKind::Lit(_) | ExprKind::Local(_) | ExprKind::AsyncYield => false,
        ExprKind::IntCast { expr: x, .. }
        | ExprKind::IntNeg { expr: x, .. }
        | ExprKind::IntBitNot(x)
        | ExprKind::IntU8Mask(x)
        | ExprKind::FloatNeg(x)
        | ExprKind::Not(x)
        | ExprKind::ToString(x)
        | ExprKind::StrChars(x)
        | ExprKind::StrCode(x)
        | ExprKind::StrCharFromCode { code: x, .. }
        | ExprKind::StrParseInt { s: x, .. }
        | ExprKind::StrParseFloat { s: x, .. }
        | ExprKind::StrToUtf8Bytes(x)
        | ExprKind::StrFromUtf8Bytes { bytes: x, .. }
        | ExprKind::IntToFloat(x)
        | ExprKind::FloatAbs(x)
        | ExprKind::FloatSqrt(x)
        | ExprKind::FloatFloor(x)
        | ExprKind::FloatCeil(x)
        | ExprKind::FloatRound(x)
        | ExprKind::RefNew(x)
        | ExprKind::RefGet(x)
        | ExprKind::VecLen(x)
        | ExprKind::StrLen(x)
        | ExprKind::FieldGet { base: x, .. }
        | ExprKind::AsyncSleep(x)
        | ExprKind::ParallelAll { jobs: x, .. }
        | ExprKind::Exit { value: x, .. }
        | ExprKind::Panic(x) => expr_uses_http(prog, x, handled, visited),
        ExprKind::IntBin { lhs: a, rhs: b, .. }
        | ExprKind::IntBitBin { lhs: a, rhs: b, .. }
        | ExprKind::FloatBin { lhs: a, rhs: b, .. }
        | ExprKind::IntPow { lhs: a, rhs: b, .. }
        | ExprKind::FloatPow { lhs: a, rhs: b }
        | ExprKind::IntCmp { lhs: a, rhs: b, .. }
        | ExprKind::FloatCmp { lhs: a, rhs: b, .. }
        | ExprKind::BoolEq { lhs: a, rhs: b, .. }
        | ExprKind::StrCmp { lhs: a, rhs: b, .. }
        | ExprKind::DeepEq { lhs: a, rhs: b, .. }
        | ExprKind::And(a, b)
        | ExprKind::Or(a, b)
        | ExprKind::StrConcat(a, b)
        | ExprKind::StrSplit { s: a, sep: b }
        | ExprKind::StrStartsWith { s: a, prefix: b }
        | ExprKind::StrEndsWith { s: a, suffix: b }
        | ExprKind::StrContains { s: a, needle: b }
        | ExprKind::StrIndexOf {
            s: a, needle: b, ..
        }
        | ExprKind::RefSet { cell: a, value: b }
        | ExprKind::VecGet {
            vec: a, index: b, ..
        }
        | ExprKind::VecPush { vec: a, elem: b } => {
            expr_uses_http(prog, a, handled, visited) || expr_uses_http(prog, b, handled, visited)
        }
        ExprKind::StrSlice {
            s: a,
            start: b,
            end: c,
        }
        | ExprKind::VecSet {
            vec: a,
            index: b,
            elem: c,
            ..
        }
        | ExprKind::ParallelJoin {
            left: a,
            right: b,
            combine: c,
        } => {
            expr_uses_http(prog, a, handled, visited)
                || expr_uses_http(prog, b, handled, visited)
                || expr_uses_http(prog, c, handled, visited)
        }
        ExprKind::CallDirect { callee, args } => {
            args.iter()
                .any(|x| expr_uses_http(prog, x, handled, visited))
                || fn_uses_unhandled_http(prog, *callee, handled, visited)
        }
        ExprKind::VecLit { elems: xs, .. }
        | ExprKind::StructLit { fields: xs, .. }
        | ExprKind::EnumLit { fields: xs, .. }
        | ExprKind::CallExtern { args: xs, .. }
        | ExprKind::NativeSys { args: xs, .. } => {
            xs.iter().any(|x| expr_uses_http(prog, x, handled, visited))
        }
        ExprKind::CallIndirect { callee, args } => {
            expr_uses_http(prog, callee, handled, visited)
                || args
                    .iter()
                    .any(|x| expr_uses_http(prog, x, handled, visited))
        }
    }
}

fn max_handler_in_block(b: &Block) -> u32 {
    let mut m = 0u32;
    for s in &b.stmts {
        match s {
            Stmt::Let { init: e, .. }
            | Stmt::Assign { value: e, .. }
            | Stmt::Return { value: Some(e), .. }
            | Stmt::Expr(e) => m = m.max(max_handler_in_expr(e)),
            Stmt::While { cond, body, .. } => {
                m = m
                    .max(max_handler_in_expr(cond))
                    .max(max_handler_in_block(body));
            }
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        m = m.max(max_handler_in_expr(t));
    }
    m
}

fn max_handler_in_expr(e: &Expr) -> u32 {
    match &e.kind {
        ExprKind::Handle {
            handler_id,
            arms,
            body,
        } => {
            let mut m = handler_id.0 + 1;
            for a in arms {
                for (_, _, _, ce) in &a.captures {
                    m = m.max(max_handler_in_expr(ce));
                }
                m = m.max(max_handler_in_block(&a.body));
            }
            m.max(max_handler_in_block(body))
        }
        ExprKind::Closure { captures, body, .. } => {
            let mut m = max_handler_in_block(body);
            for (_, _, _, ce) in captures {
                m = m.max(max_handler_in_expr(ce));
            }
            m
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => max_handler_in_expr(cond)
            .max(max_handler_in_block(then_branch))
            .max(else_branch.as_ref().map_or(0, max_handler_in_block)),
        ExprKind::SwitchTag {
            scrutinee,
            arms,
            default,
            ..
        } => {
            let mut m = max_handler_in_expr(scrutinee)
                .max(default.as_ref().map_or(0, max_handler_in_block));
            for a in arms {
                m = m.max(max_handler_in_block(&a.body));
            }
            m
        }
        ExprKind::Block(b) => max_handler_in_block(b),
        ExprKind::IntCast { expr: x, .. }
        | ExprKind::IntNeg { expr: x, .. }
        | ExprKind::IntBitNot(x)
        | ExprKind::IntU8Mask(x)
        | ExprKind::FloatNeg(x)
        | ExprKind::Not(x)
        | ExprKind::ToString(x)
        | ExprKind::StrChars(x)
        | ExprKind::StrCode(x)
        | ExprKind::StrCharFromCode { code: x, .. }
        | ExprKind::StrParseInt { s: x, .. }
        | ExprKind::StrParseFloat { s: x, .. }
        | ExprKind::StrToUtf8Bytes(x)
        | ExprKind::StrFromUtf8Bytes { bytes: x, .. }
        | ExprKind::IntToFloat(x)
        | ExprKind::FloatAbs(x)
        | ExprKind::FloatSqrt(x)
        | ExprKind::FloatFloor(x)
        | ExprKind::FloatCeil(x)
        | ExprKind::FloatRound(x)
        | ExprKind::RefNew(x)
        | ExprKind::RefGet(x)
        | ExprKind::VecLen(x)
        | ExprKind::StrLen(x)
        | ExprKind::FieldGet { base: x, .. }
        | ExprKind::AsyncSleep(x)
        | ExprKind::ParallelAll { jobs: x, .. }
        | ExprKind::Exit { value: x, .. }
        | ExprKind::Panic(x) => max_handler_in_expr(x),
        ExprKind::IntBin { lhs: a, rhs: b, .. }
        | ExprKind::IntBitBin { lhs: a, rhs: b, .. }
        | ExprKind::FloatBin { lhs: a, rhs: b, .. }
        | ExprKind::IntPow { lhs: a, rhs: b, .. }
        | ExprKind::FloatPow { lhs: a, rhs: b }
        | ExprKind::IntCmp { lhs: a, rhs: b, .. }
        | ExprKind::FloatCmp { lhs: a, rhs: b, .. }
        | ExprKind::BoolEq { lhs: a, rhs: b, .. }
        | ExprKind::StrCmp { lhs: a, rhs: b, .. }
        | ExprKind::DeepEq { lhs: a, rhs: b, .. }
        | ExprKind::And(a, b)
        | ExprKind::Or(a, b)
        | ExprKind::StrConcat(a, b)
        | ExprKind::StrSplit { s: a, sep: b }
        | ExprKind::StrStartsWith { s: a, prefix: b }
        | ExprKind::StrEndsWith { s: a, suffix: b }
        | ExprKind::StrContains { s: a, needle: b }
        | ExprKind::StrIndexOf {
            s: a, needle: b, ..
        }
        | ExprKind::RefSet { cell: a, value: b }
        | ExprKind::VecGet {
            vec: a, index: b, ..
        }
        | ExprKind::VecPush { vec: a, elem: b } => {
            max_handler_in_expr(a).max(max_handler_in_expr(b))
        }
        ExprKind::StrSlice {
            s: a,
            start: b,
            end: c,
        }
        | ExprKind::VecSet {
            vec: a,
            index: b,
            elem: c,
            ..
        }
        | ExprKind::ParallelJoin {
            left: a,
            right: b,
            combine: c,
        } => max_handler_in_expr(a)
            .max(max_handler_in_expr(b))
            .max(max_handler_in_expr(c)),
        ExprKind::VecLit { elems: xs, .. }
        | ExprKind::StructLit { fields: xs, .. }
        | ExprKind::EnumLit { fields: xs, .. }
        | ExprKind::CallDirect { args: xs, .. }
        | ExprKind::CallExtern { args: xs, .. }
        | ExprKind::Perform { args: xs, .. }
        | ExprKind::NativeSys { args: xs, .. } => {
            xs.iter().map(max_handler_in_expr).max().unwrap_or(0)
        }
        ExprKind::CallIndirect { callee, args } => {
            max_handler_in_expr(callee).max(args.iter().map(max_handler_in_expr).max().unwrap_or(0))
        }
        ExprKind::Lit(_) | ExprKind::Local(_) | ExprKind::AsyncYield => 0,
    }
}
