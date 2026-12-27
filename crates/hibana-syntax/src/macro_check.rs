//! マクロ定義の静的型検査（`syn<Kind>` フィールド検査・`quote` 検査）。

use crate::ast::{
    BinaryOp, Block, Expr, ExprKind, ForIter, QuoteItem, Stmt, TemplatePart, TypeExpr,
    TypeExprKind, UnaryOp,
};
use crate::lexer::{SyntaxContext, Tok, Token};
use crate::macro_pat::{FieldKinds, MacroDef, pattern_field_kinds};
use crate::parser::parse_body_tokens_with_source;
use hibana_span::{Error, R, Span};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
enum MacroTy {
    Unit,
    Never,
    Int,
    Float,
    Bool,
    Str,
    Vec(Box<MacroTy>),
    Syn(String),
}

impl MacroTy {
    fn display(&self) -> String {
        match self {
            MacroTy::Unit => "unit".into(),
            MacroTy::Never => "never".into(),
            MacroTy::Int => "int".into(),
            MacroTy::Float => "float".into(),
            MacroTy::Bool => "bool".into(),
            MacroTy::Str => "String".into(),
            MacroTy::Vec(inner) => format!("Vec<{}>", inner.display()),
            MacroTy::Syn(k) if k.is_empty() => "syn".into(),
            MacroTy::Syn(k) => format!("syn<{k}>"),
        }
    }

    fn is_syn(&self) -> bool {
        matches!(self, MacroTy::Syn(_))
    }
}

fn syn_ty(k: &str) -> MacroTy {
    MacroTy::Syn(k.to_string())
}

pub fn check_and_compile_macro(
    m: &MacroDef,
    rule_fields: &HashMap<String, FieldKinds>,
) -> R<Block> {
    if let Some(b) = m.compiled.get() {
        return Ok(b.clone());
    }
    let Some(raw) = &m.body_tokens else {
        return Err(Error::new(format!("マクロ {} に展開コードが無い", m.key)).at(m.span));
    };
    let mut toks = raw.clone();
    let eof_span = toks.last().map(|t| t.span).unwrap_or(m.span);
    toks.push(Token {
        tok: Tok::Eof,
        span: eof_span,
        gap_before: false,
        nl_before: true,
        ctx: SyntaxContext {
            origin_mod: m.module_id,
            mark: 0,
        },
    });
    let block = parse_body_tokens_with_source(&toks, None, true, false, m.source_text.as_deref())
        .map_err(|e| {
        Error::new(format!("マクロ {}: {}", m.key, e.msg)).at(e.span.unwrap_or(m.span))
    })?;

    let params = pattern_field_kinds(&m.pat);
    let mut checker = MacroChecker {
        scopes: vec![HashMap::new()],
        rule_fields,
        in_loop: false,
    };
    for (pname, kind) in &params {
        checker.bind(pname.clone(), syn_ty(kind), false);
    }
    let body_ty = checker.check_block(&block).map_err(|e| {
        Error::new(format!("マクロ {}: {}", m.key, e.msg)).at(e.span.unwrap_or(m.span))
    })?;
    if !body_ty.is_syn() && body_ty != MacroTy::Never {
        return Err(Error::new(format!(
            "マクロ {}: マクロ本体の値は syn が必要だが {}",
            m.key,
            body_ty.display()
        ))
        .at(block.span));
    }
    let _ = m.compiled.set(block.clone());
    Ok(block)
}

struct MacroChecker<'a> {
    scopes: Vec<HashMap<String, (MacroTy, bool)>>,
    rule_fields: &'a HashMap<String, FieldKinds>,
    in_loop: bool,
}

