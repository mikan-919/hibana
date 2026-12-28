//! 型式（`TypeExpr`）およびパターン（`Pat`）の構文解析。

use super::{Parser, split_opt_module};
use crate::ast::{Pat, PatKind, TypeExpr, TypeExprKind};
use crate::lexer::Tok;
use hibana_span::{Error, R};

impl<'a> Parser<'a> {
    pub(crate) fn parse_type(&mut self) -> R<TypeExpr> {
        let start = self.cur().span;
        let mut base = if self.eat_punct("(") {
            let mut params = Vec::new();
            while !self.is_punct(")") && !self.at_eof() {
                if matches!(self.peek_tok(0), Tok::Ident(_)) && self.peek_tok(1) == &Tok::Punct(":")
                {
                    self.bump();
                    self.bump();
                }
                params.push(self.parse_type()?);
                if !self.eat_punct(",") {
                    break;
                }
            }
            self.expect_punct(")")?;
            if self.eat_punct("->") {
                let ret = self.parse_type()?;
                let effects = self.parse_optional_with_clause()?.unwrap_or_default();
                let end = effects.last().map(|w| w.span).unwrap_or(ret.span);
                TypeExpr {
                    kind: TypeExprKind::Fn {
                        params,
                        ret: Box::new(ret),
                        effects,
                    },
                    span: start.merge(end),
                }
            } else if params.len() == 1 {
                params.pop().unwrap()
            } else {
                return self.err("関数型には '->' が必要です");
            }
        } else {
            let (path, ctx, mut sp) = self.parse_ident_path_ctx()?;
            let (module, name) = split_opt_module(path, sp)?;
            let mut args = Vec::new();
            if !self.cur().nl_before && self.eat_punct("<") {
                while !self.is_punct(">") && !self.at_eof() {
                    args.push(self.parse_type()?);
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                let end = self.expect_punct(">")?;
                sp = sp.merge(end);
            }
            TypeExpr {
                kind: TypeExprKind::Named {
                    module,
                    name,
                    args,
                    ctx,
                },
                span: sp,
            }
        };

        while !self.cur().nl_before && self.eat_punct("[") {
            let (binder, binder_ctx, _) = self.expect_ident_ctx()?;
            self.expect_punct("->")?;
            let saved = self.allow_struct_lit;
            self.allow_struct_lit = true;
            let pred = self.parse_expr()?;
            self.allow_struct_lit = saved;
            let end = self.expect_punct("]")?;
            let span = base.span.merge(end);
            base = TypeExpr {
                kind: TypeExprKind::Refine {
                    base: Box::new(base),
                    binder,
                    binder_ctx,
                    pred: Box::new(pred),
                },
                span,
            };
        }
        Ok(base)
    }

    pub(crate) fn parse_pattern(&mut self) -> R<Pat> {
        let start = self.cur().span;
        if self.eat_punct("-") {
            match &self.cur().tok {
                Tok::Int(n) => {
                    let raw = *n;
                    let end = self.bump().span;
                    let val = if raw == 9_223_372_036_854_775_808 {
                        i64::MIN
                    } else {
                        let pos = i64::try_from(raw)
                            .map_err(|_| Error::new("整数パターンが範囲外です").at(end))?;
                        -pos
                    };
                    return Ok(Pat {
                        kind: PatKind::Int(val),
                        span: start.merge(end),
                    });
                }
                _ => return self.err("'-' の後には整数リテラルが必要です"),
            }
        }
        match &self.cur().tok {
            Tok::Int(n) => {
                let raw = *n;
                let sp = self.bump().span;
                let val = i64::try_from(raw)
                    .map_err(|_| Error::new("整数パターンが範囲外です").at(sp))?;
                Ok(Pat {
                    kind: PatKind::Int(val),
                    span: sp,
                })
            }
            Tok::Kw("true") => {
                let sp = self.bump().span;
                Ok(Pat {
                    kind: PatKind::Bool(true),
                    span: sp,
                })
            }
            Tok::Kw("false") => {
                let sp = self.bump().span;
                Ok(Pat {
                    kind: PatKind::Bool(false),
                    span: sp,
                })
            }
            Tok::Str(s) => {
                let val = s.clone();
                let sp = self.bump().span;
                Ok(Pat {
                    kind: PatKind::Str(val),
                    span: sp,
                })
            }
            Tok::Ident(s) if s == "_" => {
                let sp = self.bump().span;
                Ok(Pat {
                    kind: PatKind::Wildcard,
                    span: sp,
                })
            }
            Tok::Ident(_) => {
                let (path, ctx, sp) = self.parse_ident_path_ctx()?;
                if !self.cur().nl_before && self.eat_punct("(") {
                    let mut args = Vec::new();
                    while !self.is_punct(")") && !self.at_eof() {
                        args.push(self.parse_pattern()?);
                        if !self.eat_punct(",") {
                            break;
                        }
                    }
                    let end = self.expect_punct(")")?;
                    return Ok(Pat {
                        kind: PatKind::TupleCtor { path, ctx, args },
                        span: sp.merge(end),
                    });
                }
                if !self.cur().nl_before && self.eat_punct("{") {
                    let mut fields = Vec::new();
                    while !self.is_punct("}") && !self.at_eof() {
                        if self.eat_punct("..") {
                            let _ = self.eat_punct(",");
                            break;
                        }
                        let (fname, fctx, fsp) = self.expect_ident_ctx()?;
                        let fpat = if self.eat_punct(":") {
                            self.parse_pattern()?
                        } else {
                            Pat {
                                kind: PatKind::Ident(fname.clone(), fctx),
                                span: fsp,
                            }
                        };
                        fields.push((fname, fpat));
                        let _ = self.eat_punct(",");
                    }
                    let end = self.expect_punct("}")?;
                    return Ok(Pat {
                        kind: PatKind::Struct { path, ctx, fields },
                        span: sp.merge(end),
                    });
                }
                if path.len() == 1 {
                    Ok(Pat {
                        kind: PatKind::Ident(path.into_iter().next().unwrap(), ctx),
                        span: sp,
                    })
                } else {
                    Ok(Pat {
                        kind: PatKind::Path(path, ctx),
                        span: sp,
                    })
                }
            }
            _ => self.err("パターンが必要です"),
        }
    }
}
