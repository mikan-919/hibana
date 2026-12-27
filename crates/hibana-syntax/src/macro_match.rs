//! `Parser` 上でのマクロパターン照合・候補解決・トークン展開呼び出し。

use crate::ast::{Expr, MacroTarget, UseSelection};
use crate::doc::{MacroExpansionTrace, compute_macro_call_head_span};
use crate::lexer::{Tok, Token};
use crate::macro_check::check_and_compile_macro;
use crate::macro_eval::eval_macro_body_with_doc;
use crate::macro_pat::{
    Atom, BuiltinCat, FieldKinds, First, Firsts, MacroDef, MacroUseEntry, Op, Pattern, Seq,
    SynNode, SynValue, Term, fresh_expansion_mark, pattern_field_kinds,
};
use crate::parser::{MacroEnv, Parser, parse_body_tokens};
use hibana_span::{Error, R, Span};
use std::collections::HashMap;

enum Miss {
    Fail,
    Fatal(String),
}

type MatchRes<T> = Result<T, Miss>;
type Binds = Vec<(String, SynNode)>;

fn make_record(rule: Option<&str>, span: Span, fields: &[(String, bool)], binds: Binds) -> SynNode {
    let mut fs: Vec<(String, SynNode)> = fields
        .iter()
        .map(|(n, rep)| {
            (
                n.clone(),
                if *rep {
                    SynNode::List(Vec::new())
                } else {
                    SynNode::Null
                },
            )
        })
        .collect();
    for (n, v) in binds {
        if let Some(slot) = fs.iter_mut().find(|f| f.0 == n) {
            slot.1 = v;
        }
    }
    SynNode::Record {
        rule: rule.map(String::from),
        span,
        fields: fs,
    }
}

impl<'a> Parser<'a> {
    pub(crate) fn try_expand_decl_macro(&mut self) -> R<Option<Vec<Token>>> {
        let Some(env) = self.macro_env else {
            return Ok(None);
        };
        if self.in_macro_def {
            return Ok(None);
        }
        let site = self.cur().span;
        let Some((idx, rec, head_span, full_span, is_surface)) =
            self.find_matching_macro(|m| m.target == MacroTarget::Decl)?
        else {
            return Ok(None);
        };
        let m = &env.grammar.macros[idx];
        if m.body_tokens.is_none() {
            return Err(Error::new(format!("宣言マクロ {} に展開コードが無い", m.key)).at(site));
        }
        let (mut toks, branch_doc) = self.run_macro_to_tokens(m, rec, site)?;
        if is_surface {
            record_macro_trace(env, m, head_span, full_span, branch_doc);
        }
        for t in &mut toks {
            t.ctx.origin_mod = env.current_mod;
        }
        let eof = self.cur().clone();
        toks.push(Token {
            tok: Tok::Eof,
            ..eof
        });
        Ok(Some(toks))
    }

    pub(crate) fn try_expand_macro(&mut self, is_stmt_only: bool) -> R<Option<Expr>> {
        let Some(env) = self.macro_env else {
            return Ok(None);
        };
        if self.in_macro_def {
            return Ok(None);
        }
        let target = if is_stmt_only {
            MacroTarget::Stmt
        } else {
            MacroTarget::Expr
        };
        let site = self.cur().span;
        let Some((idx, rec, head_span, full_span, is_surface)) =
            self.find_matching_macro(|m| m.target == target)?
        else {
            return Ok(None);
        };
        let m = &env.grammar.macros[idx];
        if m.body_tokens.is_none() {
            return Err(Error::new(format!("マクロ {} に展開コードが無い", m.key)).at(site));
        }
        if env.depth >= 64 {
            return Err(Error::new(format!("マクロ {} の展開が深すぎる", m.key)).at(site));
        }
        let (mut toks, branch_doc) = self.run_macro_to_tokens(m, rec, site)?;
        if is_surface {
            record_macro_trace(env, m, head_span, full_span, branch_doc);
        }
        let eof_base = self.cur().clone();
        toks.push(Token {
            tok: Tok::Eof,
            ..eof_base
        });
        let sub_env = MacroEnv {
            grammar: env.grammar,
            sources: env.sources,
            depth: env.depth + 1,
            current_mod: env.current_mod,
            traces: env.traces,
        };
        let block = parse_body_tokens(&toks, Some(&sub_env), false, m.is_template)
            .map_err(|e| Error::new(format!("マクロ {} の展開: {}", m.key, e.msg)).at(site))?;
        let expr = match block {
            crate::ast::Block {
                stmts,
                tail: Some(tail),
                ..
            } if !is_stmt_only && stmts.is_empty() => *tail,
            other => {
                let sp = other.span;
                Expr {
                    kind: crate::ast::ExprKind::Block(other),
                    span: sp,
                }
            }
        };
        let expr = if m.is_template {
            crate::parser::quote::rewrite_template_returns(expr)
                .map_err(|e| Error::new(format!("マクロ {} の展開: {}", m.key, e.msg)).at(site))?
        } else {
            expr
        };
        Ok(Some(expr))
    }

