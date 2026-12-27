//! `quote { ... }` 構文解析と雛形マクロ（`.do()`）の `return` 変換。

use super::{Parser, parse_sub_expr};
use crate::ast::{BinaryOp, Block, Expr, ExprKind, QuoteItem, Stmt, TemplatePart};
use crate::lexer::{SyntaxContext, Tok, Token, lex_with_origin};
use hibana_span::{Error, R, Span};

impl<'a> Parser<'a> {
    pub(crate) fn parse_quote_expr(&mut self, start: Span) -> R<Expr> {
        if !self.in_macro_def {
            return Err(Error::new("quote はマクロ本体の中でだけ使える").at(start));
        }
        self.bump();
        let open_tok = self.cur().clone();
        let open_sp = self.expect_punct("{")?;
        let next_off = self.cur().span.start.offset;
        let doc = if let Some(src) = self.raw_source.or_else(|| self.source_text(open_sp.source))
            && let Some(raw_doc) =
                crate::doc::extract_quote_inner_doc(src, open_sp.end.offset, next_off)
        {
            let doc_expr = if raw_doc.contains("${") {
                self.parse_quote_interpolated_str(&raw_doc, &open_tok)?
            } else {
                Expr {
                    kind: ExprKind::Str(raw_doc),
                    span: open_sp,
                }
            };
            Some(Box::new(doc_expr))
        } else {
            None
        };
        let items = self.parse_quote_body("}")?;
        let end = self.prev_span();
        Ok(Expr {
            kind: ExprKind::Quote { doc, items },
            span: start.merge(end),
        })
    }

    fn parse_quote_body(&mut self, close: &str) -> R<Vec<QuoteItem>> {
        let open = if close == "}" { "{" } else { "(" };
        let mut out = Vec::new();
        let mut depth = 0usize;
        loop {
            let t = self.cur().clone();
            match &t.tok {
                Tok::Eof => return self.err(format!("quote の '{close}' が足りません")),
                Tok::Punct(p) if *p == close && depth == 0 => {
                    self.bump();
                    return Ok(out);
                }
                Tok::Punct(p) if *p == close => {
                    depth -= 1;
                    self.bump();
                    out.push(QuoteItem::Tok(t));
                }
                Tok::Punct(p) if *p == open => {
                    depth += 1;
                    self.bump();
                    out.push(QuoteItem::Tok(t));
                }
                Tok::Punct("$") => {
                    let dollar = self.bump();
                    out.push(self.parse_quote_dollar(dollar)?);
                }
                Tok::Str(s) if s.contains("${") => {
                    let str_tok = self.bump();
                    let expr = self.parse_quote_interpolated_str(s, &str_tok)?;
                    out.push(QuoteItem::Splice {
                        dollar: str_tok,
                        expr: Box::new(expr),
                    });
                }
                _ => {
                    self.bump();
                    out.push(QuoteItem::Tok(t));
                }
            }
        }
    }

    fn parse_quote_dollar(&mut self, dollar: Token) -> R<QuoteItem> {
        if self.eat_punct("{") {
            let expr = self.parse_expr()?;
            self.expect_punct("}")?;
            return Ok(QuoteItem::Splice {
                dollar,
                expr: Box::new(expr),
            });
        }
        if self.eat_punct("(") {
            let inner = self.parse_quote_body(")")?;
            let sep = if self.is_punct("*") || self.at_eof() {
                None
            } else {
                Some(self.bump())
            };
            if !self.eat_punct("*") {
                return Err(
                    Error::new("quote の $( ... ) の後には \"*\" が必要です").at(self.cur().span)
                );
            }
            return Ok(QuoteItem::Rep { inner, sep });
        }
        let (first, _) = self.expect_ident()?;
        let mut path = vec![first];
        let mut rest = Vec::new();
        while self.is_punct(".") && !self.cur().gap_before {
            if let Tok::Ident(seg) = self.peek_tok(1).clone() {
                rest.push(self.bump());
                rest.push(self.bump());
                path.push(seg);
            } else {
                break;
            }
        }
        Ok(QuoteItem::Var { dollar, path, rest })
    }

