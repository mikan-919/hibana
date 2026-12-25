//! ブロック・文の構文解析および文位置マクロ照合。

use super::Parser;
use crate::ast::{BinaryOp, Block, Expr, ExprKind, ForIter, Stmt};
use crate::lexer::{SyntaxContext, Tok};
use hibana_span::{R, Span};

impl<'a> Parser<'a> {
    pub(crate) fn parse_block(&mut self) -> R<Block> {
        let start = self.expect_punct("{")?;
        let saved = self.allow_struct_lit;
        self.allow_struct_lit = true;
        let (stmts, tail) = self.parse_block_contents("}")?;
        self.allow_struct_lit = saved;
        let end = self.expect_punct("}")?;
        Ok(Block {
            stmts,
            tail,
            span: start.merge(end),
        })
    }

    /// 外側の `{ }` を持たないトークン列をブロックとして読む（マクロ本体・展開結果用）。
    pub(crate) fn parse_naked_block(&mut self) -> R<Block> {
        let start = self.cur().span;
        let (stmts, tail) = self.parse_block_contents("")?;
        let end = self.prev_span();
        Ok(Block {
            stmts,
            tail,
            span: start.merge(end),
        })
    }

    pub(crate) fn parse_block_contents(
        &mut self,
        close: &str,
    ) -> R<(Vec<Stmt>, Option<Box<Expr>>)> {
        let mut stmts = Vec::new();
        let mut last_had_semi = false;
        self.skip_semi();
        while !self.at_eof() && (close.is_empty() || !self.is_punct(close)) {
            let stmt = self.parse_stmt()?;
            last_had_semi = false;
            while self.eat_punct(";") {
                last_had_semi = true;
            }
            stmts.push(stmt);
        }

        let tail = if !last_had_semi && matches!(stmts.last(), Some(Stmt::Expr(_))) {
            let Some(Stmt::Expr(e)) = stmts.pop() else {
                unreachable!()
            };
            Some(Box::new(e))
        } else {
            None
        };
        Ok((stmts, tail))
    }

    pub(crate) fn parse_stmt(&mut self) -> R<Stmt> {
        // 文位置の構文マクロ（`-> Stmt`）を組み込み構文より先に試す
        if let Some(expanded) = self.try_expand_macro(/* is_stmt_only = */ true)? {
            return Ok(Stmt::Expr(expanded));
        }

        let start = self.cur().span;
        match &self.cur().tok {
            Tok::Kw("let") => {
                self.bump();
                let mutable = self.eat_kw("mut");
                let is_simple_ident = matches!(self.peek_tok(0), Tok::Ident(_))
                    && matches!(self.peek_tok(1), Tok::Punct(":" | "="));
                if !mutable && !is_simple_ident {
                    let pat = self.parse_pattern()?;
                    self.expect_punct("=")?;
                    let init = self.parse_expr()?;
                    let span = start.merge(init.span);
                    return Ok(Stmt::LetPat { pat, init, span });
                }
                let (name, ctx, _) = self.expect_ident_ctx()?;
                let ty = if self.eat_punct(":") {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect_punct("=")?;
                let init = self.parse_expr()?;
                let span = start.merge(init.span);
                Ok(Stmt::Let {
                    name,
                    ctx,
                    mutable,
                    ty,
                    init,
                    span,
                })
            }
            Tok::Kw("while") => {
                self.bump();
                let saved = self.allow_struct_lit;
                self.allow_struct_lit = false;
                let cond = self.parse_expr()?;
                self.allow_struct_lit = saved;
                let body = self.parse_block()?;
                let span = start.merge(body.span);
                Ok(Stmt::While { cond, body, span })
            }
            Tok::Kw("for") => {
                self.bump();
                let (var, ctx, _) = self.expect_ident_ctx()?;
                self.expect_kw("in")?;
                let saved = self.allow_struct_lit;
                self.allow_struct_lit = false;
                let first = self.parse_expr()?;
                let iter = if !self.cur().nl_before && self.eat_punct("..") {
                    let end_expr = self.parse_expr()?;
                    ForIter::Range {
                        start: Box::new(first),
                        end: Box::new(end_expr),
                    }
                } else {
                    ForIter::Collection(Box::new(first))
                };
                self.allow_struct_lit = saved;
                let body = self.parse_block()?;
                let span = start.merge(body.span);
                Ok(Stmt::For {
                    var,
                    ctx,
                    iter,
                    body,
                    span,
                })
            }
            Tok::Kw("break") => {
                let sp = self.bump().span;
                Ok(Stmt::Break { span: sp })
            }
            Tok::Kw("continue") => {
                let sp = self.bump().span;
                Ok(Stmt::Continue { span: sp })
            }
            Tok::Kw("return") => {
                let ret_tok = self.bump();
                let sp = ret_tok.span;
                let value = if self.is_punct("}")
                    || self.is_punct(";")
                    || self.cur().nl_before
                    || self.at_eof()
                {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                let span = value.as_ref().map_or(sp, |v| sp.merge(v.span));
                if self.in_template_expansion && ret_tok.ctx.mark == u32::MAX {
                    return Ok(Stmt::Expr(make_template_return_marker(value, span)));
                }
                Ok(Stmt::Return { value, span })
            }
            Tok::Ident(_)
                if matches!(
                    self.peek_tok(1),
                    Tok::Punct("=" | "+=" | "-=" | "*=" | "/=" | "%=")
                ) =>
            {
                let (name, ctx, ident_span) = self.expect_ident_ctx()?;
                let op_tok = self.bump();
                let rhs = self.parse_expr()?;
                let span = start.merge(rhs.span);
                let compound_op = match op_tok.tok {
                    Tok::Punct("=") => None,
                    Tok::Punct("+=") => Some(BinaryOp::Add),
                    Tok::Punct("-=") => Some(BinaryOp::Sub),
                    Tok::Punct("*=") => Some(BinaryOp::Mul),
                    Tok::Punct("/=") => Some(BinaryOp::Div),
                    Tok::Punct("%=") => Some(BinaryOp::Rem),
                    _ => unreachable!(),
                };
                let value = match compound_op {
                    None => rhs,
                    Some(op) => Expr {
                        kind: ExprKind::Binary {
                            op,
                            lhs: Box::new(Expr {
                                kind: ExprKind::Path(vec![name.clone()], ctx),
                                span: ident_span,
                            }),
                            rhs: Box::new(rhs),
                        },
                        span,
                    },
                };
                Ok(Stmt::Assign {
                    name,
                    ctx,
                    value,
                    span,
                })
            }
            _ => Ok(Stmt::Expr(self.parse_expr()?)),
        }
    }
}

pub(crate) fn make_template_return_marker(value: Option<Expr>, span: Span) -> Expr {
    let arg = value.unwrap_or(Expr {
        kind: ExprKind::Unit,
        span,
    });
    Expr {
        kind: ExprKind::PathCall {
            path: vec!["#macro_return".to_string()],
            ctx: SyntaxContext::default(),
            type_args: Vec::new(),
            args: vec![arg],
        },
        span,
    }
}
