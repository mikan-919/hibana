//! Typed Core IR 自己検算器（IR Validator）。
//!
//! すべての最適化後および各バックエンドへの入力前に、局所変数スコープ・可変性・
//! `PhysicalRep` 整合性・構造体／列挙型／関数 ID 参照の健全性を高速に検証する。

use crate::{
    Block, EnumId, Expr, ExprKind, ExternFnId, FnId, Function, HandlerId, Lit, LocalId,
    PhysicalRep, Program, Stmt, StructId,
};
use hibana_span::{Error, R, Span};
use std::collections::{HashMap, HashSet};

/// `Program` 全体の `PhysicalRep` および参照整合性を検証する。
pub fn validate_program(program: &Program) -> R<()> {
    let structs: HashMap<StructId, _> = program.structs.iter().map(|s| (s.id, s)).collect();
    let enums: HashMap<EnumId, _> = program.enums.iter().map(|e| (e.id, e)).collect();
    let externs: HashMap<ExternFnId, _> = program.externs.iter().map(|e| (e.id, e)).collect();
    let fns: HashMap<FnId, _> = program.functions.iter().map(|f| (f.id, f)).collect();

    if let Some(entry_id) = program.entry
        && !fns.contains_key(&entry_id)
    {
        return Err(Error::new("Core IR 検証失敗: entry FnId が存在しません"));
    }
    if let Some(nh_id) = program.native_http_handler
        && !fns.contains_key(&nh_id)
    {
        return Err(Error::new(
            "Core IR 検証失敗: native_http_handler FnId が存在しません",
        ));
    }
    for (_, tfid) in &program.tests {
        if !fns.contains_key(tfid) {
            return Err(Error::new("Core IR 検証失敗: test FnId が存在しません"));
        }
    }

    let ctx = ValCtx {
        structs,
        enums,
        externs,
        fns,
    };
    for func in &program.functions {
        ctx.validate_fn(func)?;
    }
    Ok(())
}

struct ValCtx<'a> {
    structs: HashMap<StructId, &'a crate::StructDef>,
    enums: HashMap<EnumId, &'a crate::EnumDef>,
    externs: HashMap<ExternFnId, &'a crate::ExternFnDef>,
    fns: HashMap<FnId, &'a Function>,
}

#[derive(Clone)]
struct ScopeEnv {
    locals: HashMap<LocalId, (PhysicalRep, bool)>,
    fn_ret: PhysicalRep,
    active_handlers: HashSet<HandlerId>,
}

impl<'a> ValCtx<'a> {
    fn validate_fn(&self, func: &Function) -> R<()> {
        let mut locals = HashMap::with_capacity(func.params.len() + 8);
        for p in &func.params {
            locals.insert(p.id, (p.rep.clone(), false));
        }
        let mut env = ScopeEnv {
            locals,
            fn_ret: func.ret.clone(),
            active_handlers: HashSet::new(),
        };
        self.validate_block(&func.body, &mut env, func.span)?;
        if !rep_compatible(&func.body.rep, &func.ret) {
            return Err(Error::new(format!(
                "Core IR 検証失敗: 関数 {} の戻り値表現 {:?} と本体 {:?} が不整合です",
                func.name, func.ret, func.body.rep
            ))
            .at(func.span));
        }
        Ok(())
    }