    fn run_macro_to_tokens(
        &self,
        m: &MacroDef,
        rec: SynNode,
        site: Span,
    ) -> R<(Vec<Token>, Option<String>)> {
        let Some(env) = self.macro_env else {
            unreachable!()
        };
        let rule_field_kinds: HashMap<String, FieldKinds> = env
            .grammar
            .rules
            .iter()
            .map(|(k, r)| (k.clone(), pattern_field_kinds(&r.pat)))
            .collect();
        let block = check_and_compile_macro(m, &rule_field_kinds)?;
        let SynNode::Record { fields, .. } = rec else {
            unreachable!()
        };
        let vars: Vec<(String, SynValue)> = fields
            .into_iter()
            .map(|(n, node)| {
                (
                    n,
                    SynValue {
                        node,
                        toks: self.tokens.clone(),
                        doc: None,
                    },
                )
            })
            .collect();
        let mark = if m.is_template {
            u32::MAX
        } else {
            fresh_expansion_mark()
        };
        let (mut toks, branch_doc) =
            eval_macro_body_with_doc(&block, vars, m.module_id, mark, site).map_err(|e| {
                Error::new(format!("マクロ {} の展開: {}", m.key, e.msg)).at(e.span.unwrap_or(site))
            })?;
        if m.is_template {
            let fresh = fresh_expansion_mark();
            for t in &mut toks {
                if t.ctx.mark == u32::MAX && t.tok != Tok::Kw("return") {
                    t.ctx.mark = fresh;
                }
            }
        }
        Ok((toks, branch_doc))
    }

    #[allow(clippy::type_complexity)]
    fn find_matching_macro(
        &mut self,
        pred: impl Fn(&MacroDef) -> bool,
    ) -> R<Option<(usize, SynNode, Span, Span, bool)>> {
        let Some(env) = self.macro_env else {
            return Ok(None);
        };
        let g = env.grammar;
        if g.macros.is_empty() || self.at_eof() {
            return Ok(None);
        }
        let start = self.pos;
        let inv_mod = self.tokens[start].ctx.origin_mod;
        let uses = g
            .module_uses
            .get(&inv_mod)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut hits = Vec::new();
        for (idx, m) in g.macros.iter().enumerate() {
            if !pred(m) {
                continue;
            }
            if m.module_id != inv_mod && !macro_is_imported(m, uses) {
                continue;
            }
            self.pos = start;
            if !self.could_start(&m.first) {
                continue;
            }
            let mut binds = Vec::new();
            match self.match_pattern(&m.pat, &mut binds) {
                Ok(_) => hits.push((idx, m, binds, self.pos)),
                Err(Miss::Fail) => {}
                Err(Miss::Fatal(msg)) => {
                    return Err(Error::new(msg).at(self.cur().span));
                }
            }
        }
        self.pos = start;
        match hits.len() {
            0 => Ok(None),
            1 => {
                let (idx, m, binds, end) = hits.pop().unwrap();
                let is_surface = self.tokens[start].ctx.mark == 0;
                self.pos = end;
                let sp = self.span_from(start);
                let rec = make_record(Some(&m.key), sp, &m.fields, binds);
                let head_sp = compute_macro_call_head_span(&self.tokens, start, end, &rec);
                Ok(Some((idx, rec, head_sp, sp, is_surface)))
            }
            _ => {
                let mut names: Vec<&str> = hits.iter().map(|h| h.1.key.as_str()).collect();
                names.sort_unstable();
                Err(
                    Error::new(format!("Ambiguous macro match（{}）", names.join(", ")))
                        .at(self.tokens[start].span),
                )
            }
        }
    }

