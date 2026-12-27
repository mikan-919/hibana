//! コンパイル時マクロ本体評価器と `quote` 衛生トークン列スプライス生成。

use crate::ast::{
    BinaryOp, Block, Expr, ExprKind, ForIter, QuoteItem, Stmt, TemplatePart, UnaryOp,
};
use crate::lexer::{SyntaxContext, Tok, Token};
use crate::macro_match::tokens_to_surface_text;
use crate::macro_pat::{SynNode, SynValue};
use hibana_span::{Error, R, Span};
use std::rc::Rc;

#[derive(Debug, Clone)]
enum CtVal {
    Unit,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Vec(Vec<CtVal>),
    Syn(Rc<SynValue>),
}

enum CtFlow {
    Return(CtVal),
    Break,
    Continue,
    Err(Error),
}

type CtRes<T> = Result<T, CtFlow>;

struct MacroEvaluator {
    scopes: Vec<Vec<(String, CtVal)>>,
    def_mod_id: u32,
    mark: u32,
    site: Span,
}

pub fn eval_macro_body(
    block: &Block,
    vars: Vec<(String, SynValue)>,
    def_mod_id: u32,
    mark: u32,
    site: Span,
) -> R<Vec<Token>> {
    eval_macro_body_with_doc(block, vars, def_mod_id, mark, site).map(|(toks, _)| toks)
}

pub fn eval_macro_body_with_doc(
    block: &Block,
    vars: Vec<(String, SynValue)>,
    def_mod_id: u32,
    mark: u32,
    site: Span,
) -> R<(Vec<Token>, Option<String>)> {
    let mut root_scope = Vec::with_capacity(vars.len());
    for (k, sv) in vars {
        root_scope.push((k, CtVal::Syn(Rc::new(sv))));
    }
    let mut ev = MacroEvaluator {
        scopes: vec![root_scope],
        def_mod_id,
        mark,
        site,
    };
    let val = match ev.eval_block(block) {
        Ok(v) | Err(CtFlow::Return(v)) => v,
        Err(CtFlow::Err(e)) => return Err(e),
        Err(CtFlow::Break | CtFlow::Continue) => {
            return Err(Error::new("ループ外へのジャンプ").at(site));
        }
    };
    let branch_doc = match &val {
        CtVal::Syn(sv) => sv.doc.clone(),
        _ => None,
    };
    let dummy_dollar = Token {
        tok: Tok::Punct("$"),
        span: site,
        gap_before: false,
        nl_before: false,
        ctx: SyntaxContext {
            origin_mod: def_mod_id,
            mark,
        },
    };
    let mut out = Vec::new();
    ev.emit_val(&val, &dummy_dollar, &mut out)
        .map_err(|e| match e {
            CtFlow::Err(err) => err,
            _ => Error::new("マクロ展開値の出力に失敗しました").at(site),
        })?;
    Ok((out, branch_doc))
}