    fn validate_block(&self, block: &Block, env: &mut ScopeEnv, span: Span) -> R<()> {
        let saved_locals = env.locals.clone();
        for s in &block.stmts {
            match s {
                Stmt::Let {
                    id,
                    mutable,
                    rep,
                    init,
                    span: sspan,
                    ..
                } => {
                    self.validate_expr(init, env)?;
                    if !rep_compatible(&init.rep, rep) {
                        return Err(Error::new(format!(
                            "Core IR 検証失敗: Let {:?} の型 {:?} と初期値 {:?} が不整合",
                            id, rep, init.rep
                        ))
                        .at(*sspan));
                    }
                    env.locals.insert(*id, (rep.clone(), *mutable));
                }
                Stmt::Assign {
                    target,
                    value,
                    span: sspan,
                } => {
                    self.validate_expr(value, env)?;
                    let Some((trep, mutable)) = env.locals.get(target) else {
                        return Err(Error::new(format!(
                            "Core IR 検証失敗: 未定義変数 {:?} への代入",
                            target
                        ))
                        .at(*sspan));
                    };
                    if !*mutable {
                        return Err(Error::new(format!(
                            "Core IR 検証失敗: 不変変数 {:?} への代入",
                            target
                        ))
                        .at(*sspan));
                    }
                    if !rep_compatible(&value.rep, trep) {
                        return Err(
                            Error::new("Core IR 検証失敗: Assign の型表現不整合").at(*sspan)
                        );
                    }
                }
                Stmt::While {
                    cond,
                    body,
                    span: sspan,
                } => {
                    self.validate_expr(cond, env)?;
                    if !rep_compatible(&cond.rep, &PhysicalRep::Bool) {
                        return Err(
                            Error::new("Core IR 検証失敗: While 条件が Bool でない").at(*sspan)
                        );
                    }
                    self.validate_block(body, env, *sspan)?;
                }
                Stmt::Return {
                    value: Some(e),
                    span: sspan,
                } => {
                    self.validate_expr(e, env)?;
                    if !rep_compatible(&e.rep, &env.fn_ret) {
                        return Err(Error::new(
                            "Core IR 検証失敗: Return 値と関数戻り値表現が不整合",
                        )
                        .at(*sspan));
                    }
                }
                Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
                Stmt::Expr(e) => self.validate_expr(e, env)?,
            }
        }
        if let Some(tail) = &block.tail {
            self.validate_expr(tail, env)?;
            if !rep_compatible(&tail.rep, &block.rep) {
                return Err(Error::new(format!(
                    "Core IR 検証失敗: Block 末尾式 {:?} と Block 表現 {:?} が不整合",
                    tail.rep, block.rep
                ))
                .at(span));
            }
        }
        env.locals = saved_locals;
        Ok(())
    }

