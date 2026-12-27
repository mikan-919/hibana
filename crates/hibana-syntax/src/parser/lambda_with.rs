//! 無名関数 `{ params -> body }`・`? { e -> ... }` エラー変換・`with Cap { ... } in { ... }` の構文解析。

use super::{Parser, split_opt_module};
use crate::ast::{Block, Expr, ExprKind, PropagateMap, TypeExpr, WithOpArm, WithProvision};
use crate::lexer::{SyntaxContext, Tok};
use hibana_span::R;

impl<'a> Parser<'a> {
    pub(crate) fn is_question_map_block(&self) -> bool {
        if !self.is_punct("{") {
            return false;
        }
        match self.peek_tok(1) {
            Tok::Punct("->") => true,
            Tok::Ident(_) => self.peek_tok(2) == &Tok::Punct("->"),
            _ => false,
        }
    }

    pub(crate) fn parse_question_map_block(&mut self) -> R<PropagateMap> {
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

    pub(crate) fn is_brace_lambda(&self) -> bool {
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
            raw_source: self.raw_source,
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

    pub(crate) fn parse_brace_lambda(&mut self) -> R<Expr> {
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

    pub(crate) fn parse_with_expr(&mut self) -> R<Expr> {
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
                let (op_name, arm_start) = self.expect_member_name()?;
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