    fn parse_quote_interpolated_str(&self, s: &str, tok: &Token) -> R<Expr> {
        let sp = tok.span;
        let plus = |a: Expr, b: Expr| Expr {
            kind: ExprKind::Binary {
                op: BinaryOp::Add,
                lhs: Box::new(a),
                rhs: Box::new(b),
            },
            span: sp,
        };
        let mut acc = Expr {
            kind: ExprKind::Str(String::new()),
            span: sp,
        };
        let mut rest = s;
        while let Some(at) = rest.find("${") {
            let after = &rest[at + 2..];
            let Some(end) = interp_end(after) else {
                return Err(Error::new("quote の文字列の ${ に対応する } が無い").at(sp));
            };
            let code_str = &after[..end];
            if code_str.trim().is_empty() {
                return Err(Error::new("quote の文字列の ${} に式が無い").at(sp));
            }
            let sub_toks = lex_with_origin(code_str, sp.source, tok.ctx.origin_mod)?;
            let val = parse_sub_expr(&sub_toks, self.macro_env)?;
            if !rest[..at].is_empty() {
                acc = plus(
                    acc,
                    Expr {
                        kind: ExprKind::Str(rest[..at].to_string()),
                        span: sp,
                    },
                );
            }
            let str_val = Expr {
                kind: ExprKind::PathCall {
                    path: vec!["#quote_interp_str".to_string()],
                    ctx: SyntaxContext::default(),
                    type_args: Vec::new(),
                    args: vec![val],
                },
                span: sp,
            };
            acc = plus(acc, str_val);
            rest = &after[end + 1..];
        }
        if !rest.is_empty() {
            acc = plus(
                acc,
                Expr {
                    kind: ExprKind::Str(rest.to_string()),
                    span: sp,
                },
            );
        }
        Ok(acc)
    }
}

fn interp_end(s: &str) -> Option<usize> {
    let (mut depth, mut quote, mut escaped) = (0usize, None, false);
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(_) if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '\'' | '`' => quote = Some(c),
                '{' => depth += 1,
                '}' if depth == 0 => return Some(i),
                '}' => depth -= 1,
                _ => {}
            },
        }
    }
    None
}

/// 雛形マクロ（`.do()` 使用マクロ）展開結果の `#macro_return(v)` を式の値分岐へ変換する。
pub(crate) fn rewrite_template_returns(expr: Expr) -> R<Expr> {
    ret_tail(expr)
}

const RET_ERR: &str = "マクロ本体の return は、本体の文か if・ブロックの中に書く（while・for・無名関数・let の右辺の中には書けない）";

fn unwrap_ret_marker(e: &Expr) -> Option<Expr> {
    match &e.kind {
        ExprKind::PathCall { path, args, .. }
            if path.len() == 1 && path[0] == "#macro_return" && args.len() == 1 =>
        {
            Some(args[0].clone())
        }
        _ => None,
    }
}

fn expr_has_ret(e: &Expr) -> bool {
    if unwrap_ret_marker(e).is_some() {
        return true;
    }
    match &e.kind {
        ExprKind::Unit
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Path(..)
        | ExprKind::Quote { .. } => false,
        ExprKind::Template(parts) => parts.iter().any(|p| match p {
            TemplatePart::Lit(_) => false,
            TemplatePart::Expr(x) => expr_has_ret(x),
        }),
        ExprKind::PathCall { args, .. } | ExprKind::Array(args) => args.iter().any(expr_has_ret),
        ExprKind::Unary { expr, .. }
        | ExprKind::Field { base: expr, .. }
        | ExprKind::Exit(expr) => expr_has_ret(expr),
        ExprKind::Propagate { expr, err_map } => {
            expr_has_ret(expr) || err_map.as_ref().is_some_and(|m| block_has_ret(&m.body))
        }
        ExprKind::TryBlock(body) => block_has_ret(body),
        ExprKind::Binary { lhs, rhs, .. }
        | ExprKind::Index {
            base: lhs,
            index: rhs,
        } => expr_has_ret(lhs) || expr_has_ret(rhs),
        ExprKind::MethodCall { receiver, args, .. }
        | ExprKind::Call {
            callee: receiver,
            args,
        } => expr_has_ret(receiver) || args.iter().any(expr_has_ret),
        ExprKind::StructLit { fields, .. } => fields.iter().any(|(_, v)| expr_has_ret(v)),
        ExprKind::Lambda { body, .. } | ExprKind::Block(body) => block_has_ret(body),
        ExprKind::With { provisions, body } => {
            provisions
                .iter()
                .any(|p| p.arms.iter().any(|a| block_has_ret(&a.body)))
                || block_has_ret(body)
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_has_ret(cond)
                || block_has_ret(then_branch)
                || else_branch.as_ref().is_some_and(|f| expr_has_ret(f))
        }
        ExprKind::Match { scrutinee, arms } => {
            expr_has_ret(scrutinee) || arms.iter().any(|a| expr_has_ret(&a.body))
        }
    }
}