impl<'a> MacroChecker<'a> {
    fn push(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    fn bind(&mut self, name: String, ty: MacroTy, mutable: bool) {
        self.scopes.last_mut().unwrap().insert(name, (ty, mutable));
    }

    fn lookup(&self, name: &str) -> Option<&(MacroTy, bool)> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn lower_type_ann(&self, ty: &TypeExpr) -> R<MacroTy> {
        match &ty.kind {
            TypeExprKind::Named {
                module: None,
                name,
                args,
                ..
            } => match (name.as_str(), args.as_slice()) {
                ("int", []) => Ok(MacroTy::Int),
                ("float", []) => Ok(MacroTy::Float),
                ("bool", []) => Ok(MacroTy::Bool),
                ("String", []) => Ok(MacroTy::Str),
                ("unit", []) => Ok(MacroTy::Unit),
                ("syn", []) => Ok(MacroTy::Syn(String::new())),
                ("Vec", [a]) => Ok(MacroTy::Vec(Box::new(self.lower_type_ann(a)?))),
                _ => Ok(MacroTy::Syn(name.clone())),
            },
            TypeExprKind::Refine { base, .. } => self.lower_type_ann(base),
            _ => Err(Error::new("マクロ本体では使えない型注釈です").at(ty.span)),
        }
    }

    fn expect_compatible(&self, want: &MacroTy, got: &MacroTy, span: Span) -> R<()> {
        if *got == MacroTy::Never || want == got || (want.is_syn() && got.is_syn()) {
            Ok(())
        } else {
            Err(Error::new(format!("{} が必要だが {}", want.display(), got.display())).at(span))
        }
    }

    fn check_block(&mut self, b: &Block) -> R<MacroTy> {
        self.push();
        let mut diverged = false;
        for s in &b.stmts {
            let st = self.check_stmt(s)?;
            if st == MacroTy::Never {
                diverged = true;
            }
        }
        let res = if let Some(t) = &b.tail {
            self.check_expr(t)?
        } else if diverged {
            MacroTy::Never
        } else {
            MacroTy::Unit
        };
        self.pop();
        Ok(res)
    }

    fn check_stmt(&mut self, s: &Stmt) -> R<MacroTy> {
        match s {
            Stmt::Let {
                name,
                mutable,
                ty,
                init,
                span,
                ..
            } => {
                let got = self.check_expr(init)?;
                let final_ty = if let Some(ann) = ty {
                    let want = self.lower_type_ann(ann)?;
                    self.expect_compatible(&want, &got, *span)?;
                    want
                } else {
                    got
                };
                self.bind(name.clone(), final_ty, *mutable);
                Ok(MacroTy::Unit)
            }
            Stmt::Assign {
                name, value, span, ..
            } => {
                let Some((var_ty, mutable)) = self.lookup(name).cloned() else {
                    return Err(Error::new(format!("未定義の変数 {name}")).at(*span));
                };
                if !mutable {
                    return Err(Error::new(format!("不変変数 {name} には代入できません")).at(*span));
                }
                let val_ty = self.check_expr(value)?;
                let merged = match (&var_ty, &val_ty) {
                    (MacroTy::Syn(a), MacroTy::Syn(b)) if a != b => MacroTy::Syn(String::new()),
                    _ => {
                        self.expect_compatible(&var_ty, &val_ty, *span)?;
                        var_ty
                    }
                };
                for scope in self.scopes.iter_mut().rev() {
                    if let Some(slot) = scope.get_mut(name) {
                        slot.0 = merged;
                        break;
                    }
                }
                Ok(MacroTy::Unit)
            }
            Stmt::While { cond, body, .. } => {
                let ct = self.check_expr(cond)?;
                self.expect_compatible(&MacroTy::Bool, &ct, cond.span)?;
                let saved = self.in_loop;
                self.in_loop = true;
                let _ = self.check_block(body)?;
                self.in_loop = saved;
                Ok(MacroTy::Unit)
            }
            Stmt::For {
                var, iter, body, ..
            } => {
                let elem_ty = match iter {
                    ForIter::Range { start, end } => {
                        let st = self.check_expr(start)?;
                        self.expect_compatible(&MacroTy::Int, &st, start.span)?;
                        let et = self.check_expr(end)?;
                        self.expect_compatible(&MacroTy::Int, &et, end.span)?;
                        MacroTy::Int
                    }
                    ForIter::Collection(c) => match self.check_expr(c)? {
                        MacroTy::Vec(inner) => *inner,
                        MacroTy::Syn(k) if k.starts_with('[') && k.ends_with(']') => {
                            syn_ty(&k[1..k.len() - 1])
                        }
                        other => {
                            return Err(Error::new(format!(
                                "for の対象は Vec が必要だが {}",
                                other.display()
                            ))
                            .at(c.span));
                        }
                    },
                };
                let saved = self.in_loop;
                self.in_loop = true;
                self.push();
                self.bind(var.clone(), elem_ty, false);
                let _ = self.check_block(body)?;
                self.pop();
                self.in_loop = saved;
                Ok(MacroTy::Unit)
            }
            Stmt::Break { span } | Stmt::Continue { span } => {
                if !self.in_loop {
                    return Err(Error::new("ループの外で break/continue は使えません").at(*span));
                }
                Ok(MacroTy::Never)
            }
            Stmt::Return { value, span } => {
                if let Some(v) = value {
                    let vt = self.check_expr(v)?;
                    self.expect_compatible(&syn_ty(""), &vt, *span)?;
                }
                Ok(MacroTy::Never)
            }
            Stmt::Expr(e) => self.check_expr(e),
            Stmt::LetPat { span, .. } => {
                Err(Error::new("マクロ本体ではパターン let は使えません").at(*span))
            }
        }
    }

    fn check_expr(&mut self, e: &Expr) -> R<MacroTy> {
        match &e.kind {
            ExprKind::Unit => Ok(MacroTy::Unit),
            ExprKind::Int(_) => Ok(MacroTy::Int),
            ExprKind::Float(_) => Ok(MacroTy::Float),
            ExprKind::Bool(_) => Ok(MacroTy::Bool),
            ExprKind::Str(_) => Ok(MacroTy::Str),
            ExprKind::Template(parts) => {
                for p in parts {
                    if let TemplatePart::Expr(x) = p {
                        let _ = self.check_expr(x)?;
                    }
                }
                Ok(MacroTy::Str)
            }
            ExprKind::Path(path, _) => {
                if path.len() == 1
                    && let Some((ty, _)) = self.lookup(&path[0])
                {
                    return Ok(ty.clone());
                }
                Err(Error::new(format!("未定義の変数 {}", path.join("::"))).at(e.span))
            }
            ExprKind::Field { base, field } => {
                let bt = self.check_expr(base)?;
                self.check_syn_field(&bt, field, e.span)
            }
            ExprKind::Unary { op, expr } => {
                let xt = self.check_expr(expr)?;
                match op {
                    UnaryOp::Neg => {
                        if xt != MacroTy::Int && xt != MacroTy::Float {
                            return Err(Error::new("'-' には数値が必要です").at(e.span));
                        }
                        Ok(xt)
                    }
                    UnaryOp::Not => {
                        self.expect_compatible(&MacroTy::Bool, &xt, e.span)?;
                        Ok(MacroTy::Bool)
                    }
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let lt = self.check_expr(lhs)?;
                let rt = self.check_expr(rhs)?;
                match op {
                    BinaryOp::Add if lt == MacroTy::Str && rt == MacroTy::Str => Ok(MacroTy::Str),
                    BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Rem
                    | BinaryOp::Pow => {
                        if lt == MacroTy::Int && rt == MacroTy::Int {
                            Ok(MacroTy::Int)
                        } else if lt == MacroTy::Float && rt == MacroTy::Float {
                            Ok(MacroTy::Float)
                        } else {
                            Err(Error::new("算術演算の型が一致しません").at(e.span))
                        }
                    }
                    BinaryOp::Eq | BinaryOp::Ne => {
                        if lt.is_syn() || rt.is_syn() {
                            return Err(Error::new("syn 同士は == で比較できません").at(e.span));
                        }
                        self.expect_compatible(&lt, &rt, e.span)?;
                        Ok(MacroTy::Bool)
                    }
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                        if (lt == MacroTy::Int && rt == MacroTy::Int)
                            || (lt == MacroTy::Float && rt == MacroTy::Float)
                            || (lt == MacroTy::Str && rt == MacroTy::Str)
                        {
                            Ok(MacroTy::Bool)
                        } else {
                            Err(Error::new("比較演算の型が不正です").at(e.span))
                        }
                    }
                    BinaryOp::And | BinaryOp::Or => {
                        self.expect_compatible(&MacroTy::Bool, &lt, lhs.span)?;
                        self.expect_compatible(&MacroTy::Bool, &rt, rhs.span)?;
                        Ok(MacroTy::Bool)
                    }
                }
            }
            ExprKind::Array(items) => {
                let mut elem = None;
                for it in items {
                    let t = self.check_expr(it)?;
                    if let Some(prev) = &elem {
                        self.expect_compatible(prev, &t, it.span)?;
                    } else {
                        elem = Some(t);
                    }
                }
                Ok(MacroTy::Vec(Box::new(elem.unwrap_or(syn_ty("")))))
            }
            ExprKind::Index { base, index } => {
                let bt = self.check_expr(base)?;
                let it = self.check_expr(index)?;
                self.expect_compatible(&MacroTy::Int, &it, index.span)?;
                match bt {
                    MacroTy::Vec(inner) => Ok(*inner),
                    _ => Err(Error::new("添字は Vec にだけ使える").at(e.span)),
                }
            }
            ExprKind::MethodCall {
                receiver,
                method,
                type_args,
                args,
            } => {
                if !type_args.is_empty() {
                    return Err(
                        Error::new("マクロ式内では型引数付きメソッド呼び出しは使えません")
                            .at(e.span),
                    );
                }
                if method == "to_string" && args.is_empty() {
                    let _ = self.check_expr(receiver)?;
                    Ok(MacroTy::Str)
                } else {
                    let mut all_args = Vec::with_capacity(1 + args.len());
                    all_args.push((**receiver).clone());
                    all_args.extend(args.iter().cloned());
                    self.check_builtin_call(method, &all_args, e.span)
                }
            }
            ExprKind::PathCall { path, args, .. } if path.len() == 1 => {
                self.check_builtin_call(&path[0], args, e.span)
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let ct = self.check_expr(cond)?;
                self.expect_compatible(&MacroTy::Bool, &ct, cond.span)?;
                let tt = self.check_block(then_branch)?;
                if let Some(els) = else_branch {
                    let ft = self.check_expr(els)?;
                    if tt == MacroTy::Never {
                        Ok(ft)
                    } else if ft == MacroTy::Never {
                        Ok(tt)
                    } else if tt.is_syn() && ft.is_syn() {
                        Ok(if tt == ft { tt } else { syn_ty("") })
                    } else {
                        self.expect_compatible(&tt, &ft, e.span)?;
                        Ok(tt)
                    }
                } else {
                    Ok(MacroTy::Unit)
                }
            }
            ExprKind::Block(b) => self.check_block(b),
            ExprKind::Quote { doc, items } => {
                if let Some(d) = doc {
                    let dt = self.check_expr(d)?;
                    self.expect_compatible(&MacroTy::Str, &dt, d.span)?;
                }
                self.check_quote_items(items)?;
                Ok(syn_ty(""))
            }
            _ => Err(Error::new("マクロ本体では使えない式です").at(e.span)),
        }
    }

    fn check_builtin_call(&mut self, name: &str, args: &[Expr], span: Span) -> R<MacroTy> {
        let mut arg_tys = Vec::with_capacity(args.len());
        for a in args {
            arg_tys.push(self.check_expr(a)?);
        }
        match (name, arg_tys.as_slice()) {
            ("#quote_interp_str", [_]) => Ok(MacroTy::Str),
            ("put", [_]) => Ok(MacroTy::Unit),
            ("error" | "panic", [MacroTy::Str]) => Ok(MacroTy::Never),
            ("ident", [MacroTy::Str]) => Ok(syn_ty("Ident")),
            ("is_null", [t]) if t.is_syn() => Ok(MacroTy::Bool),
            ("int_of", [MacroTy::Syn(k)]) if k.is_empty() || k == "Int" => Ok(MacroTy::Int),
            ("int_of", [t]) => Err(Error::new(format!(
                "int_of には Int の束縛が必要です（実際: {}）",
                t.display()
            ))
            .at(span)),
            ("str_of", [t]) if t.is_syn() => Ok(MacroTy::Str),
            ("len", [MacroTy::Str | MacroTy::Vec(_)]) => Ok(MacroTy::Int),
            ("len", [t]) if t.is_syn() => Ok(MacroTy::Int),
            ("at", [MacroTy::Syn(k), MacroTy::Int]) => {
                if k.is_empty() {
                    Ok(syn_ty(""))
                } else if k.starts_with('[') && k.ends_with(']') {
                    Ok(syn_ty(&k[1..k.len() - 1]))
                } else {
                    Err(Error::new(format!(
                        "at は配列に使う（{} は配列でない）",
                        MacroTy::Syn(k.clone()).display()
                    ))
                    .at(span))
                }
            }
            ("split", [MacroTy::Str, MacroTy::Str]) => Ok(MacroTy::Vec(Box::new(MacroTy::Str))),
            ("starts_with", [MacroTy::Str, MacroTy::Str]) => Ok(MacroTy::Bool),
            ("slice", [MacroTy::Str, MacroTy::Int, MacroTy::Int]) => Ok(MacroTy::Str),
            ("chars", [MacroTy::Str]) => Ok(MacroTy::Vec(Box::new(MacroTy::Str))),
            ("code", [MacroTy::Str]) => Ok(MacroTy::Int),
            ("push", [MacroTy::Vec(inner), elem]) => {
                self.expect_compatible(inner, elem, span)?;
                Ok(MacroTy::Vec(inner.clone()))
            }
            _ => Err(Error::new(format!(
                "マクロ本体で未定義または型不一致の呼び出し: {name}"
            ))
            .at(span)),
        }
    }

    fn check_syn_field(&self, ty: &MacroTy, field: &str, span: Span) -> R<MacroTy> {
        let MacroTy::Syn(k) = ty else {
            return Err(
                Error::new(format!("{} にフィールド参照は使えません", ty.display())).at(span),
            );
        };
        if k.is_empty() {
            return Ok(syn_ty(""));
        }
        if k.starts_with('[') {
            return Err(
                Error::new(format!("syn<{k}> は配列なので、要素は at で取り出す")).at(span),
            );
        }
        match self.rule_fields.get(k) {
            Some(fs) => match fs.iter().find(|x| x.0 == field) {
                Some((_, fk)) => Ok(syn_ty(fk)),
                None => {
                    let avail = fs
                        .iter()
                        .map(|x| x.0.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    Err(Error::new(format!(
                        "syntax {k} にフィールド {field} は無い（あるのは {avail}）"
                    ))
                    .at(span))
                }
            },
            None => Err(Error::new(format!("syn<{k}> にフィールドは無い")).at(span)),
        }
    }

    fn check_quote_items(&mut self, items: &[QuoteItem]) -> R<()> {
        for item in items {
            match item {
                QuoteItem::Tok(_) => {}
                QuoteItem::Var { dollar, path, .. } => {
                    let Some((base_ty, _)) = self.lookup(&path[0]).cloned() else {
                        return Err(Error::new(format!("未定義の変数 {}", path[0])).at(dollar.span));
                    };
                    if let MacroTy::Syn(k) = &base_ty
                        && k.starts_with('[')
                        && k.ends_with(']')
                    {
                        return Err(Error::new(format!(
                            "${} は配列の束縛なので $( ... )* の中で展開してください",
                            path[0]
                        ))
                        .at(dollar.span));
                    }
                    if path.len() > 1 {
                        if !base_ty.is_syn() {
                            return Err(Error::new(format!(
                                "${} は syn 型でなければなりません",
                                path.join(".")
                            ))
                            .at(dollar.span));
                        }
                        let mut cur = base_ty;
                        for f in &path[1..] {
                            if let MacroTy::Syn(k) = &cur
                                && k.starts_with('[')
                                && k.ends_with(']')
                            {
                                cur = syn_ty(&k[1..k.len() - 1]);
                            }
                            cur = self.check_syn_field(&cur, f, dollar.span)?;
                        }
                    }
                }
                QuoteItem::Splice { dollar, expr } => {
                    let saved = self.in_loop;
                    self.in_loop = false;
                    let t = self.check_expr(expr)?;
                    self.in_loop = saved;
                    if matches!(t, MacroTy::Unit | MacroTy::Never | MacroTy::Vec(_)) {
                        return Err(Error::new("${ } の値を差し込めない").at(dollar.span));
                    }
                }
                QuoteItem::Rep { inner, .. } => {
                    let mut rep_vars = Vec::new();
                    collect_quote_var_roots(inner, &mut rep_vars);
                    self.push();
                    let mut found_list = false;
                    for name in rep_vars {
                        if let Some((MacroTy::Syn(k), _)) = self.lookup(&name).cloned()
                            && k.starts_with('[')
                            && k.ends_with(']')
                        {
                            found_list = true;
                            self.bind(name, syn_ty(&k[1..k.len() - 1]), false);
                        }
                    }
                    if !found_list {
                        self.pop();
                        return Err(Error::new("$( ... )* の中に配列の束縛がありません"));
                    }
                    let res = self.check_quote_items(inner);
                    self.pop();
                    res?;
                }
            }
        }
        Ok(())
    }
}

fn collect_quote_var_roots(items: &[QuoteItem], out: &mut Vec<String>) {
    for item in items {
        match item {
            QuoteItem::Var { path, .. } => out.push(path[0].clone()),
            QuoteItem::Rep { inner, .. } => collect_quote_var_roots(inner, out),
            _ => {}
        }
    }
}
