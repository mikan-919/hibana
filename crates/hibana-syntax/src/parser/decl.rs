//! トップレベル宣言構文解析（`use`, `type`, `struct`, `enum`, `trait`, `impl`, `fn`, `test`, `syntax`, `macro`）。

use super::{MacroEnv, Parser, split_opt_module};
use crate::ast::{
    Block, CapabilityDecl, CapabilityOpDecl, EnumDecl, EnumVariantDecl, ExternBlockDecl,
    ExternFnDecl, FnDecl, GenericKind, GenericParam, ImplDecl, ImplMethodDecl, Item, MacroDecl,
    MacroTarget, Program, StructDecl, SyntaxDecl, TestBody, TestDecl, TestSuiteEntry, TraitBound,
    TraitDecl, TraitMethodDecl, TypeAliasDecl, TypeExpr, UseDecl, UseSelection, VerifyDecl,
    WithReq,
};
use crate::lexer::{SyntaxContext, Tok};
use hibana_span::{Error, R};

impl<'a> Parser<'a> {
    pub(crate) fn parse_program(&mut self) -> R<Program> {
        let mut uses = Vec::new();
        let mut items = Vec::new();
        self.skip_semi();
        while !self.at_eof() {
            if self.is_kw("use") {
                self.parse_use_into(&mut uses)?;
                self.skip_semi();
                continue;
            }
            if let Some(expanded_toks) = self.try_expand_decl_macro()? {
                let Some(env) = self.macro_env else {
                    unreachable!()
                };
                if env.depth >= 64 {
                    return Err(Error::new("宣言マクロの展開が深すぎます").at(self.prev_span()));
                }
                let sub_env = MacroEnv {
                    grammar: env.grammar,
                    sources: env.sources,
                    depth: env.depth + 1,
                    current_mod: env.current_mod,
                    traces: env.traces,
                };
                let sub_prog = super::parse_tokens_with_macros(&expanded_toks, Some(&sub_env))?;
                uses.extend(sub_prog.uses);
                items.extend(sub_prog.items);
                self.skip_semi();
                continue;
            }
            items.push(self.parse_item()?);
            self.skip_semi();
        }
        Ok(Program { uses, items })
    }

    pub(crate) fn parse_use_into(&mut self, out: &mut Vec<UseDecl>) -> R<()> {
        let start = self.expect_kw("use")?;
        let (path, mut end) = self.parse_ident_path()?;
        if !self.is_punct("->") {
            out.push(UseDecl {
                path,
                selection: None,
                span: start.merge(end),
            });
            return Ok(());
        }
        while self.eat_punct("->") {
            if self.eat_punct("*") {
                end = self.prev_span();
                out.push(UseDecl {
                    path: path.clone(),
                    selection: Some(UseSelection::All),
                    span: start.merge(end),
                });
                break;
            } else {
                self.expect_punct("{")?;
                let mut names = Vec::new();
                while !self.is_punct("}") && !self.at_eof() {
                    let (seg_path, sp) = self.parse_ident_path()?;
                    names.push((seg_path.join("::"), sp));
                    if !self.eat_punct(",") && !self.cur().nl_before {
                        break;
                    }
                }
                end = self.expect_punct("}")?;
                out.push(UseDecl {
                    path: path.clone(),
                    selection: Some(UseSelection::Names(names)),
                    span: start.merge(end),
                });
            }
        }
        Ok(())
    }