impl MacroEvaluator {
    fn push(&mut self) {
        self.scopes.push(Vec::new());
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    fn bind(&mut self, name: String, val: CtVal) {
        self.scopes.last_mut().unwrap().push((name, val));
    }

    fn assign(&mut self, name: &str, val: CtVal, span: Span) -> CtRes<()> {
        for scope in self.scopes.iter_mut().rev() {
            if let Some((_, slot)) = scope.iter_mut().rev().find(|(k, _)| k == name) {
                *slot = val;
                return Ok(());
            }
        }
        Err(CtFlow::Err(
            Error::new(format!("未定義の変数 {name}")).at(span),
        ))
    }

    fn flat_env(&self) -> Vec<(String, CtVal)> {
        let mut out = Vec::new();
        for scope in &self.scopes {
            out.extend(scope.iter().cloned());
        }
        out
    }

    fn eval_block(&mut self, b: &Block) -> CtRes<CtVal> {
        self.push();
        let res = (|| {
            for s in &b.stmts {
                self.eval_stmt(s)?;
            }
            if let Some(t) = &b.tail {
                self.eval_expr(t)
            } else {
                Ok(CtVal::Unit)
            }
        })();
        self.pop();
        res
    }

    fn eval_stmt(&mut self, s: &Stmt) -> CtRes<()> {
        match s {
            Stmt::Let { name, init, .. } => {
                let v = self.eval_expr(init)?;
                self.bind(name.clone(), v);
                Ok(())
            }
            Stmt::Assign {
                name, value, span, ..
            } => {
                let v = self.eval_expr(value)?;
                self.assign(name, v, *span)
            }
            Stmt::While { cond, body, .. } => {
                loop {
                    let CtVal::Bool(c) = self.eval_expr(cond)? else {
                        unreachable!()
                    };
                    if !c {
                        break;
                    }
                    match self.eval_block(body) {
                        Ok(_) | Err(CtFlow::Continue) => {}
                        Err(CtFlow::Break) => break,
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            }
            Stmt::For {
                var, iter, body, ..
            } => {
                match iter {
                    ForIter::Range { start, end } => {
                        let CtVal::Int(a) = self.eval_expr(start)? else {
                            unreachable!()
                        };
                        let CtVal::Int(b) = self.eval_expr(end)? else {
                            unreachable!()
                        };
                        let mut i = a;
                        while i < b {
                            self.push();
                            self.bind(var.clone(), CtVal::Int(i));
                            let r = self.eval_block(body);
                            self.pop();
                            match r {
                                Ok(_) | Err(CtFlow::Continue) => {}
                                Err(CtFlow::Break) => break,
                                Err(e) => return Err(e),
                            }
                            i += 1;
                        }
                    }
                    ForIter::Collection(c) => {
                        let items: Vec<CtVal> = match self.eval_expr(c)? {
                            CtVal::Vec(xs) => xs,
                            CtVal::Syn(sv) => match sv.node.strip() {
                                SynNode::List(ns) => ns
                                    .iter()
                                    .map(|n| CtVal::Syn(Rc::new(sv.child(n.clone()))))
                                    .collect(),
                                _ => Vec::new(),
                            },
                            _ => Vec::new(),
                        };
                        for item in items {
                            self.push();
                            self.bind(var.clone(), item);
                            let r = self.eval_block(body);
                            self.pop();
                            match r {
                                Ok(_) | Err(CtFlow::Continue) => {}
                                Err(CtFlow::Break) => break,
                                Err(e) => return Err(e),
                            }
                        }
                    }
                }
                Ok(())
            }
            Stmt::Break { .. } => Err(CtFlow::Break),
            Stmt::Continue { .. } => Err(CtFlow::Continue),
            Stmt::Return { value, .. } => {
                let v = match value {
                    Some(e) => self.eval_expr(e)?,
                    None => CtVal::Unit,
                };
                Err(CtFlow::Return(v))
            }
            Stmt::Expr(e) => {
                let _ = self.eval_expr(e)?;
                Ok(())
            }
            Stmt::LetPat { span, .. } => Err(CtFlow::Err(
                Error::new("マクロ本体ではパターン let は使えません").at(*span),
            )),
        }
    }

    fn eval_expr(&mut self, e: &Expr) -> CtRes<CtVal> {
        match &e.kind {
            ExprKind::Unit => Ok(CtVal::Unit),
            ExprKind::Int(n) => Ok(CtVal::Int(*n)),
            ExprKind::Float(x) => Ok(CtVal::Float(*x)),
            ExprKind::Bool(b) => Ok(CtVal::Bool(*b)),
            ExprKind::Str(s) => Ok(CtVal::Str(s.clone())),
            ExprKind::Template(parts) => {
                let mut s = String::new();
                for p in parts {
                    match p {
                        TemplatePart::Lit(lit) => s.push_str(lit),
                        TemplatePart::Expr(x) => {
                            let v = self.eval_expr(x)?;
                            s.push_str(&ct_val_to_str(&v, x.span)?);
                        }
                    }
                }
                Ok(CtVal::Str(s))
            }
            ExprKind::Path(path, _) => {
                let env = self.flat_env();
                let (v, _) = walk_env(&env, path, false, e.span)?;
                Ok(v)
            }
            ExprKind::Field { base, field } => {
                let CtVal::Syn(sv) = self.eval_expr(base)? else {
                    return Err(CtFlow::Err(
                        Error::new("フィールド参照の対象が syn ではありません").at(e.span),
                    ));
                };
                let Some(child) = sv.node.get(field) else {
                    return Err(CtFlow::Err(
                        Error::new(format!("フィールド {field} はありません")).at(e.span),
                    ));
                };
                Ok(CtVal::Syn(Rc::new(sv.child(child.clone()))))
            }
            ExprKind::Unary { op, expr } => match (op, self.eval_expr(expr)?) {
                (UnaryOp::Neg, CtVal::Int(n)) => n
                    .checked_neg()
                    .map(CtVal::Int)
                    .ok_or_else(|| CtFlow::Err(Error::new("整数オーバーフロー").at(e.span))),
                (UnaryOp::Neg, CtVal::Float(x)) => Ok(CtVal::Float(-x)),
                (UnaryOp::Not, CtVal::Bool(b)) => Ok(CtVal::Bool(!b)),
                _ => Err(CtFlow::Err(Error::new("単項演算の型不正").at(e.span))),
            },
            ExprKind::Binary { op, lhs, rhs } => {
                if *op == BinaryOp::And {
                    let CtVal::Bool(l) = self.eval_expr(lhs)? else {
                        unreachable!()
                    };
                    return if !l {
                        Ok(CtVal::Bool(false))
                    } else {
                        self.eval_expr(rhs)
                    };
                }
                if *op == BinaryOp::Or {
                    let CtVal::Bool(l) = self.eval_expr(lhs)? else {
                        unreachable!()
                    };
                    return if l {
                        Ok(CtVal::Bool(true))
                    } else {
                        self.eval_expr(rhs)
                    };
                }
                let lv = self.eval_expr(lhs)?;
                let rv = self.eval_expr(rhs)?;
                eval_binary(*op, lv, rv, e.span)
            }
            ExprKind::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.eval_expr(it)?);
                }
                Ok(CtVal::Vec(out))
            }
            ExprKind::Index { base, index } => {
                let CtVal::Vec(xs) = self.eval_expr(base)? else {
                    unreachable!()
                };
                let CtVal::Int(i) = self.eval_expr(index)? else {
                    unreachable!()
                };
                usize::try_from(i)
                    .ok()
                    .and_then(|idx| xs.get(idx).cloned())
                    .ok_or_else(|| CtFlow::Err(Error::new(format!("添字 {i} が範囲外")).at(e.span)))
            }
            ExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let rv = self.eval_expr(receiver)?;
                if method == "to_string" && args.is_empty() {
                    Ok(CtVal::Str(ct_val_to_str(&rv, e.span)?))
                } else {
                    let mut vs = Vec::with_capacity(1 + args.len());
                    vs.push(rv);
                    for a in args {
                        vs.push(self.eval_expr(a)?);
                    }
                    self.eval_builtin(method, vs, e.span)
                }
            }
            ExprKind::PathCall { path, args, .. } if path.len() == 1 => {
                let mut vs = Vec::with_capacity(args.len());
                for a in args {
                    vs.push(self.eval_expr(a)?);
                }
                self.eval_builtin(&path[0], vs, e.span)
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let CtVal::Bool(c) = self.eval_expr(cond)? else {
                    unreachable!()
                };
                if c {
                    self.eval_block(then_branch)
                } else if let Some(els) = else_branch {
                    self.eval_expr(els)
                } else {
                    Ok(CtVal::Unit)
                }
            }
            ExprKind::Block(b) => self.eval_block(b),
            ExprKind::Quote { doc, items } => {
                let evaluated_doc = match doc {
                    Some(d) => {
                        let dv = self.eval_expr(d)?;
                        Some(ct_val_to_str(&dv, d.span)?)
                    }
                    None => None,
                };
                let mut toks = Vec::new();
                let mut env = self.flat_env();
                self.splice_quote(items, &mut env, &mut toks)?;
                let len = toks.len();
                Ok(CtVal::Syn(Rc::new(SynValue {
                    node: SynNode::At(0..len, Box::new(SynNode::Raw)),
                    toks: Rc::new(toks),
                    doc: evaluated_doc,
                })))
            }
            _ => Err(CtFlow::Err(
                Error::new("マクロ本体で評価できない式です").at(e.span),
            )),
        }
    }

    fn eval_builtin(&mut self, name: &str, mut args: Vec<CtVal>, span: Span) -> CtRes<CtVal> {
        match name {
            "#quote_interp_str" => Ok(CtVal::Str(ct_val_to_str(&args[0], span)?)),
            "put" => {
                eprintln!("{}", ct_val_to_str(&args[0], span)?);
                Ok(CtVal::Unit)
            }
            "error" | "panic" => {
                let CtVal::Str(msg) = args.remove(0) else {
                    unreachable!()
                };
                Err(CtFlow::Err(Error::new(msg).at(self.site)))
            }
            "ident" => {
                let CtVal::Str(s) = args.remove(0) else {
                    unreachable!()
                };
                let tok = Token {
                    tok: Tok::Ident(s.clone()),
                    span: self.site,
                    gap_before: true,
                    nl_before: false,
                    ctx: SyntaxContext {
                        origin_mod: self.def_mod_id,
                        mark: 0,
                    },
                };
                Ok(CtVal::Syn(Rc::new(SynValue {
                    node: SynNode::At(0..1, Box::new(SynNode::Ident(s, self.site))),
                    toks: Rc::new(vec![tok]),
                    doc: None,
                })))
            }
            "len" => match &args[0] {
                CtVal::Str(s) => Ok(CtVal::Int(s.chars().count() as i64)),
                CtVal::Vec(xs) => Ok(CtVal::Int(xs.len() as i64)),
                CtVal::Syn(sv) => match sv.node.strip() {
                    SynNode::List(xs) => Ok(CtVal::Int(xs.len() as i64)),
                    other => Err(CtFlow::Err(
                        Error::new(format!("len を {other:?} に使えない")).at(span),
                    )),
                },
                _ => Err(CtFlow::Err(Error::new("len の引数が不正").at(span))),
            },
            "at" => {
                let CtVal::Syn(sv) = &args[0] else {
                    return Err(CtFlow::Err(Error::new("at の第1引数は syn 配列").at(span)));
                };
                let CtVal::Int(i) = args[1] else {
                    unreachable!()
                };
                let SynNode::List(xs) = sv.node.strip() else {
                    return Err(CtFlow::Err(Error::new("at は配列に使う").at(span)));
                };
                let elem = usize::try_from(i)
                    .ok()
                    .and_then(|idx| xs.get(idx))
                    .ok_or_else(|| {
                        CtFlow::Err(Error::new(format!("添字 {i} が範囲外")).at(span))
                    })?;
                Ok(CtVal::Syn(Rc::new(sv.child(elem.clone()))))
            }
            "is_null" => {
                let CtVal::Syn(sv) = &args[0] else {
                    unreachable!()
                };
                Ok(CtVal::Bool(matches!(sv.node.strip(), SynNode::Null)))
            }
            "int_of" => {
                let CtVal::Syn(sv) = &args[0] else {
                    unreachable!()
                };
                match sv.node.strip() {
                    SynNode::Int(n) => Ok(CtVal::Int(*n)),
                    other => Err(CtFlow::Err(
                        Error::new(format!("int_of を {other:?} に使えない")).at(span),
                    )),
                }
            }
            "str_of" => {
                let CtVal::Syn(sv) = &args[0] else {
                    unreachable!()
                };
                syn_to_str(sv, span).map(CtVal::Str)
            }
            "split" => {
                let (CtVal::Str(s), CtVal::Str(sep)) = (&args[0], &args[1]) else {
                    unreachable!()
                };
                Ok(CtVal::Vec(
                    s.split(sep.as_str())
                        .map(|p| CtVal::Str(p.to_string()))
                        .collect(),
                ))
            }
            "starts_with" => {
                let (CtVal::Str(s), CtVal::Str(p)) = (&args[0], &args[1]) else {
                    unreachable!()
                };
                Ok(CtVal::Bool(s.starts_with(p.as_str())))
            }
            "slice" => {
                let (CtVal::Str(s), &CtVal::Int(i), &CtVal::Int(j)) =
                    (&args[0], &args[1], &args[2])
                else {
                    unreachable!()
                };
                let cs: Vec<char> = s.chars().collect();
                if !(0 <= i && i <= j && (j as usize) <= cs.len()) {
                    return Err(CtFlow::Err(
                        Error::new(format!("slice の範囲 {i}..{j} が文字列の外")).at(span),
                    ));
                }
                Ok(CtVal::Str(
                    cs[i as usize..j as usize].iter().collect::<String>(),
                ))
            }
            "chars" => {
                let CtVal::Str(s) = &args[0] else {
                    unreachable!()
                };
                Ok(CtVal::Vec(
                    s.chars().map(|c| CtVal::Str(c.to_string())).collect(),
                ))
            }
            "code" => {
                let CtVal::Str(s) = &args[0] else {
                    unreachable!()
                };
                Ok(CtVal::Int(s.chars().next().map_or(-1, |c| c as i64)))
            }
            "push" => {
                let elem = args.pop().unwrap();
                let CtVal::Vec(mut xs) = args.pop().unwrap() else {
                    unreachable!()
                };
                xs.push(elem);
                Ok(CtVal::Vec(xs))
            }
            _ => Err(CtFlow::Err(
                Error::new(format!("未定義のマクロ組み込み関数 {name}")).at(span),
            )),
        }
    }

    fn splice_quote(
        &mut self,
        items: &[QuoteItem],
        env: &mut Vec<(String, CtVal)>,
        out: &mut Vec<Token>,
    ) -> CtRes<()> {
        for item in items {
            match item {
                QuoteItem::Tok(t) => {
                    let mut stamped = t.clone();
                    stamped.ctx = SyntaxContext {
                        origin_mod: self.def_mod_id,
                        mark: if t.ctx.mark == u32::MAX {
                            u32::MAX
                        } else {
                            self.mark
                        },
                    };
                    stamped.span = self.site;
                    out.push(stamped);
                }
                QuoteItem::Var { dollar, path, rest } => {
                    let (v, used) = walk_env(env, path, false, dollar.span)?;
                    self.emit_val(&v, dollar, out)?;
                    for extra in &rest[2 * (used - 1)..] {
                        let mut stamped = extra.clone();
                        stamped.ctx = SyntaxContext {
                            origin_mod: self.def_mod_id,
                            mark: self.mark,
                        };
                        stamped.span = self.site;
                        out.push(stamped);
                    }
                }
                QuoteItem::Splice { dollar, expr } => {
                    self.scopes.push(env.clone());
                    let res = self.eval_expr(expr);
                    self.scopes.pop();
                    let v = res?;
                    self.emit_val(&v, dollar, out)?;
                }
                QuoteItem::Rep { inner, sep } => {
                    let mut paths = Vec::new();
                    collect_var_paths(inner, &mut paths);
                    let mut lists: Vec<(String, Rc<SynValue>)> = Vec::new();
                    for p in paths {
                        let (v, n) = walk_env(env, p, true, self.site)?;
                        let key = p[..n].join(".");
                        if let CtVal::Syn(sv) = v
                            && matches!(sv.node.strip(), SynNode::List(_))
                            && !lists.iter().any(|l| l.0 == key)
                        {
                            lists.push((key, sv));
                        }
                    }
                    let list_len = |sv: &SynValue| match sv.node.strip() {
                        SynNode::List(xs) => xs.len(),
                        _ => 0,
                    };
                    let Some(count) = lists.first().map(|l| list_len(&l.1)) else {
                        return Err(CtFlow::Err(
                            Error::new("$( )* の中に配列の束縛が無い").at(self.site),
                        ));
                    };
                    if lists.iter().any(|l| list_len(&l.1) != count) {
                        return Err(CtFlow::Err(
                            Error::new("$( )* の中の配列の長さが揃っていない").at(self.site),
                        ));
                    }
                    for idx in 0..count {
                        if idx > 0
                            && let Some(s_tok) = sep
                        {
                            let mut stamped = s_tok.clone();
                            stamped.ctx = SyntaxContext {
                                origin_mod: self.def_mod_id,
                                mark: self.mark,
                            };
                            stamped.span = self.site;
                            out.push(stamped);
                        }
                        let base_len = env.len();
                        for (key, sv) in &lists {
                            let SynNode::List(xs) = sv.node.strip() else {
                                unreachable!()
                            };
                            env.push((key.clone(), CtVal::Syn(Rc::new(sv.child(xs[idx].clone())))));
                        }
                        let r = self.splice_quote(inner, env, out);
                        env.truncate(base_len);
                        r?;
                    }
                }
            }
        }
        Ok(())
    }

    fn emit_val(&self, v: &CtVal, dollar: &Token, out: &mut Vec<Token>) -> CtRes<()> {
        let ctx = SyntaxContext {
            origin_mod: self.def_mod_id,
            mark: self.mark,
        };
        let mk = |tok: Tok, gap: bool, nl: bool| Token {
            tok,
            span: self.site,
            gap_before: gap,
            nl_before: nl,
            ctx,
        };
        match v {
            CtVal::Int(n) if *n < 0 => {
                out.push(mk(Tok::Punct("("), dollar.gap_before, dollar.nl_before));
                out.push(mk(Tok::Punct("-"), false, false));
                out.push(mk(Tok::Int(i128::from(*n).abs()), false, false));
                out.push(mk(Tok::Punct(")"), false, false));
                Ok(())
            }
            CtVal::Int(n) => {
                out.push(mk(
                    Tok::Int(i128::from(*n)),
                    dollar.gap_before,
                    dollar.nl_before,
                ));
                Ok(())
            }
            CtVal::Float(x) => {
                out.push(mk(Tok::Float(*x), dollar.gap_before, dollar.nl_before));
                Ok(())
            }
            CtVal::Bool(b) => {
                out.push(mk(
                    Tok::Kw(if *b { "true" } else { "false" }),
                    dollar.gap_before,
                    dollar.nl_before,
                ));
                Ok(())
            }
            CtVal::Str(s) => {
                out.push(mk(Tok::Str(s.clone()), dollar.gap_before, dollar.nl_before));
                Ok(())
            }
            CtVal::Syn(sv) => self.emit_syn(sv, dollar, out),
            CtVal::Unit | CtVal::Vec(_) => Err(CtFlow::Err(
                Error::new("この値は quote に差し込めません").at(dollar.span),
            )),
        }
    }

    fn emit_syn(&self, sv: &SynValue, dollar: &Token, out: &mut Vec<Token>) -> CtRes<()> {
        let SynNode::At(range, inner) = &sv.node else {
            return match sv.node {
                SynNode::Null => Ok(()),
                _ => Err(CtFlow::Err(
                    Error::new("配列は $( )* の中で使う").at(dollar.span),
                )),
            };
        };
        let toks = &sv.toks[range.clone()];
        match inner.strip() {
            SynNode::Null => Ok(()),
            SynNode::List(_) => Err(CtFlow::Err(
                Error::new("配列は $( )* の中で使う").at(dollar.span),
            )),
            SynNode::Text(text, _) => {
                let base = toks.first().unwrap_or(dollar);
                out.push(Token {
                    tok: Tok::Str(text.clone()),
                    gap_before: dollar.gap_before,
                    nl_before: dollar.nl_before,
                    ..base.clone()
                });
                Ok(())
            }
            node => {
                let Some(first) = toks.first() else {
                    return Ok(());
                };
                if matches!(node, SynNode::Expr(_)) {
                    out.push(Token {
                        tok: Tok::Punct("("),
                        gap_before: dollar.gap_before,
                        nl_before: dollar.nl_before,
                        ..first.clone()
                    });
                    out.push(Token {
                        gap_before: false,
                        nl_before: false,
                        ..first.clone()
                    });
                    out.extend(toks[1..].iter().cloned());
                    out.push(Token {
                        tok: Tok::Punct(")"),
                        gap_before: false,
                        nl_before: false,
                        ..first.clone()
                    });
                } else {
                    out.push(Token {
                        gap_before: dollar.gap_before,
                        nl_before: dollar.nl_before,
                        ..first.clone()
                    });
                    out.extend(toks[1..].iter().cloned());
                }
                Ok(())
            }
        }
    }
}