    fn validate_expr(&self, expr: &Expr, env: &mut ScopeEnv) -> R<()> {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Lit(lit) => {
                let ok = match lit {
                    Lit::Unit => expr.rep == PhysicalRep::Unit,
                    Lit::Bool(_) => expr.rep == PhysicalRep::Bool,
                    Lit::Int(_) => matches!(expr.rep, PhysicalRep::Int(_)),
                    Lit::Float(_) => expr.rep == PhysicalRep::Float64,
                    Lit::Str(_) => expr.rep == PhysicalRep::Str,
                };
                if !ok {
                    return Err(
                        Error::new("Core IR 検証失敗: Lit と PhysicalRep が不整合").at(span)
                    );
                }
            }
            ExprKind::Local(id) => {
                let Some((lrep, _)) = env.locals.get(id) else {
                    return Err(
                        Error::new(format!("Core IR 検証失敗: 未定義 Local {:?}", id)).at(span),
                    );
                };
                if *lrep != expr.rep {
                    return Err(
                        Error::new("Core IR 検証失敗: Local 参照の PhysicalRep 不一致").at(span),
                    );
                }
            }
            ExprKind::IntCast {
                expr: inner,
                from,
                to,
                ..
            } => {
                self.validate_expr(inner, env)?;
                if !rep_compatible(&inner.rep, &PhysicalRep::Int(*from))
                    || expr.rep != PhysicalRep::Int(*to)
                {
                    return Err(Error::new("Core IR 検証失敗: IntCast の IntRep 不整合").at(span));
                }
            }
            ExprKind::IntNeg { expr: inner, .. } => {
                self.validate_expr(inner, env)?;
                if !matches!(expr.rep, PhysicalRep::Int(_))
                    || !rep_compatible(&inner.rep, &expr.rep)
                {
                    return Err(Error::new("Core IR 検証失敗: IntNeg の表現不整合").at(span));
                }
            }
            ExprKind::IntToFloat(inner) => {
                self.validate_expr(inner, env)?;
                if !rep_compatible(&inner.rep, &PhysicalRep::Int(crate::IntRep::Int64))
                    || expr.rep != PhysicalRep::Float64
                {
                    return Err(Error::new("Core IR 検証失敗: IntToFloat の表現不整合").at(span));
                }
            }
            ExprKind::FloatNeg(inner) | ExprKind::FloatAbs(inner) | ExprKind::FloatSqrt(inner) => {
                self.validate_expr(inner, env)?;
                if !rep_compatible(&inner.rep, &PhysicalRep::Float64)
                    || expr.rep != PhysicalRep::Float64
                {
                    return Err(Error::new("Core IR 検証失敗: Float 単項演算の表現不整合").at(span));
                }
            }
            ExprKind::FloatFloor(inner)
            | ExprKind::FloatCeil(inner)
            | ExprKind::FloatRound(inner) => {
                self.validate_expr(inner, env)?;
                if !rep_compatible(&inner.rep, &PhysicalRep::Float64)
                    || !matches!(expr.rep, PhysicalRep::Int(_))
                {
                    return Err(Error::new("Core IR 検証失敗: Float 丸め演算の表現不整合").at(span));
                }
            }
            ExprKind::Not(inner) => {
                self.validate_expr(inner, env)?;
                if !rep_compatible(&inner.rep, &PhysicalRep::Bool) || expr.rep != PhysicalRep::Bool
                {
                    return Err(Error::new("Core IR 検証失敗: Not の表現不整合").at(span));
                }
            }
            ExprKind::IntBitNot(inner) => {
                self.validate_expr(inner, env)?;
                let target = PhysicalRep::Int(crate::IntRep::Int64);
                if !rep_compatible(&inner.rep, &target) || expr.rep != target {
                    return Err(Error::new("Core IR 検証失敗: IntBitNot の表現不整合").at(span));
                }
            }
            ExprKind::IntU8Mask(inner) => {
                self.validate_expr(inner, env)?;
                if !rep_compatible(&inner.rep, &PhysicalRep::Int(crate::IntRep::Int64))
                    || expr.rep != PhysicalRep::Int(crate::IntRep::UInt8)
                {
                    return Err(Error::new("Core IR 検証失敗: IntU8Mask の表現不整合").at(span));
                }
            }
            ExprKind::IntBitBin { lhs, rhs, .. } => {
                self.validate_expr(lhs, env)?;
                self.validate_expr(rhs, env)?;
                let target = PhysicalRep::Int(crate::IntRep::Int64);
                if !rep_compatible(&lhs.rep, &target)
                    || !rep_compatible(&rhs.rep, &target)
                    || expr.rep != target
                {
                    return Err(Error::new("Core IR 検証失敗: IntBitBin の表現不整合").at(span));
                }
            }
            ExprKind::NativeSys {
                args, aux_enum_id, ..
            } => {
                for a in args {
                    self.validate_expr(a, env)?;
                }
                if let Some(eid) = aux_enum_id
                    && !self.enums.contains_key(eid)
                {
                    return Err(Error::new("Core IR 検証失敗: NativeSys の EnumId 不明").at(span));
                }
            }
            ExprKind::IntBin {
                lhs,
                rhs,
                operand_rep,
                ..
            }
            | ExprKind::IntPow {
                lhs,
                rhs,
                operand_rep,
                ..
            } => {
                self.validate_expr(lhs, env)?;
                self.validate_expr(rhs, env)?;
                let target = PhysicalRep::Int(*operand_rep);
                if !rep_compatible(&lhs.rep, &target)
                    || !rep_compatible(&rhs.rep, &target)
                    || expr.rep != target
                {
                    return Err(Error::new(
                        "Core IR 検証失敗: IntBin/IntPow の operand_rep 不整合",
                    )
                    .at(span));
                }
            }
            ExprKind::IntCmp {
                lhs,
                rhs,
                operand_rep,
                ..
            } => {
                self.validate_expr(lhs, env)?;
                self.validate_expr(rhs, env)?;
                let target = PhysicalRep::Int(*operand_rep);
                if !rep_compatible(&lhs.rep, &target)
                    || !rep_compatible(&rhs.rep, &target)
                    || expr.rep != PhysicalRep::Bool
                {
                    return Err(Error::new("Core IR 検証失敗: IntCmp の表現不整合").at(span));
                }
            }
            ExprKind::FloatBin { lhs, rhs, .. } | ExprKind::FloatPow { lhs, rhs } => {
                self.validate_expr(lhs, env)?;
                self.validate_expr(rhs, env)?;
            }
            ExprKind::FloatCmp { lhs, rhs, .. }
            | ExprKind::BoolEq { lhs, rhs, .. }
            | ExprKind::StrCmp { lhs, rhs, .. }
            | ExprKind::DeepEq { lhs, rhs, .. }
            | ExprKind::And(lhs, rhs)
            | ExprKind::Or(lhs, rhs) => {
                self.validate_expr(lhs, env)?;
                self.validate_expr(rhs, env)?;
                if expr.rep != PhysicalRep::Bool {
                    return Err(
                        Error::new("Core IR 検証失敗: 論理/比較式の表現が Bool でない").at(span),
                    );
                }
            }
            ExprKind::StrConcat(a, b)
            | ExprKind::StrSplit { s: a, sep: b }
            | ExprKind::StrStartsWith { s: a, prefix: b }
            | ExprKind::StrEndsWith { s: a, suffix: b }
            | ExprKind::StrContains { s: a, needle: b }
            | ExprKind::RefSet { cell: a, value: b }
            | ExprKind::VecGet {
                vec: a, index: b, ..
            }
            | ExprKind::VecPush { vec: a, elem: b } => {
                self.validate_expr(a, env)?;
                self.validate_expr(b, env)?;
            }
            ExprKind::StrIndexOf {
                s,
                needle,
                option_enum_id,
            } => {
                self.validate_expr(s, env)?;
                self.validate_expr(needle, env)?;
                if !self.enums.contains_key(option_enum_id) {
                    return Err(Error::new("Core IR 検証失敗: StrIndexOf の EnumId 不明").at(span));
                }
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
                self.validate_expr(a, env)?;
                self.validate_expr(b, env)?;
                self.validate_expr(c, env)?;
            }
            ExprKind::ToString(x)
            | ExprKind::StrChars(x)
            | ExprKind::StrCode(x)
            | ExprKind::RefNew(x)
            | ExprKind::RefGet(x)
            | ExprKind::VecLen(x)
            | ExprKind::StrLen(x)
            | ExprKind::AsyncSleep(x)
            | ExprKind::ParallelAll { jobs: x, .. }
            | ExprKind::Panic(x) => {
                self.validate_expr(x, env)?;
            }
            ExprKind::StrParseInt { s, result_enum_id }
            | ExprKind::StrParseFloat { s, result_enum_id } => {
                self.validate_expr(s, env)?;
                if !self.enums.contains_key(result_enum_id) {
                    return Err(
                        Error::new("Core IR 検証失敗: StrParseInt/Float の EnumId 不明").at(span),
                    );
                }
            }
            ExprKind::StrCharFromCode {
                code,
                result_enum_id,
            } => {
                self.validate_expr(code, env)?;
                if !rep_compatible(&code.rep, &PhysicalRep::Int(crate::IntRep::Int64))
                    || !self.enums.contains_key(result_enum_id)
                {
                    return Err(Error::new(
                        "Core IR 検証失敗: StrCharFromCode の表現または EnumId 不整合",
                    )
                    .at(span));
                }
            }
            ExprKind::StrToUtf8Bytes(s) => {
                self.validate_expr(s, env)?;
                let expected = PhysicalRep::Vec(Box::new(PhysicalRep::Int(crate::IntRep::UInt8)));
                if !rep_compatible(&s.rep, &PhysicalRep::Str) || expr.rep != expected {
                    return Err(
                        Error::new("Core IR 検証失敗: StrToUtf8Bytes の表現不整合").at(span)
                    );
                }
            }
            ExprKind::StrFromUtf8Bytes {
                bytes,
                result_enum_id,
            } => {
                self.validate_expr(bytes, env)?;
                let bytes_ok = bytes.rep == PhysicalRep::Never
                    || matches!(
                        &bytes.rep,
                        PhysicalRep::Vec(elem) if matches!(elem.as_ref(), PhysicalRep::Int(_))
                    );
                if !bytes_ok || !self.enums.contains_key(result_enum_id) {
                    return Err(Error::new(
                        "Core IR 検証失敗: StrFromUtf8Bytes の表現または EnumId 不整合",
                    )
                    .at(span));
                }
            }
            ExprKind::VecLit { elems, .. } => {
                for e in elems {
                    self.validate_expr(e, env)?;
                }
            }
            ExprKind::StructLit { struct_id, fields } => {
                let Some(sdef) = self.structs.get(struct_id) else {
                    return Err(Error::new("Core IR 検証失敗: 未定義 StructId").at(span));
                };
                if fields.len() != sdef.fields.len() {
                    return Err(
                        Error::new("Core IR 検証失敗: StructLit フィールド数不一致").at(span)
                    );
                }
                for f in fields {
                    self.validate_expr(f, env)?;
                }
            }
            ExprKind::FieldGet {
                base,
                struct_id,
                field_index,
            } => {
                self.validate_expr(base, env)?;
                let Some(sdef) = self.structs.get(struct_id) else {
                    return Err(Error::new("Core IR 検証失敗: FieldGet の未定義 StructId").at(span));
                };
                if *field_index >= sdef.fields.len() {
                    return Err(
                        Error::new("Core IR 検証失敗: FieldGet インデックス範囲外").at(span)
                    );
                }
            }
            ExprKind::EnumLit {
                enum_id,
                variant_index,
                fields,
            } => {
                let Some(edef) = self.enums.get(enum_id) else {
                    return Err(Error::new("Core IR 検証失敗: 未定義 EnumId").at(span));
                };
                let Some(vdef) = edef.variants.get(*variant_index) else {
                    return Err(
                        Error::new("Core IR 検証失敗: EnumLit variant_index 範囲外").at(span)
                    );
                };
                if fields.len() != vdef.fields.len() {
                    return Err(Error::new("Core IR 検証失敗: EnumLit フィールド数不一致").at(span));
                }
                for f in fields {
                    self.validate_expr(f, env)?;
                }
            }
            ExprKind::SwitchTag {
                scrutinee,
                enum_id,
                arms,
                default,
            } => {
                self.validate_expr(scrutinee, env)?;
                if !self.enums.contains_key(enum_id) {
                    return Err(Error::new("Core IR 検証失敗: SwitchTag の未定義 EnumId").at(span));
                }
                for arm in arms {
                    let saved = env.locals.clone();
                    for (bopt, brep) in &arm.bindings {
                        if let Some(bid) = bopt {
                            env.locals.insert(*bid, (brep.clone(), false));
                        }
                    }
                    self.validate_block(&arm.body, env, span)?;
                    env.locals = saved;
                }
                if let Some(d) = default {
                    self.validate_block(d, env, span)?;
                }
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.validate_expr(cond, env)?;
                if !rep_compatible(&cond.rep, &PhysicalRep::Bool) {
                    return Err(Error::new("Core IR 検証失敗: If 条件が Bool でない").at(span));
                }
                self.validate_block(then_branch, env, span)?;
                if let Some(eb) = else_branch {
                    self.validate_block(eb, env, span)?;
                }
            }
            ExprKind::Block(b) => self.validate_block(b, env, span)?,
            ExprKind::CallDirect { callee, args } => {
                let Some(target) = self.fns.get(callee) else {
                    return Err(Error::new("Core IR 検証失敗: 未定義の CallDirect FnId").at(span));
                };
                if args.len() != target.params.len() {
                    return Err(Error::new("Core IR 検証失敗: CallDirect 引数個数不一致").at(span));
                }
                for (a, p) in args.iter().zip(&target.params) {
                    self.validate_expr(a, env)?;
                    if !rep_compatible(&a.rep, &p.rep) {
                        return Err(
                            Error::new("Core IR 検証失敗: CallDirect 引数表現不一致").at(span)
                        );
                    }
                }
            }
            ExprKind::CallExtern { extern_id, args } => {
                let Some(ext) = self.externs.get(extern_id) else {
                    return Err(Error::new("Core IR 検証失敗: 未定義 ExternFnId").at(span));
                };
                if args.len() != ext.params.len() {
                    return Err(Error::new("Core IR 検証失敗: CallExtern 引数個数不一致").at(span));
                }
                for a in args {
                    self.validate_expr(a, env)?;
                }
            }
            ExprKind::AsyncYield => {}
            ExprKind::Closure {
                captures,
                params,
                ret,
                body,
                ..
            } => {
                let mut inner_locals = HashMap::new();
                for (cid, _, crep, cexpr) in captures {
                    self.validate_expr(cexpr, env)?;
                    inner_locals.insert(*cid, (crep.clone(), false));
                }
                for p in params {
                    inner_locals.insert(p.id, (p.rep.clone(), false));
                }
                let mut inner_env = ScopeEnv {
                    locals: inner_locals,
                    fn_ret: ret.clone(),
                    active_handlers: env.active_handlers.clone(),
                };
                self.validate_block(body, &mut inner_env, span)?;
            }
            ExprKind::CallIndirect { callee, args } => {
                self.validate_expr(callee, env)?;
                for a in args {
                    self.validate_expr(a, env)?;
                }
            }
            ExprKind::Perform { args, .. } => {
                for a in args {
                    self.validate_expr(a, env)?;
                }
            }
            ExprKind::Handle {
                handler_id,
                arms,
                body,
            } => {
                let mut arm_handlers = env.active_handlers.clone();
                arm_handlers.insert(*handler_id);
                for arm in arms {
                    let mut arm_locals = HashMap::new();
                    for (cid, _, crep, cexpr) in &arm.captures {
                        self.validate_expr(cexpr, env)?;
                        arm_locals.insert(*cid, (crep.clone(), false));
                    }
                    for p in &arm.params {
                        arm_locals.insert(p.id, (p.rep.clone(), false));
                    }
                    let mut arm_env = ScopeEnv {
                        locals: arm_locals,
                        fn_ret: arm.ret.clone(),
                        active_handlers: arm_handlers.clone(),
                    };
                    self.validate_block(&arm.body, &mut arm_env, arm.span)?;
                }
                self.validate_block(body, env, span)?;
            }
            ExprKind::Exit { handler_id, value } => {
                self.validate_expr(value, env)?;
                if !env.active_handlers.contains(handler_id) {
                    return Err(
                        Error::new("Core IR 検証失敗: スコープ外の Exit HandlerId").at(span)
                    );
                }
            }
        }
        Ok(())
    }
}

fn rep_compatible(actual: &PhysicalRep, expected: &PhysicalRep) -> bool {
    *actual == PhysicalRep::Never || *expected == PhysicalRep::Unit || actual == expected
}