    pub(crate) fn parse_generic_params(&mut self) -> R<Vec<GenericParam>> {
        if !self.eat_punct("<") {
            return Ok(Vec::new());
        }
        let mut params = Vec::new();
        while !self.is_punct(">") && !self.at_eof() {
            let (name, pstart) = self.expect_ident()?;
            let mut pend = pstart;
            let kind = if self.eat_punct(":") {
                if matches!(&self.cur().tok, Tok::Ident(s) if s == "Type") {
                    pend = self.bump().span;
                    GenericKind::Type { bounds: Vec::new() }
                } else if matches!(&self.cur().tok, Tok::Ident(s) if s == "Capability") {
                    pend = self.bump().span;
                    GenericKind::Capability
                } else if matches!(&self.cur().tok, Tok::Ident(s) if s == "Effect") {
                    return self
                        .err("v0.3 では '<R: Effect>' は '<R: Capability>' に変更されました");
                } else {
                    let mut bounds = Vec::new();
                    loop {
                        let b = self.parse_trait_bound()?;
                        pend = b.span;
                        bounds.push(b);
                        if !self.eat_punct("+") {
                            break;
                        }
                    }
                    GenericKind::Type { bounds }
                }
            } else {
                GenericKind::Type { bounds: Vec::new() }
            };
            params.push(GenericParam {
                name,
                kind,
                span: pstart.merge(pend),
            });
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_punct(">")?;
        Ok(params)
    }

    pub(crate) fn parse_trait_bound(&mut self) -> R<TraitBound> {
        let (path, ctx, mut span) = self.parse_ident_path_ctx()?;
        let (module, trait_name) = split_opt_module(path, span)?;
        let mut type_args = Vec::new();
        if !self.cur().nl_before && self.eat_punct("<") {
            while !self.is_punct(">") && !self.at_eof() {
                type_args.push(self.parse_type()?);
                if !self.eat_punct(",") {
                    break;
                }
            }
            let end = self.expect_punct(">")?;
            span = span.merge(end);
        }
        Ok(TraitBound {
            module,
            trait_name,
            type_args,
            ctx,
            span,
        })
    }

    fn parse_item(&mut self) -> R<Item> {
        let start = self.cur().span;
        // 文脈キーワード `test 'name' { ... }` / `verify 'name' (...) { ... }`
        if matches!(&self.cur().tok, Tok::Ident(s) if s == "test")
            && matches!(self.peek_tok(1), Tok::Str(_))
        {
            return self.parse_test_decl().map(Item::Test);
        }
        if matches!(&self.cur().tok, Tok::Ident(s) if s == "verify")
            && matches!(self.peek_tok(1), Tok::Str(_))
        {
            return self.parse_verify_decl().map(Item::Verify);
        }
        if self.is_kw("syntax") {
            return self.parse_syntax_decl().map(Item::Syntax);
        }
        if self.is_kw("macro") {
            return self.parse_macro_decl().map(Item::Macro);
        }
        if self.is_kw("extern") {
            return self.parse_extern_block().map(Item::Extern);
        }

        let is_pub = self.eat_kw("pub");
        if is_pub && self.is_kw("extern") {
            return self.err("pub は extern ブロックではなく内部の各 fn に付けてください");
        }
        match &self.cur().tok {
            Tok::Kw("type") => {
                self.bump();
                let (name, _) = self.expect_ident()?;
                let generics = self.parse_generic_params()?;
                self.expect_punct("=")?;
                let ty = self.parse_type()?;
                let span = start.merge(ty.span);
                Ok(Item::TypeAlias(TypeAliasDecl {
                    is_pub,
                    name,
                    generics,
                    ty,
                    span,
                }))
            }
            Tok::Kw("struct") => {
                self.bump();
                let (name, _) = self.expect_ident()?;
                let generics = self.parse_generic_params()?;
                if self.eat_punct("(") {
                    let mut fields = Vec::new();
                    let mut idx = 0usize;
                    while !self.is_punct(")") && !self.at_eof() {
                        let ty = self.parse_type()?;
                        fields.push((idx.to_string(), ty));
                        idx += 1;
                        if !self.eat_punct(",") {
                            break;
                        }
                    }
                    let end = self.expect_punct(")")?;
                    Ok(Item::Struct(StructDecl {
                        is_pub,
                        name,
                        generics,
                        is_tuple: true,
                        fields,
                        span: start.merge(end),
                    }))
                } else {
                    self.expect_punct("{")?;
                    let mut fields = Vec::new();
                    while !self.is_punct("}") && !self.at_eof() {
                        let (fname, _) = self.expect_ident()?;
                        self.expect_punct(":")?;
                        let fty = self.parse_type()?;
                        fields.push((fname, fty));
                        let _ = self.eat_punct(",") || self.eat_punct(";");
                    }
                    let end = self.expect_punct("}")?;
                    Ok(Item::Struct(StructDecl {
                        is_pub,
                        name,
                        generics,
                        is_tuple: false,
                        fields,
                        span: start.merge(end),
                    }))
                }
            }
            Tok::Kw("enum") => {
                self.bump();
                let (name, _) = self.expect_ident()?;
                let generics = self.parse_generic_params()?;
                self.expect_punct("{")?;
                let mut variants = Vec::new();
                while !self.is_punct("}") && !self.at_eof() {
                    let (vname, vstart) = self.expect_ident()?;
                    let mut vend = vstart;
                    let mut is_record = false;
                    let mut fields = Vec::new();
                    if !self.cur().nl_before && self.eat_punct("(") {
                        let mut idx = 0usize;
                        while !self.is_punct(")") && !self.at_eof() {
                            let fname = if matches!(self.peek_tok(0), Tok::Ident(_))
                                && self.peek_tok(1) == &Tok::Punct(":")
                            {
                                let (fnm, _) = self.expect_ident()?;
                                self.expect_punct(":")?;
                                fnm
                            } else {
                                idx.to_string()
                            };
                            let fty = self.parse_type()?;
                            fields.push((fname, fty));
                            idx += 1;
                            if !self.eat_punct(",") {
                                break;
                            }
                        }
                        vend = self.expect_punct(")")?;
                    } else if !self.cur().nl_before && self.eat_punct("{") {
                        is_record = true;
                        while !self.is_punct("}") && !self.at_eof() {
                            let (fname, _) = self.expect_ident()?;
                            self.expect_punct(":")?;
                            let fty = self.parse_type()?;
                            fields.push((fname, fty));
                            let _ = self.eat_punct(",") || self.eat_punct(";");
                        }
                        vend = self.expect_punct("}")?;
                    }
                    variants.push(EnumVariantDecl {
                        name: vname,
                        is_record,
                        fields,
                        span: vstart.merge(vend),
                    });
                    let _ = self.eat_punct(",") || self.eat_punct(";");
                }
                let end = self.expect_punct("}")?;
                Ok(Item::Enum(EnumDecl {
                    is_pub,
                    name,
                    generics,
                    variants,
                    span: start.merge(end),
                }))
            }
            Tok::Kw("trait") => {
                self.bump();
                let (name, _) = self.expect_ident()?;
                let generics = self.parse_generic_params()?;
                let mut super_traits = Vec::new();
                if self.eat_punct(":") {
                    loop {
                        super_traits.push(self.parse_trait_bound()?);
                        if !self.eat_punct("+") {
                            break;
                        }
                    }
                }
                self.expect_punct("{")?;
                let mut methods = Vec::new();
                while !self.is_punct("}") && !self.at_eof() {
                    methods.push(self.parse_trait_method()?);
                    self.skip_semi();
                }
                let end = self.expect_punct("}")?;
                Ok(Item::Trait(TraitDecl {
                    is_pub,
                    name,
                    generics,
                    super_traits,
                    methods,
                    span: start.merge(end),
                }))
            }
            Tok::Kw("capability") => {
                self.bump();
                let (name, _) = self.expect_ident()?;
                let generics = self.parse_generic_params()?;
                self.expect_punct("{")?;
                let mut ops = Vec::new();
                self.skip_semi();
                while !self.is_punct("}") && !self.at_eof() {
                    ops.push(self.parse_capability_op()?);
                    self.skip_semi();
                }
                let end = self.expect_punct("}")?;
                Ok(Item::Capability(CapabilityDecl {
                    is_pub,
                    name,
                    generics,
                    ops,
                    span: start.merge(end),
                }))
            }
            Tok::Kw("impl") => {
                if is_pub {
                    return self.err("impl には pub を付けられません");
                }
                self.bump();
                let generics = self.parse_generic_params()?;
                let bound = self.parse_trait_bound()?;
                self.expect_kw("for")?;
                let target_ty = self.parse_type()?;
                self.expect_punct("{")?;
                let mut methods = Vec::new();
                while !self.is_punct("}") && !self.at_eof() {
                    methods.push(self.parse_impl_method()?);
                    self.skip_semi();
                }
                let end = self.expect_punct("}")?;
                Ok(Item::Impl(ImplDecl {
                    generics,
                    trait_module: bound.module,
                    trait_name: bound.trait_name,
                    trait_args: bound.type_args,
                    trait_ctx: bound.ctx,
                    target_ty,
                    methods,
                    span: start.merge(end),
                }))
            }
            Tok::Kw("fn") => {
                self.bump();
                let (first_name, _) = self.expect_member_name()?;
                let (owner_type, name) = if !self.cur().nl_before && self.eat_punct("::") {
                    let (mname, _) = self.expect_member_name()?;
                    (Some(first_name), mname)
                } else {
                    (None, first_name)
                };
                let generics = self.parse_generic_params()?;
                self.expect_punct("(")?;
                let params = self.parse_typed_params_ctx(")")?;
                self.expect_punct(")")?;
                let ret = if self.eat_punct("->") {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                let effects = self.parse_optional_with_clause()?;
                let body = self.parse_block()?;
                let span = start.merge(body.span);
                Ok(Item::Fn(FnDecl {
                    is_pub,
                    owner_type,
                    name,
                    generics,
                    params,
                    ret,
                    effects,
                    body,
                    span,
                }))
            }
            _ => self.err(
                "宣言（use, fn, extern, struct, enum, type, trait, capability, impl, syntax, macro, test, verify）が必要です",
            ),
        }
    }

    pub(crate) fn parse_extern_block(&mut self) -> R<ExternBlockDecl> {
        let start = self.expect_kw("extern")?;
        let module_spec = match &self.cur().tok {
            Tok::Str(s) => {
                let v = s.clone();
                self.bump();
                v
            }
            _ => {
                return self
                    .err("extern の後にはモジュール文字列リテラル（例: './host.mjs'）が必要です");
            }
        };
        self.expect_punct("{")?;
        let mut fns = Vec::new();
        self.skip_semi();
        while !self.is_punct("}") && !self.at_eof() {
            let fstart = self.cur().span;
            let fn_pub = self.eat_kw("pub");
            self.expect_kw("fn")?;
            let (name, _) = self.expect_ident()?;
            if self.is_punct("<") {
                return self.err("extern 関数はジェネリック引数を持てません");
            }
            self.expect_punct("(")?;
            let params = self.parse_typed_params_ctx(")")?;
            self.expect_punct(")")?;
            let ret = if self.eat_punct("->") {
                Some(self.parse_type()?)
            } else {
                None
            };
            let effects = self.parse_optional_with_clause()?;
            let _ = self.eat_punct(";");
            let fend = self.prev_span();
            fns.push(ExternFnDecl {
                is_pub: fn_pub,
                name,
                params,
                ret,
                effects,
                span: fstart.merge(fend),
            });
            self.skip_semi();
        }
        let end = self.expect_punct("}")?;
        Ok(ExternBlockDecl {
            module_spec,
            fns,
            span: start.merge(end),
        })
    }

    pub(crate) fn parse_syntax_decl(&mut self) -> R<SyntaxDecl> {
        let start = self.expect_kw("syntax")?;
        let (name, _) = self.expect_ident()?;
        self.expect_punct("=")?;
        let pat_start = self.pos;
        let _ = crate::macro_pat::parse_pattern_from(self)?;
        let pat_end = self.pos;
        let _ = self.eat_punct(";");
        let end = self.prev_span();
        Ok(SyntaxDecl {
            name,
            pattern_tokens: self.tokens[pat_start..pat_end].to_vec(),
            span: start.merge(end),
        })
    }

    pub(crate) fn parse_macro_decl(&mut self) -> R<MacroDecl> {
        let start = self.expect_kw("macro")?;
        let (name, _) = self.expect_ident()?;
        self.expect_punct("(")?;
        let pat_start = self.pos;
        let _ = crate::macro_pat::parse_pattern_from(self)?;
        let pat_end = self.pos;
        self.expect_punct(")")?;
        let target = if self.eat_punct("->") {
            let (kind, sp) = self.expect_ident()?;
            match kind.as_str() {
                "Expr" => MacroTarget::Expr,
                "Stmt" => MacroTarget::Stmt,
                "Decl" => MacroTarget::Decl,
                _ => return Err(Error::new("マクロの戻り値は Expr・Stmt・Decl です").at(sp)),
            }
        } else {
            MacroTarget::Expr
        };
        self.expect_punct("{")?;
        let body_start = self.pos;
        let mut depth = 1usize;
        while depth > 0 {
            match &self.cur().tok {
                Tok::Punct("{") => {
                    depth += 1;
                    self.bump();
                }
                Tok::Punct("}") => {
                    depth -= 1;
                    self.bump();
                }
                Tok::Eof => return self.err("マクロ本体の '}' が足りません"),
                _ => {
                    self.bump();
                }
            }
        }
        let body_end = self.pos - 1;
        let end = self.prev_span();
        Ok(MacroDecl {
            name,
            pattern_tokens: self.tokens[pat_start..pat_end].to_vec(),
            target,
            body_tokens: self.tokens[body_start..body_end].to_vec(),
            span: start.merge(end),
        })
    }

    fn parse_test_decl(&mut self) -> R<TestDecl> {
        let start = self.bump().span; // 'test'
        let Tok::Str(name) = self.cur().tok.clone() else {
            return self.err("test の後にテスト名の文字列が必要です");
        };
        self.bump();
        let open_sp = self.expect_punct("{")?;
        let (setup, entries, end_sp) = self.parse_test_suite_inner()?;
        let body = if entries.is_empty() {
            TestBody::Simple(Block {
                stmts: setup,
                tail: None,
                span: open_sp.merge(end_sp),
            })
        } else {
            TestBody::Suite { setup, entries }
        };
        Ok(TestDecl {
            name,
            body,
            span: start.merge(end_sp),
        })
    }

    fn parse_verify_decl(&mut self) -> R<VerifyDecl> {
        let start = self.bump().span; // 'verify'
        let Tok::Str(name) = self.cur().tok.clone() else {
            return self.err("verify の後に仕様名の文字列が必要です");
        };
        self.bump();
        self.expect_punct("(")?;
        let params = self.parse_typed_params_ctx(")")?;
        self.expect_punct(")")?;
        let body = self.parse_block()?;
        let span = start.merge(body.span);
        Ok(VerifyDecl {
            name,
            params,
            body,
            span,
        })
    }

    fn parse_test_suite_inner(
        &mut self,
    ) -> R<(
        Vec<crate::ast::Stmt>,
        Vec<TestSuiteEntry>,
        hibana_span::Span,
    )> {
        let mut setup = Vec::new();
        let mut entries = Vec::new();
        let mut trailing_span = None;
        self.skip_semi();
        while !self.is_punct("}") && !self.at_eof() {
            if matches!(&self.cur().tok, Tok::Ident(w) if w == "describe" || w == "it")
                && matches!(self.peek_tok(1), Tok::Str(_))
                && self.peek_tok(2) == &Tok::Punct("{")
            {
                let kw_tok = self.bump();
                let is_it = matches!(&kw_tok.tok, Tok::Ident(w) if w == "it");
                let Tok::Str(label) = self.bump().tok else {
                    unreachable!()
                };
                if is_it {
                    let body = self.parse_block()?;
                    let sp = kw_tok.span.merge(body.span);
                    entries.push(TestSuiteEntry::It {
                        name: label,
                        body,
                        span: sp,
                    });
                } else {
                    self.expect_punct("{")?;
                    let (sub_setup, sub_entries, close_sp) = self.parse_test_suite_inner()?;
                    if !Self::has_any_it(&sub_entries) {
                        return Err(Error::new(format!("describe '{label}' に it がありません"))
                            .at(kw_tok.span));
                    }
                    entries.push(TestSuiteEntry::Describe {
                        name: label,
                        setup: sub_setup,
                        entries: sub_entries,
                        span: kw_tok.span.merge(close_sp),
                    });
                }
                trailing_span = None;
                self.skip_semi();
                continue;
            }
            if !entries.is_empty() && trailing_span.is_none() {
                trailing_span = Some(self.cur().span);
            }
            let stmt = self.parse_stmt()?;
            self.skip_semi();
            setup.push(stmt);
        }
        let end_sp = self.expect_punct("}")?;
        if let Some(sp) = trailing_span {
            return Err(Error::new(
                "最後の it・describe の後の文はどの it でも実行されません（前に置いてください）",
            )
            .at(sp));
        }
        Ok((setup, entries, end_sp))
    }

    fn has_any_it(entries: &[TestSuiteEntry]) -> bool {
        entries.iter().any(|e| match e {
            TestSuiteEntry::It { .. } => true,
            TestSuiteEntry::Describe { entries, .. } => Self::has_any_it(entries),
        })
    }

    fn parse_capability_op(&mut self) -> R<CapabilityOpDecl> {
        let start = self.expect_kw("fn")?;
        let (name, _) = self.expect_member_name()?;
        self.expect_punct("(")?;
        if matches!(&self.cur().tok, Tok::Ident(s) if s == "self")
            && matches!(self.peek_tok(1), Tok::Punct("," | ")"))
        {
            return self.err("capability の操作には self 引数を書きません（例: fn op(x: T) -> R）");
        }
        let params = self
            .parse_typed_params_ctx(")")?
            .into_iter()
            .map(|(n, _, t)| (n, t))
            .collect();
        let end_paren = self.expect_punct(")")?;
        let ret = if self.eat_punct("->") {
            Some(self.parse_type()?)
        } else {
            None
        };
        let effects = self.parse_optional_with_clause()?;
        let end = effects
            .as_ref()
            .and_then(|es| es.last().map(|w| w.span))
            .or_else(|| ret.as_ref().map(|t| t.span))
            .unwrap_or(end_paren);
        Ok(CapabilityOpDecl {
            name,
            params,
            ret,
            effects,
            span: start.merge(end),
        })
    }

    fn parse_trait_method(&mut self) -> R<TraitMethodDecl> {
        let start = self.expect_kw("fn")?;
        let (name, _) = self.expect_member_name()?;
        self.expect_punct("(")?;
        let (first_param, _) = self.expect_ident()?;
        if first_param != "self" {
            return self.err("トレイトのメソッドの第1引数は self が必要です");
        }
        let _ = self.eat_punct(",");
        let params = self
            .parse_typed_params_ctx(")")?
            .into_iter()
            .map(|(n, _, t)| (n, t))
            .collect();
        let end_paren = self.expect_punct(")")?;
        let ret = if self.eat_punct("->") {
            Some(self.parse_type()?)
        } else {
            None
        };
        let effects = self.parse_optional_with_clause()?;
        let default_body = if !self.cur().nl_before && self.is_punct("{") {
            Some(self.parse_block()?)
        } else {
            None
        };
        let end = default_body
            .as_ref()
            .map(|b| b.span)
            .or_else(|| effects.as_ref().and_then(|es| es.last().map(|w| w.span)))
            .or_else(|| ret.as_ref().map(|t| t.span))
            .unwrap_or(end_paren);
        Ok(TraitMethodDecl {
            name,
            params,
            ret,
            effects,
            default_body,
            span: start.merge(end),
        })
    }

    fn parse_impl_method(&mut self) -> R<ImplMethodDecl> {
        let start = self.expect_kw("fn")?;
        let (name, _) = self.expect_member_name()?;
        self.expect_punct("(")?;
        let (self_param, self_ctx, _) = self.expect_ident_ctx()?;
        let _ = self.eat_punct(",");
        let params = self.parse_typed_params_ctx(")")?;
        self.expect_punct(")")?;
        let ret = if self.eat_punct("->") {
            Some(self.parse_type()?)
        } else {
            None
        };
        let effects = self.parse_optional_with_clause()?;
        let body = self.parse_block()?;
        let span = start.merge(body.span);
        Ok(ImplMethodDecl {
            name,
            self_param,
            self_ctx,
            params,
            ret,
            effects,
            body,
            span,
        })
    }

    pub(crate) fn parse_typed_params_ctx(
        &mut self,
        close: &str,
    ) -> R<Vec<(String, SyntaxContext, TypeExpr)>> {
        let mut params = Vec::new();
        while !self.is_punct(close) && !self.at_eof() {
            let (pname, pctx, _) = self.expect_ident_ctx()?;
            self.expect_punct(":")?;
            let pty = self.parse_type()?;
            params.push((pname, pctx, pty));
            if !self.eat_punct(",") {
                break;
            }
        }
        Ok(params)
    }

    pub(crate) fn parse_optional_with_clause(&mut self) -> R<Option<Vec<WithReq>>> {
        if !self.eat_kw("with") {
            return Ok(None);
        }
        if self.eat_punct("{") {
            self.expect_punct("}")?;
            return Ok(Some(Vec::new()));
        }
        let mut reqs = Vec::new();
        loop {
            let (path, ctx, start) = self.parse_ident_path_ctx()?;
            let (module, trait_name) = split_opt_module(path, start)?;
            let mut end = start;
            let mut type_args = Vec::new();
            if !self.cur().nl_before && self.eat_punct("<") {
                while !self.is_punct(">") && !self.at_eof() {
                    type_args.push(self.parse_type()?);
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                end = self.expect_punct(">")?;
            }
            if !self.cur().nl_before && self.is_punct("(") {
                return self.err("v0.3 では 'with Cap(alias)' の別名構文は廃止されました（'with Cap' と書き Cap::op(...) で呼び出してください）");
            }
            reqs.push(WithReq {
                module,
                trait_name,
                type_args,
                ctx,
                span: start.merge(end),
            });
            if !self.is_punct(",")
                || self.peek_tok(1) == &Tok::Punct(")")
                || (matches!(self.peek_tok(1), Tok::Ident(_))
                    && self.peek_tok(2) == &Tok::Punct(":"))
            {
                break;
            }
            self.bump();
        }
        Ok(Some(reqs))
    }
}