    fn could_start(&self, (firsts, nullable): &Firsts) -> bool {
        let t = &self.cur().tok;
        *nullable
            || firsts.iter().any(|f| match f {
                First::Lit(s) => t.text() == Some(s.as_str()),
                First::Class(b) => matches!(
                    (b, t),
                    (BuiltinCat::Ident, Tok::Ident(_))
                        | (BuiltinCat::Int, Tok::Int(_))
                        | (BuiltinCat::Float, Tok::Float(_))
                        | (BuiltinCat::Str, Tok::Str(_))
                        | (BuiltinCat::Template, Tok::Template { .. })
                ),
                First::ExprOrStmt | First::Any => true,
            })
    }

    fn match_pattern(&mut self, p: &Pattern, binds: &mut Binds) -> MatchRes<SynNode> {
        let save = self.pos;
        for seq in &p.0 {
            let mut sb = Vec::new();
            match self.match_seq(seq, &mut sb) {
                Ok(v) => {
                    binds.extend(sb);
                    return Ok(v);
                }
                Err(Miss::Fail) => self.pos = save,
                Err(e) => return Err(e),
            }
        }
        Err(Miss::Fail)
    }

    fn match_seq(&mut self, seq: &Seq, binds: &mut Binds) -> MatchRes<SynNode> {
        let mut vals = Vec::new();
        for t in &seq.0 {
            if t.adjacent && self.cur().gap_before {
                return Err(Miss::Fail);
            }
            let start = self.pos;
            let v = match &t.name {
                Some(name) => {
                    let mut inner = Vec::new();
                    let v = self.match_term(t, &mut inner)?;
                    let v = if inner.is_empty() {
                        v
                    } else {
                        SynNode::Record {
                            rule: None,
                            span: self.span_from(start),
                            fields: inner,
                        }
                    };
                    let wrapped = SynNode::At(start..self.pos, Box::new(v));
                    binds.push((name.clone(), wrapped.clone()));
                    wrapped
                }
                None => self.match_term(t, binds)?,
            };
            vals.push(v);
        }
        Ok(if vals.len() == 1 {
            vals.pop().unwrap()
        } else {
            SynNode::List(vals)
        })
    }

    fn push_rep_binds(lists: &mut Vec<(String, Vec<SynNode>)>, ib: Binds) {
        for (n, v) in ib {
            if let Some(slot) = lists.iter_mut().find(|l| l.0 == n) {
                slot.1.push(v);
            } else {
                lists.push((n, vec![v]));
            }
        }
    }

    fn match_rep_item(
        &mut self,
        a: &Atom,
        items: &mut Vec<SynNode>,
        lists: &mut Vec<(String, Vec<SynNode>)>,
    ) -> MatchRes<()> {
        let save = self.pos;
        let mut ib = Vec::new();
        let v = self.match_atom(a, &mut ib)?;
        items.push(SynNode::At(save..self.pos, Box::new(v)));
        Self::push_rep_binds(lists, ib);
        Ok(())
    }

