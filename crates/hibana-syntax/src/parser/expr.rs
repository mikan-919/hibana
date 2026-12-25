//! 式の構文解析（`**` 右結合べき乗・式位置マクロ照合）。

use super::{Parser, parse_sub_expr, split_opt_module};
use crate::ast::{
    BinaryOp, Block, Expr, ExprKind, MatchArm, PropagateMap, TemplatePart, TypeExpr, UnaryOp,
    WithOpArm, WithProvision,
};
use crate::lexer::{SyntaxContext, Tok, TokTemplatePart};
use hibana_span::{Error, R};

impl<'a> Parser<'a> {
    pub(crate) fn parse_expr(&mut self) -> R<Expr> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> R<Expr> {
        let mut lhs = self.parse_and()?;
        while !self.cur().nl_before && self.eat_punct("||") {
            let rhs = self.parse_and()?;
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::Or,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> R<Expr> {
        let mut lhs = self.parse_cmp()?;
        while !self.cur().nl_before && self.eat_punct("&&") {
            let rhs = self.parse_cmp()?;
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::And,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_cmp(&mut self) -> R<Expr> {
        let mut lhs = self.parse_add()?;
        while !self.cur().nl_before {
            let op = match &self.cur().tok {
                Tok::Punct("==") => Some(BinaryOp::Eq),
                Tok::Punct("!=") => Some(BinaryOp::Ne),
                Tok::Punct("<") => Some(BinaryOp::Lt),
                Tok::Punct("<=") => Some(BinaryOp::Le),
                Tok::Punct(">") => Some(BinaryOp::Gt),
                Tok::Punct(">=") => Some(BinaryOp::Ge),
                _ => None,
            };
            let Some(op) = op else { break };
            self.bump();
            let rhs = self.parse_add()?;
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_add(&mut self) -> R<Expr> {
        let mut lhs = self.parse_mul()?;
        while !self.cur().nl_before {
            let op = match &self.cur().tok {
                Tok::Punct("+") => Some(BinaryOp::Add),
                Tok::Punct("-") => Some(BinaryOp::Sub),
                _ => None,
            };
            let Some(op) = op else { break };
            self.bump();
            let rhs = self.parse_mul()?;
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> R<Expr> {
        let mut lhs = self.parse_unary()?;
        while !self.cur().nl_before {
            let op = match &self.cur().tok {
                Tok::Punct("*") => Some(BinaryOp::Mul),
                Tok::Punct("/") => Some(BinaryOp::Div),
                Tok::Punct("%") => Some(BinaryOp::Rem),
                _ => None,
            };
            let Some(op) = op else { break };
            self.bump();
            let rhs = self.parse_unary()?;
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> R<Expr> {
        let start = self.cur().span;
        if self.eat_punct("-") {
            if !self.cur().nl_before
                && let Tok::Int(9_223_372_036_854_775_808) = self.cur().tok
                && self.peek_tok(1) != &Tok::Punct("**")
            {
                let end = self.bump().span;
                return Ok(Expr {
                    kind: ExprKind::Int(i64::MIN),
                    span: start.merge(end),
                });
            }
            let expr = self.parse_unary()?;
            let span = start.merge(expr.span);
            return Ok(Expr {
                kind: ExprKind::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(expr),
                },
                span,
            });
        }
        if self.eat_punct("!") {
            let expr = self.parse_unary()?;
            let span = start.merge(expr.span);
            return Ok(Expr {
                kind: ExprKind::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(expr),
                },
                span,
            });
        }
        self.parse_pow()
    }

    /// `**` は単項 `-` `!` より強く結合し、右結合（`-x ** 2 == -(x ** 2)`、`2 ** 3 ** 2 == 2 ** (3 ** 2)`）。
    fn parse_pow(&mut self) -> R<Expr> {
        let lhs = self.parse_postfix()?;
        if !self.cur().nl_before && self.eat_punct("**") {
            let rhs = self.parse_unary()?;
            let span = lhs.span.merge(rhs.span);
            Ok(Expr {
                kind: ExprKind::Binary {
                    op: BinaryOp::Pow,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            })
        } else {
            Ok(lhs)
        }
    }

    fn parse_postfix(&mut self) -> R<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.cur().nl_before && !self.is_punct(".") {
                break;
            }
            if self.eat_punct("?") {
                let q_end = self.prev_span();
                if !self.cur().nl_before && self.is_question_map_block() {
                    let map = self.parse_question_map_block()?;
                    let span = expr.span.merge(map.span);
                    expr = Expr {
                        kind: ExprKind::Propagate {
                            expr: Box::new(expr),
                            err_map: Some(map),
                        },
                        span,
                    };
                } else {
                    let span = expr.span.merge(q_end);
                    expr = Expr {
                        kind: ExprKind::Propagate {
                            expr: Box::new(expr),
                            err_map: None,
                        },
                        span,
                    };
                }
            } else if self.eat_punct(".") {
                match &self.cur().tok {
                    Tok::Int(idx) => {
                        let fname = idx.to_string();
                        let end = self.bump().span;
                        let span = expr.span.merge(end);
                        expr = Expr {
                            kind: ExprKind::Field {
                                base: Box::new(expr),
                                field: fname,
                            },
                            span,
                        };
                    }
                    Tok::Ident(_) => {
                        let (name, fspan) = self.expect_ident()?;
                        if !self.cur().nl_before && self.eat_punct("(") {
                            let args = self.parse_arg_list(")")?;
                            let end = self.expect_punct(")")?;
                            let span = expr.span.merge(end);
                            expr = Expr {
                                kind: ExprKind::MethodCall {
                                    receiver: Box::new(expr),
                                    method: name,
                                    args,
                                },
                                span,
                            };
                        } else {
                            let span = expr.span.merge(fspan);
                            expr = Expr {
                                kind: ExprKind::Field {
                                    base: Box::new(expr),
                                    field: name,
                                },
                                span,
                            };
                        }
                    }
                    _ => return self.err("'.' の後にフィールド名またはメソッド名が必要です"),
                }
            } else if self.eat_punct("[") {
                let saved = self.allow_struct_lit;
                self.allow_struct_lit = true;
                let index = self.parse_expr()?;
                self.allow_struct_lit = saved;
                let end = self.expect_punct("]")?;
                let span = expr.span.merge(end);
                expr = Expr {
                    kind: ExprKind::Index {
                        base: Box::new(expr),
                        index: Box::new(index),
                    },
                    span,
                };
            } else if self.eat_punct("(") {
                let args = self.parse_arg_list(")")?;
                let end = self.expect_punct(")")?;
                let span = expr.span.merge(end);
                if let ExprKind::Path(path, ctx) = expr.kind {
                    expr = Expr {
                        kind: ExprKind::PathCall {
                            path,
                            ctx,
                            type_args: Vec::new(),
                            args,
                        },
                        span,
                    };
                } else {
                    expr = Expr {
                        kind: ExprKind::Call {
                            callee: Box::new(expr),
                            args,
                        },
                        span,
                    };
                }
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_arg_list(&mut self, close: &str) -> R<Vec<Expr>> {
        let saved = self.allow_struct_lit;
        self.allow_struct_lit = true;
        let mut args = Vec::new();
        while !self.is_punct(close) && !self.at_eof() {
            args.push(self.parse_expr()?);
            if !self.eat_punct(",") {
                break;
            }
        }
        self.allow_struct_lit = saved;
        Ok(args)
    }

    fn try_parse_call_type_args(&mut self) -> Option<Vec<TypeExpr>> {
        if self.cur().nl_before || !self.is_punct("<") {
            return None;
        }
        let checkpoint = self.pos;
        self.bump();
        let mut targs = Vec::new();
        while !self.is_punct(">") && !self.at_eof() {
            let Ok(ty) = self.parse_type() else {
                self.pos = checkpoint;
                return None;
            };
            targs.push(ty);
            if !self.eat_punct(",") {
                break;
            }
        }
        if !targs.is_empty() && self.eat_punct(">") && !self.cur().nl_before && self.is_punct("(") {
            Some(targs)
        } else {
            self.pos = checkpoint;
            None
        }
    }

    fn parse_primary(&mut self) -> R<Expr> {
        if let Some(expanded) = self.try_expand_macro(/* is_stmt_only = */ false)? {
            return Ok(expanded);
        }

        let start = self.cur().span;
        match &self.cur().tok {
            Tok::Int(n) => {
                let raw = *n;
                let sp = self.bump().span;
                let v = i64::try_from(raw)
                    .map_err(|_| Error::new("整数が 64 ビットの範囲を超えている").at(sp))?;
                Ok(Expr {
                    kind: ExprKind::Int(v),
                    span: sp,
                })
            }
            Tok::Float(x) => {
                let v = *x;
                let sp = self.bump().span;
                Ok(Expr {
                    kind: ExprKind::Float(v),
                    span: sp,
                })
            }
            Tok::Kw("true") => {
                let sp = self.bump().span;
                Ok(Expr {
                    kind: ExprKind::Bool(true),
                    span: sp,
                })
            }
            Tok::Kw("false") => {
                let sp = self.bump().span;
                Ok(Expr {
                    kind: ExprKind::Bool(false),
                    span: sp,
                })
            }
            Tok::Str(s) => {
                let val = s.clone();
                let sp = self.bump().span;
                Ok(Expr {
                    kind: ExprKind::Str(val),
                    span: sp,
                })
            }
            Tok::Template { parts, .. } => {
                let raw_parts = parts.clone();
                let sp = self.bump().span;
                let mut ast_parts = Vec::with_capacity(raw_parts.len());
                for part in raw_parts {
                    match part {
                        TokTemplatePart::Lit(s) => ast_parts.push(TemplatePart::Lit(s)),
                        TokTemplatePart::Code(sub_toks) => {
                            let e = parse_sub_expr(&sub_toks, self.macro_env)?;
                            ast_parts.push(TemplatePart::Expr(Box::new(e)));
                        }
                    }
                }
                Ok(Expr {
                    kind: ExprKind::Template(ast_parts),
                    span: sp,
                })
            }
            Tok::Punct("(") => {
                self.bump();
                if self.eat_punct(")") {
                    let end = self.prev_span();
                    return Ok(Expr {
                        kind: ExprKind::Unit,
                        span: start.merge(end),
                    });
                }
                let saved = self.allow_struct_lit;
                self.allow_struct_lit = true;
                let inner = self.parse_expr()?;
                self.allow_struct_lit = saved;
                self.expect_punct(")")?;
                Ok(inner)
            }
            Tok::Punct("[") => {
                self.bump();
                let elems = self.parse_arg_list("]")?;
                let end = self.expect_punct("]")?;
                Ok(Expr {
                    kind: ExprKind::Array(elems),
                    span: start.merge(end),
                })
            }
            Tok::Punct("{") => {
                if self.is_brace_lambda() {
                    self.parse_brace_lambda()
                } else {
                    let b = self.parse_block()?;
                    let span = b.span;
                    Ok(Expr {
                        kind: ExprKind::Block(b),
                        span,
                    })
                }
            }
            Tok::Kw("if") => self.parse_if(),
            Tok::Kw("match") => self.parse_match(),
            Tok::Kw("with") => self.parse_with_expr(),
            Tok::Kw("try") => {
                self.bump();
                let b = self.parse_block()?;
                let span = start.merge(b.span);
                Ok(Expr {
                    kind: ExprKind::TryBlock(b),
                    span,
                })
            }
            Tok::Kw("quote") => self.parse_quote_expr(start),
            Tok::Kw("exit") => {
                self.bump();
                let val = self.parse_expr()?;
                let span = start.merge(val.span);
                Ok(Expr {
                    kind: ExprKind::Exit(Box::new(val)),
                    span,
                })
            }
            Tok::Kw("fn") => {
                self.err("無名関数には '{ x -> ... }'（0 引数は '{ -> ... }'）を使ってください（式位置の fn(...) は廃止されました）")
            }
            Tok::Ident(_) => {
                let (path, ctx, sp) = self.parse_ident_path_ctx()?;
                if let Some(type_args) = self.try_parse_call_type_args() {
                    self.expect_punct("(")?;
                    let args = self.parse_arg_list(")")?;
                    let end = self.expect_punct(")")?;
                    return Ok(Expr {
                        kind: ExprKind::PathCall {
                            path,
                            ctx,
                            type_args,
                            args,
                        },
                        span: sp.merge(end),
                    });
                }
                let last_seg = path.last().unwrap();
                if self.allow_struct_lit
                    && last_seg.chars().next().is_some_and(char::is_uppercase)
                    && !self.cur().nl_before
                    && self.eat_punct("{")
                {
                    let mut fields = Vec::new();
                    while !self.is_punct("}") && !self.at_eof() {
                        let (fname, fctx, fsp) = self.expect_ident_ctx()?;
                        let fexpr = if self.eat_punct(":") {
                            self.parse_expr()?
                        } else {
                            Expr {
                                kind: ExprKind::Path(vec![fname.clone()], fctx),
                                span: fsp,
                            }
                        };
                        fields.push((fname, fexpr));
                        let _ = self.eat_punct(",") || self.eat_punct(";");
                    }
                    let end = self.expect_punct("}")?;
                    return Ok(Expr {
                        kind: ExprKind::StructLit { path, ctx, fields },
                        span: sp.merge(end),
                    });
                }
                Ok(Expr {
                    kind: ExprKind::Path(path, ctx),
                    span: sp,
                })
            }
            _ => self.err("式が必要です"),
        }
    }

    fn parse_if(&mut self) -> R<Expr> {
        let start = self.expect_kw("if")?;
        let saved = self.allow_struct_lit;
        self.allow_struct_lit = false;
        let cond = self.parse_expr()?;
        self.allow_struct_lit = saved;
        let then_branch = self.parse_block()?;
        let mut end = then_branch.span;
        let else_branch = if self.eat_kw("else") {
            let els = if self.is_kw("if") {
                self.parse_if()?
            } else {
                let b = self.parse_block()?;
                let bsp = b.span;
                Expr {
                    kind: ExprKind::Block(b),
                    span: bsp,
                }
            };
            end = els.span;
            Some(Box::new(els))
        } else {
            None
        };
        Ok(Expr {
            kind: ExprKind::If {
                cond: Box::new(cond),
                then_branch,
                else_branch,
            },
            span: start.merge(end),
        })
    }

    fn parse_match(&mut self) -> R<Expr> {
        let start = self.expect_kw("match")?;
        let saved = self.allow_struct_lit;
        self.allow_struct_lit = false;
        let scrutinee = self.parse_expr()?;
        self.allow_struct_lit = saved;
        self.expect_punct("{")?;
        let mut arms = Vec::new();
        while !self.is_punct("}") && !self.at_eof() {
            let pat = self.parse_pattern()?;
            self.expect_punct("->")?;
            let saved_lit = self.allow_struct_lit;
            self.allow_struct_lit = true;
            let arm_sp = self.cur().span;
            let body = if self.eat_kw("break") {
                Expr {
                    kind: ExprKind::Block(crate::ast::Block {
                        stmts: vec![crate::ast::Stmt::Break { span: arm_sp }],
                        tail: None,
                        span: arm_sp,
                    }),
                    span: arm_sp,
                }
            } else if self.eat_kw("continue") {
                Expr {
                    kind: ExprKind::Block(crate::ast::Block {
                        stmts: vec![crate::ast::Stmt::Continue { span: arm_sp }],
                        tail: None,
                        span: arm_sp,
                    }),
                    span: arm_sp,
                }
            } else if self.eat_kw("return") {
                let val = if self.is_punct("}")
                    || self.is_punct(",")
                    || self.is_punct(";")
                    || self.cur().nl_before
                    || self.at_eof()
                {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                let rsp = val.as_ref().map_or(arm_sp, |v| arm_sp.merge(v.span));
                Expr {
                    kind: ExprKind::Block(crate::ast::Block {
                        stmts: vec![crate::ast::Stmt::Return {
                            value: val,
                            span: rsp,
                        }],
                        tail: None,
                        span: rsp,
                    }),
                    span: rsp,
                }
            } else {
                self.parse_expr()?
            };
            self.allow_struct_lit = saved_lit;
            let arm_span = pat.span.merge(body.span);
            arms.push(MatchArm {
                pat,
                body,
                span: arm_span,
            });
            let _ = self.eat_punct(",") || self.eat_punct(";");
        }
        let end = self.expect_punct("}")?;
        Ok(Expr {
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            span: start.merge(end),
        })
    }

    fn is_question_map_block(&self) -> bool {
        if !self.is_punct("{") {
            return false;
        }
        match self.peek_tok(1) {
            Tok::Punct("->") => true,
            Tok::Ident(_) => self.peek_tok(2) == &Tok::Punct("->"),
            _ => false,
        }
    }

    fn parse_question_map_block(&mut self) -> R<PropagateMap> {
        let start = self.expect_punct("{")?;
        let binder = if self.eat_punct("->") {
            None
        } else {
            let (name, ctx, _) = self.expect_ident_ctx()?;
            self.expect_punct("->")?;
            Some((name, ctx))
        };
        let saved = self.allow_struct_lit;
        self.allow_struct_lit = true;
        let (stmts, tail) = self.parse_block_contents("}")?;
        self.allow_struct_lit = saved;
        let end = self.expect_punct("}")?;
        let span = start.merge(end);
        Ok(PropagateMap {
            binder,
            body: Block { stmts, tail, span },
            span,
        })
    }

    fn is_brace_lambda(&self) -> bool {
        if !self.is_punct("{") {
            return false;
        }
        if self.peek_tok(1) == &Tok::Punct("->") {
            return true;
        }
        let mut k = 1usize;
        loop {
            let Tok::Ident(_) = self.peek_tok(k) else {
                return false;
            };
            k += 1;
            if self.peek_tok(k) == &Tok::Punct(":") {
                k += 1;
                // 型注釈を走査（`<...>`, `(...)`, `[...]` のネストおよび関数型 `->`、`with ...` を通過）
                let mut angle = 0usize;
                let mut paren = 0usize;
                let mut bracket = 0usize;
                let mut saw_any = false;
                loop {
                    match self.peek_tok(k) {
                        Tok::Eof | Tok::Punct("{" | "}" | ";") => return false,
                        Tok::Punct("<") => {
                            saw_any = true;
                            angle += 1;
                            k += 1;
                        }
                        Tok::Punct(">") if angle > 0 => {
                            angle -= 1;
                            k += 1;
                        }
                        Tok::Punct("(") => {
                            saw_any = true;
                            paren += 1;
                            k += 1;
                        }
                        Tok::Punct(")") if paren > 0 => {
                            paren -= 1;
                            k += 1;
                        }
                        Tok::Punct("[") => {
                            saw_any = true;
                            bracket += 1;
                            k += 1;
                        }
                        Tok::Punct("]") if bracket > 0 => {
                            bracket -= 1;
                            k += 1;
                        }
                        Tok::Punct(",") if angle == 0 && paren == 0 && bracket == 0 => break,
                        Tok::Punct("->") if angle == 0 && paren == 0 && bracket == 0 => {
                            // 直前が `)` でないならラムダ本体の `->`。直前が `)` なら関数型 `(A) -> B` の可能性を確認:
                            // `Parser::parse_brace_lambda` で実際に `parse_type` を試して判定できるよう、ここでは checkpoint 試行を使う。
                            return self.probe_brace_lambda_with_types();
                        }
                        _ => {
                            saw_any = true;
                            k += 1;
                        }
                    }
                }
                if !saw_any {
                    return false;
                }
            }
            match self.peek_tok(k) {
                Tok::Punct("->") => return true,
                Tok::Punct(",") => {
                    k += 1;
                    if self.peek_tok(k) == &Tok::Punct("->") {
                        return true;
                    }
                }
                _ => return false,
            }
        }
    }

    fn probe_brace_lambda_with_types(&self) -> bool {
        let mut probe = Parser {
            tokens: self.tokens.clone(),
            pos: self.pos + 1,
            allow_struct_lit: true,
            macro_env: None,
            in_macro_def: self.in_macro_def,
            in_template_expansion: false,
        };
        if probe.eat_punct("->") {
            return true;
        }
        loop {
            if probe.expect_ident().is_err() {
                return false;
            }
            if probe.eat_punct(":") && probe.parse_type().is_err() {
                return false;
            }
            if probe.eat_punct("->") {
                return true;
            }
            if !probe.eat_punct(",") {
                return false;
            }
            if probe.eat_punct("->") {
                return true;
            }
        }
    }

    fn parse_brace_lambda(&mut self) -> R<Expr> {
        let start = self.expect_punct("{")?;
        let mut params: Vec<(String, SyntaxContext, Option<TypeExpr>)> = Vec::new();
        if !self.eat_punct("->") {
            loop {
                let (pname, pctx, _) = self.expect_ident_ctx()?;
                let pty = if self.eat_punct(":") {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                params.push((pname, pctx, pty));
                if self.eat_punct("->") {
                    break;
                }
                self.expect_punct(",")?;
                if self.eat_punct("->") {
                    break;
                }
            }
        }
        let saved = self.allow_struct_lit;
        self.allow_struct_lit = true;
        let (stmts, tail) = self.parse_block_contents("}")?;
        self.allow_struct_lit = saved;
        let end = self.expect_punct("}")?;
        let span = start.merge(end);
        Ok(Expr {
            kind: ExprKind::Lambda {
                params,
                ret: None,
                body: Block { stmts, tail, span },
            },
            span,
        })
    }

    fn parse_with_expr(&mut self) -> R<Expr> {
        let start = self.expect_kw("with")?;
        let mut provisions = Vec::new();
        loop {
            let (path, ctx, pstart) = self.parse_ident_path_ctx()?;
            let (module, cap_name) = split_opt_module(path, pstart)?;
            let mut type_args = Vec::new();
            if !self.cur().nl_before && self.eat_punct("<") {
                while !self.is_punct(">") && !self.at_eof() {
                    type_args.push(self.parse_type()?);
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                self.expect_punct(">")?;
            }
            if self.is_punct("(") {
                return self.err("v0.3 では 'with Cap(...) { ... }' は廃止されました。'with Cap { op(x) -> ... } in { ... }' を使ってください");
            }
            self.expect_punct("{")?;
            let mut arms = Vec::new();
            self.skip_semi();
            while !self.is_punct("}") && !self.at_eof() {
                let (op_name, arm_start) = self.expect_ident()?;
                self.expect_punct("(")?;
                let mut params = Vec::new();
                while !self.is_punct(")") && !self.at_eof() {
                    let (pname, pctx, _) = self.expect_ident_ctx()?;
                    let pty = if self.eat_punct(":") {
                        Some(self.parse_type()?)
                    } else {
                        None
                    };
                    params.push((pname, pctx, pty));
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                self.expect_punct(")")?;
                self.expect_punct("->")?;
                let saved = self.allow_struct_lit;
                self.allow_struct_lit = true;
                let arm_body = if self.is_punct("{") && !self.is_brace_lambda() {
                    self.parse_block()?
                } else {
                    let e = self.parse_expr()?;
                    let esp = e.span;
                    Block {
                        stmts: Vec::new(),
                        tail: Some(Box::new(e)),
                        span: esp,
                    }
                };
                self.allow_struct_lit = saved;
                let arm_span = arm_start.merge(arm_body.span);
                arms.push(WithOpArm {
                    op_name,
                    params,
                    body: arm_body,
                    span: arm_span,
                });
                let _ = self.eat_punct(",") || self.eat_punct(";");
            }
            let pend = self.expect_punct("}")?;
            provisions.push(WithProvision {
                module,
                cap_name,
                type_args,
                ctx,
                arms,
                span: pstart.merge(pend),
            });
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_kw("in")?;
        let body = self.parse_block()?;
        let span = start.merge(body.span);
        Ok(Expr {
            kind: ExprKind::With { provisions, body },
            span,
        })
    }
}