fn block_has_ret(b: &Block) -> bool {
    b.stmts.iter().any(stmt_has_ret) || b.tail.as_ref().is_some_and(|t| expr_has_ret(t))
}

fn stmt_has_ret(s: &Stmt) -> bool {
    match s {
        Stmt::Let { init, .. } | Stmt::LetPat { init, .. } => expr_has_ret(init),
        Stmt::Assign { value, .. } => expr_has_ret(value),
        Stmt::While { cond, body, .. } => expr_has_ret(cond) || block_has_ret(body),
        Stmt::For { iter, body, .. } => {
            let iter_ret = match iter {
                crate::ast::ForIter::Range { start, end } => {
                    expr_has_ret(start) || expr_has_ret(end)
                }
                crate::ast::ForIter::Collection(c) => expr_has_ret(c),
            };
            iter_ret || block_has_ret(body)
        }
        Stmt::Return { value, .. } => value.as_ref().is_some_and(expr_has_ret),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
        Stmt::Expr(e) => expr_has_ret(e),
    }
}

fn ret_tail(e: Expr) -> R<Expr> {
    if !expr_has_ret(&e) {
        return Ok(e);
    }
    if let Some(v) = unwrap_ret_marker(&e) {
        return Ok(v);
    }
    let sp = e.span;
    match e.kind {
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } if !expr_has_ret(&cond) => Ok(Expr {
            kind: ExprKind::If {
                cond,
                then_branch: ret_block(then_branch)?,
                else_branch: else_branch
                    .map(|f| ret_tail(*f).map(Box::new))
                    .transpose()?,
            },
            span: sp,
        }),
        ExprKind::Block(b) => Ok(Expr {
            kind: ExprKind::Block(ret_block(b)?),
            span: sp,
        }),
        _ => Err(Error::new(RET_ERR).at(sp)),
    }
}

fn join_blocks(a: Block, b: Block) -> Block {
    let span = a.span.merge(b.span);
    let mut stmts = a.stmts;
    if let Some(t) = a.tail {
        stmts.push(Stmt::Expr(*t));
    }
    stmts.extend(b.stmts);
    Block {
        stmts,
        tail: b.tail,
        span,
    }
}

fn ret_stmt(e: Expr, rest: Block) -> R<Expr> {
    if let Some(v) = unwrap_ret_marker(&e) {
        return Ok(v);
    }
    let sp = e.span;
    match e.kind {
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } if !expr_has_ret(&cond) => {
            if rest.stmts.is_empty() && rest.tail.is_none() && else_branch.is_none() {
                return Ok(Expr {
                    kind: ExprKind::If {
                        cond,
                        then_branch: ret_block(then_branch)?,
                        else_branch: None,
                    },
                    span: sp,
                });
            }
            let t = ret_block(join_blocks(then_branch, rest.clone()))?;
            let f_block = match else_branch {
                Some(f) => {
                    let fsp = f.span;
                    join_blocks(
                        Block {
                            stmts: vec![Stmt::Expr(*f)],
                            tail: None,
                            span: fsp,
                        },
                        rest,
                    )
                }
                None => rest,
            };
            let f_checked = ret_block(f_block)?;
            let fsp = f_checked.span;
            Ok(Expr {
                kind: ExprKind::If {
                    cond,
                    then_branch: t,
                    else_branch: Some(Box::new(Expr {
                        kind: ExprKind::Block(f_checked),
                        span: fsp,
                    })),
                },
                span: sp,
            })
        }
        ExprKind::Block(b) => {
            let joined = ret_block(join_blocks(b, rest))?;
            Ok(Expr {
                kind: ExprKind::Block(joined),
                span: sp,
            })
        }
        _ => Err(Error::new(RET_ERR).at(sp)),
    }
}

fn ret_block(b: Block) -> R<Block> {
    let bsp = b.span;
    let mut stmts = Vec::new();
    let mut it = b.stmts.into_iter();
    while let Some(s) = it.next() {
        match s {
            Stmt::Expr(e) if expr_has_ret(&e) => {
                let rest = Block {
                    stmts: it.collect(),
                    tail: b.tail,
                    span: bsp,
                };
                return Ok(Block {
                    stmts,
                    tail: Some(Box::new(ret_stmt(e, rest)?)),
                    span: bsp,
                });
            }
            s if stmt_has_ret(&s) => {
                return Err(Error::new(RET_ERR).at(bsp));
            }
            s => stmts.push(s),
        }
    }
    let tail = b.tail.map(|t| ret_tail(*t).map(Box::new)).transpose()?;
    Ok(Block {
        stmts,
        tail,
        span: bsp,
    })
}