    fn match_term(&mut self, t: &Term, binds: &mut Binds) -> MatchRes<SynNode> {
        let mut items = Vec::new();
        let mut lists = Vec::new();
        match &t.op {
            Op::One => return self.match_atom(&t.atom, binds),
            Op::Opt => {
                let save = self.pos;
                let mut ob = Vec::new();
                return match self.match_atom(&t.atom, &mut ob) {
                    Ok(v) => {
                        binds.extend(ob);
                        Ok(v)
                    }
                    Err(Miss::Fail) => {
                        self.pos = save;
                        Ok(SynNode::Null)
                    }
                    Err(e) => Err(e),
                };
            }
            Op::Many | Op::Many1 => loop {
                let save = self.pos;
                match self.match_rep_item(&t.atom, &mut items, &mut lists) {
                    Ok(()) if self.pos == save => {
                        items.pop();
                        break;
                    }
                    Ok(()) => {}
                    Err(Miss::Fail) => {
                        self.pos = save;
                        break;
                    }
                    Err(e) => return Err(e),
                }
            },
            Op::Sep(sep) => {
                let save = self.pos;
                match self.match_rep_item(&t.atom, &mut items, &mut lists) {
                    Ok(()) => loop {
                        let sep_save = self.pos;
                        if let Err(e) = self.match_atom(sep, &mut Vec::new()) {
                            if matches!(e, Miss::Fatal(_)) {
                                return Err(e);
                            }
                            self.pos = sep_save;
                            break;
                        }
                        match self.match_rep_item(&t.atom, &mut items, &mut lists) {
                            Ok(()) => {}
                            Err(Miss::Fail) => {
                                return Err(Miss::Fatal("区切りの後に要素が無い".into()));
                            }
                            Err(e) => return Err(e),
                        }
                    },
                    Err(Miss::Fail) => self.pos = save,
                    Err(e) => return Err(e),
                }
            }
        }
        if matches!(t.op, Op::Many1) && items.is_empty() {
            return Err(Miss::Fail);
        }
        binds.extend(lists.into_iter().map(|(n, v)| (n, SynNode::List(v))));
        Ok(SynNode::List(items))
    }

    fn match_atom(&mut self, a: &Atom, binds: &mut Binds) -> MatchRes<SynNode> {
        let start = self.pos;
        match a {
            Atom::Lit(segs) => {
                for (k, seg) in segs.iter().enumerate() {
                    let Some(tok) = self.tokens.get(self.pos + k) else {
                        return Err(Miss::Fail);
                    };
                    if k > 0 && tok.gap_before {
                        return Err(Miss::Fail);
                    }
                    if tok.tok.text() != Some(seg.as_str()) {
                        return Err(Miss::Fail);
                    }
                }
                self.pos += segs.len();
                Ok(SynNode::Token(segs.join(""), self.span_from(start)))
            }
            Atom::Builtin(cat) => self.match_builtin(*cat),
            Atom::Rule(rref, _) => {
                let key = rref.display_name();
                let Some(env) = self.macro_env else {
                    return Err(Miss::Fail);
                };
                let rule = &env.grammar.rules[&key];
                let mut rb = Vec::new();
                self.match_pattern(&rule.pat, &mut rb)?;
                Ok(make_record(
                    Some(&key),
                    self.span_from(start),
                    &rule.fields,
                    rb,
                ))
            }
            Atom::Group(p) => self.match_pattern(p, binds),
            Atom::Text(stops) => self.match_text(stops),
        }
    }

    fn match_builtin(&mut self, cat: BuiltinCat) -> MatchRes<SynNode> {
        let t = self.cur().clone();
        match (cat, &t.tok) {
            (BuiltinCat::Ident, Tok::Ident(s)) => {
                self.bump();
                Ok(SynNode::Ident(s.clone(), t.span))
            }
            (BuiltinCat::Int, Tok::Int(n)) => {
                let v = i64::try_from(*n).map_err(|_| Miss::Fail)?;
                self.bump();
                Ok(SynNode::Int(v))
            }
            (BuiltinCat::Float, Tok::Float(x)) => {
                self.bump();
                Ok(SynNode::Float(*x))
            }
            (BuiltinCat::Str, Tok::Str(s)) => {
                self.bump();
                Ok(SynNode::Str(s.clone()))
            }
            (BuiltinCat::Template, Tok::Template { raw, .. }) => {
                self.bump();
                Ok(SynNode::Str(raw.clone()))
            }
            (BuiltinCat::Atom, _) => {
                // `</tag>` や `</>` の先頭 `<` `/` は一次式・マクロ呼び出しになりえないため即座に不一致とする。
                if self.cur().tok == Tok::Punct("<")
                    && self
                        .tokens
                        .get(self.pos + 1)
                        .is_some_and(|n| n.tok == Tok::Punct("/") && !n.gap_before)
                {
                    return Err(Miss::Fail);
                }
                let saved = self.allow_struct_lit;
                self.allow_struct_lit = true;
                let res = self
                    .parse_postfix()
                    .map(SynNode::Expr)
                    .map_err(|_| Miss::Fail);
                self.allow_struct_lit = saved;
                res
            }
            (BuiltinCat::Expr, _) => {
                let saved = self.allow_struct_lit;
                self.allow_struct_lit = true;
                let res = self.parse_expr().map(SynNode::Expr).map_err(|_| Miss::Fail);
                self.allow_struct_lit = saved;
                res
            }
            (BuiltinCat::Stmt, _) => self.parse_stmt().map(SynNode::Stmt).map_err(|_| Miss::Fail),
            (BuiltinCat::Type, _) => self.parse_type().map(SynNode::Type).map_err(|_| Miss::Fail),
            (BuiltinCat::Block, Tok::Punct("{")) => self
                .parse_block()
                .map(SynNode::Block)
                .map_err(|_| Miss::Fail),
            _ => Err(Miss::Fail),
        }
    }