fn collect_var_paths<'a>(items: &'a [QuoteItem], out: &mut Vec<&'a [String]>) {
    for item in items {
        match item {
            QuoteItem::Var { path, .. } => out.push(path.as_slice()),
            QuoteItem::Rep { inner, .. } => collect_var_paths(inner, out),
            _ => {}
        }
    }
}

fn walk_env(
    env: &[(String, CtVal)],
    path: &[String],
    stop_at_list: bool,
    span: Span,
) -> CtRes<(CtVal, usize)> {
    let mut best: Option<(&CtVal, usize)> = None;
    for (k, v) in env {
        let ks: Vec<&str> = k.split('.').collect();
        let hit = ks.len() <= path.len() && ks.iter().zip(path).all(|(a, b)| *a == b);
        if hit && best.is_none_or(|b| ks.len() >= b.1) {
            best = Some((v, ks.len()));
        }
    }
    let Some((val, mut used)) = best else {
        return Err(CtFlow::Err(
            Error::new(format!("未定義の変数 {}", path[0])).at(span),
        ));
    };
    let mut cur = val.clone();
    while used < path.len() {
        let CtVal::Syn(sv) = &cur else { break };
        if stop_at_list && matches!(sv.node.strip(), SynNode::List(_)) {
            break;
        }
        let Some(child) = sv.node.get(&path[used]) else {
            break;
        };
        cur = CtVal::Syn(Rc::new(sv.child(child.clone())));
        used += 1;
    }
    Ok((cur, used))
}