    fn match_text(&mut self, stops: &[Vec<String>]) -> MatchRes<SynNode> {
        let start = self.pos;
        while !self.at_eof() {
            let hits_stop = stops.iter().any(|segs| {
                !segs.is_empty()
                    && segs.iter().enumerate().all(|(k, seg)| {
                        self.tokens.get(self.pos + k).is_some_and(|tok| {
                            (k == 0 || !tok.gap_before) && tok.tok.text() == Some(seg.as_str())
                        })
                    })
            });
            if hits_stop {
                break;
            }
            self.pos += 1;
        }
        if self.pos == start {
            return Err(Miss::Fail);
        }
        let start_tok = &self.tokens[start];
        let end_tok = &self.tokens[self.pos];
        let text = if let Some(src) = self.source_text(start_tok.span.source)
            && start_tok.span.source == end_tok.span.source
            && (end_tok.span.start.offset as usize) <= src.len()
        {
            let raw =
                &src[start_tok.span.start.offset as usize..end_tok.span.start.offset as usize];
            let trimmed = raw.trim_end();
            if raw[trimmed.len()..].contains('\n') {
                trimmed.to_string()
            } else {
                raw.to_string()
            }
        } else {
            tokens_to_surface_text(&self.tokens[start..self.pos])
        };
        Ok(SynNode::Text(text, self.span_from(start)))
    }
}

fn record_macro_trace(
    env: &MacroEnv<'_>,
    m: &MacroDef,
    head_span: Span,
    full_span: Span,
    branch_doc: Option<String>,
) {
    let Some(cell) = env.traces else {
        return;
    };
    if head_span.start.line == 0 {
        return;
    }
    let trace = MacroExpansionTrace {
        call_head_span: head_span,
        call_full_span: full_span,
        def_span: m.name_span,
        def_module_id: m.module_id,
        macro_name: m.local_name.clone(),
        signature: m.signature.clone(),
        outer_doc: m.doc.clone(),
        branch_doc,
    };
    let mut list = cell.borrow_mut();
    if let Some(existing) = list.iter_mut().find(|t| t.call_head_span == head_span) {
        *existing = trace;
    } else {
        list.push(trace);
    }
}

fn macro_is_imported(m: &MacroDef, uses: &[MacroUseEntry]) -> bool {
    uses.iter().any(|u| {
        u.is_explicit
            && u.target_mod == m.module_id
            && match &u.selection {
                None | Some(UseSelection::All) => true,
                Some(UseSelection::Names(ns)) => ns.iter().any(|(n, _)| n == &m.local_name),
            }
    })
}

pub(crate) fn tokens_to_surface_text(toks: &[Token]) -> String {
    let mut out = String::new();
    for t in toks {
        if t.gap_before && !out.is_empty() {
            out.push(' ');
        }
        match &t.tok {
            Tok::Ident(s) => out.push_str(s),
            Tok::Kw(k) => out.push_str(k),
            Tok::Punct(p) => out.push_str(p),
            Tok::Str(s) => {
                out.push('\'');
                for ch in s.chars() {
                    match ch {
                        '\\' => out.push_str("\\\\"),
                        '\'' => out.push_str("\\'"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        '\0' => out.push_str("\\0"),
                        c => out.push(c),
                    }
                }
                out.push('\'');
            }
            Tok::Int(n) => out.push_str(&n.to_string()),
            Tok::Float(x) => out.push_str(&x.to_string()),
            Tok::Raw(c) => out.push(*c),
            Tok::Template { raw, .. } => out.push_str(&format!("`{raw}`")),
            Tok::Eof => {}
        }
    }
    out
}