fn syn_to_str(sv: &SynValue, span: Span) -> CtRes<String> {
    match sv.node.strip() {
        SynNode::Str(x) | SynNode::Ident(x, _) | SynNode::Text(x, _) | SynNode::Token(x, _) => {
            Ok(x.clone())
        }
        SynNode::Int(n) => Ok(n.to_string()),
        SynNode::Float(x) => Ok(x.to_string()),
        SynNode::Record { .. } | SynNode::Type(_) | SynNode::Expr(_) | SynNode::Raw => {
            let SynNode::At(range, _) = &sv.node else {
                return Err(CtFlow::Err(
                    Error::new("構文の元のトークン列が無い").at(span),
                ));
            };
            Ok(tokens_to_surface_text(&sv.toks[range.clone()]))
        }
        other => Err(CtFlow::Err(
            Error::new(format!("str_of を {other:?} に使えない")).at(span),
        )),
    }
}

fn ct_val_to_str(v: &CtVal, span: Span) -> CtRes<String> {
    match v {
        CtVal::Str(s) => Ok(s.clone()),
        CtVal::Int(n) => Ok(n.to_string()),
        CtVal::Float(x) => Ok(x.to_string()),
        CtVal::Bool(b) => Ok(b.to_string()),
        CtVal::Unit => Ok("()".into()),
        CtVal::Syn(sv) => syn_to_str(sv, span),
        CtVal::Vec(xs) => {
            let mut parts = Vec::with_capacity(xs.len());
            for x in xs {
                parts.push(ct_val_to_str(x, span)?);
            }
            Ok(format!("[{}]", parts.join(", ")))
        }
    }
}

fn eval_binary(op: BinaryOp, lv: CtVal, rv: CtVal, span: Span) -> CtRes<CtVal> {
    let ovf = || CtFlow::Err(Error::new("整数オーバーフロー").at(span));
    match (op, lv, rv) {
        (BinaryOp::Add, CtVal::Str(a), CtVal::Str(b)) => Ok(CtVal::Str(a + &b)),
        (BinaryOp::Add, CtVal::Int(a), CtVal::Int(b)) => {
            a.checked_add(b).map(CtVal::Int).ok_or_else(ovf)
        }
        (BinaryOp::Sub, CtVal::Int(a), CtVal::Int(b)) => {
            a.checked_sub(b).map(CtVal::Int).ok_or_else(ovf)
        }
        (BinaryOp::Mul, CtVal::Int(a), CtVal::Int(b)) => {
            a.checked_mul(b).map(CtVal::Int).ok_or_else(ovf)
        }
        (BinaryOp::Div, CtVal::Int(a), CtVal::Int(b)) => {
            if b == 0 {
                Err(CtFlow::Err(Error::new("ゼロ除算").at(span)))
            } else {
                a.checked_div(b).map(CtVal::Int).ok_or_else(ovf)
            }
        }
        (BinaryOp::Rem, CtVal::Int(a), CtVal::Int(b)) => {
            if b == 0 {
                Err(CtFlow::Err(Error::new("ゼロ剰余").at(span)))
            } else {
                a.checked_rem(b).map(CtVal::Int).ok_or_else(ovf)
            }
        }
        (BinaryOp::Pow, CtVal::Int(a), CtVal::Int(b)) => {
            if b < 0 {
                return Err(CtFlow::Err(Error::new("負の整数指数").at(span)));
            }
            let exp = u32::try_from(b).map_err(|_| ovf())?;
            a.checked_pow(exp).map(CtVal::Int).ok_or_else(ovf)
        }
        (BinaryOp::Eq, CtVal::Int(a), CtVal::Int(b)) => Ok(CtVal::Bool(a == b)),
        (BinaryOp::Ne, CtVal::Int(a), CtVal::Int(b)) => Ok(CtVal::Bool(a != b)),
        (BinaryOp::Lt, CtVal::Int(a), CtVal::Int(b)) => Ok(CtVal::Bool(a < b)),
        (BinaryOp::Le, CtVal::Int(a), CtVal::Int(b)) => Ok(CtVal::Bool(a <= b)),
        (BinaryOp::Gt, CtVal::Int(a), CtVal::Int(b)) => Ok(CtVal::Bool(a > b)),
        (BinaryOp::Ge, CtVal::Int(a), CtVal::Int(b)) => Ok(CtVal::Bool(a >= b)),
        (BinaryOp::Eq, CtVal::Str(a), CtVal::Str(b)) => Ok(CtVal::Bool(a == b)),
        (BinaryOp::Ne, CtVal::Str(a), CtVal::Str(b)) => Ok(CtVal::Bool(a != b)),
        (BinaryOp::Eq, CtVal::Bool(a), CtVal::Bool(b)) => Ok(CtVal::Bool(a == b)),
        (BinaryOp::Ne, CtVal::Bool(a), CtVal::Bool(b)) => Ok(CtVal::Bool(a != b)),
        _ => Err(CtFlow::Err(Error::new("二項演算の型が不正です").at(span))),
    }
}
