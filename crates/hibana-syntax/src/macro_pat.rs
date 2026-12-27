//! `syntax` / `macro` パターン構文の解析・規則参照解決・左再帰検証・文法テーブル。

use crate::ast::{Block, Expr, MacroTarget, Stmt, TypeExpr, UseSelection};
use crate::lexer::{SyntaxContext, Tok, Token, lex};
use crate::macro_check::check_and_compile_macro;
use crate::parser::Parser;
use hibana_span::{Error, R, Span};
use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

static EXPANSION_MARK: AtomicU32 = AtomicU32::new(1);

pub fn fresh_expansion_mark() -> u32 {
    EXPANSION_MARK.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone)]
pub enum SynNode {
    Token(String, Span),
    Ident(String, Span),
    Int(i64),
    Float(f64),
    Str(String),
    Text(String, Span),
    Expr(Expr),
    Block(Block),
    Stmt(Stmt),
    Type(TypeExpr),
    Record {
        rule: Option<String>,
        span: Span,
        fields: Vec<(String, SynNode)>,
    },
    List(Vec<SynNode>),
    Null,
    Raw,
    At(Range<usize>, Box<SynNode>),
}

impl SynNode {
    pub fn strip(&self) -> &SynNode {
        match self {
            SynNode::At(_, inner) => inner.strip(),
            n => n,
        }
    }

    pub fn get(&self, field: &str) -> Option<&SynNode> {
        match self.strip() {
            SynNode::Record { fields, .. } => {
                fields.iter().find(|(n, _)| n == field).map(|(_, v)| v)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SynValue {
    pub node: SynNode,
    pub toks: Rc<Vec<Token>>,
    pub doc: Option<String>,
}

impl SynValue {
    pub fn child(&self, node: SynNode) -> SynValue {
        SynValue {
            node,
            toks: self.toks.clone(),
            doc: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinCat {
    Ident,
    Int,
    Float,
    Str,
    Template,
    Atom,
    Expr,
    Block,
    Stmt,
    Type,
}

pub(crate) fn builtin_cat(name: &str) -> Option<BuiltinCat> {
    Some(match name {
        "Ident" => BuiltinCat::Ident,
        "Int" => BuiltinCat::Int,
        "Float" => BuiltinCat::Float,
        "String" => BuiltinCat::Str,
        "Template" => BuiltinCat::Template,
        "Atom" => BuiltinCat::Atom,
        "Expr" => BuiltinCat::Expr,
        "Block" => BuiltinCat::Block,
        "Stmt" => BuiltinCat::Stmt,
        "Type" => BuiltinCat::Type,
        _ => return None,
    })
}

#[derive(Debug, Clone)]
pub struct Pattern(pub Vec<Seq>);

#[derive(Debug, Clone)]
pub struct Seq(pub Vec<Term>);

#[derive(Debug, Clone)]
pub struct Term {
    pub adjacent: bool,
    pub name: Option<String>,
    pub atom: Atom,
    pub op: Op,
}

#[derive(Debug, Clone)]
pub enum Op {
    One,
    Opt,
    Many,
    Many1,
    Sep(Box<Atom>),
}

#[derive(Debug, Clone)]
pub enum RuleRef {
    Unqualified(String),
    Qualified { module: String, name: String },
    Resolved(String),
}

impl RuleRef {
    pub(crate) fn display_name(&self) -> String {
        match self {
            RuleRef::Unqualified(n) | RuleRef::Resolved(n) => n.clone(),
            RuleRef::Qualified { module, name } => format!("{module}::{name}"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Atom {
    Lit(Vec<String>),
    Builtin(BuiltinCat),
    Rule(RuleRef, Span),
    Group(Pattern),
    Text(Vec<Vec<String>>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum First {
    Lit(String),
    Class(BuiltinCat),
    ExprOrStmt,
    Any,
}

pub(crate) type Firsts = (Vec<First>, bool);
pub type FieldKinds = Vec<(String, String)>;

#[derive(Debug, Clone)]
pub struct SyntaxRuleDef {
    pub key: String,
    pub module_id: u32,
    pub local_name: String,
    pub pat: Pattern,
    pub fields: Vec<(String, bool)>,
    pub span: Span,
    pub name_span: Span,
    pub signature: String,
    pub doc: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MacroUseEntry {
    pub target_mod: u32,
    pub target_prefix: String,
    pub selection: Option<UseSelection>,
    pub is_explicit: bool,
}

pub struct MacroDef {
    pub key: String,
    pub module_id: u32,
    pub module_prefix: String,
    pub local_name: String,
    pub pat: Pattern,
    pub fields: Vec<(String, bool)>,
    pub target: MacroTarget,
    pub body_tokens: Option<Vec<Token>>,
    pub is_template: bool,
    pub compiled: OnceCell<Block>,
    pub(crate) first: Firsts,
    pub span: Span,
    pub name_span: Span,
    pub signature: String,
    pub doc: Option<String>,
    pub source_text: Option<String>,
}

#[derive(Default)]
pub struct MacroGrammar {
    pub rules: HashMap<String, SyntaxRuleDef>,
    pub macros: Vec<MacroDef>,
    pub module_prefixes: HashMap<u32, String>,
    pub module_uses: HashMap<u32, Vec<MacroUseEntry>>,
}

pub(crate) fn parse_pattern_from(p: &mut Parser<'_>) -> R<Pattern> {
    let _ = p.eat_punct("|");
    let mut branches = vec![parse_seq(p)?];
    while p.eat_punct("|") {
        branches.push(parse_seq(p)?);
    }
    Ok(Pattern(branches))
}

fn parse_seq(p: &mut Parser<'_>) -> R<Seq> {
    let mut terms = Vec::new();
    while matches!(
        p.cur().tok,
        Tok::Punct("~" | "(") | Tok::Ident(_) | Tok::Str(_)
    ) {
        terms.push(parse_term(p)?);
    }
    if terms.is_empty() {
        return p.err("パターンの項が必要です");
    }
    Ok(Seq(terms))
}

fn parse_term(p: &mut Parser<'_>) -> R<Term> {
    let adjacent = p.eat_punct("~");
    let mut name = None;
    if matches!(p.peek_tok(0), Tok::Ident(_)) && p.peek_tok(1) == &Tok::Punct(":") {
        let (n, _) = p.expect_ident()?;
        p.expect_punct(":")?;
        name = Some(n);
    }
    let atom = parse_atom(p)?;
    let op = if p.eat_punct("*") {
        Op::Many
    } else if p.eat_punct("+") {
        Op::Many1
    } else if p.eat_punct("?") {
        Op::Opt
    } else if p.eat_punct("%") {
        Op::Sep(Box::new(parse_atom(p)?))
    } else {
        Op::One
    };
    Ok(Term {
        adjacent,
        name,
        atom,
        op,
    })
}

fn parse_atom(p: &mut Parser<'_>) -> R<Atom> {
    match p.cur().tok.clone() {
        Tok::Str(s) => {
            let sp = p.bump().span;
            let ts =
                lex(&s).map_err(|_| Error::new(format!("リテラル {s:?} が不正です")).at(sp))?;
            let non_eof = &ts[..ts.len().saturating_sub(1)];
            if non_eof.is_empty() || non_eof.iter().skip(1).any(|t| t.gap_before) {
                return Err(Error::new(format!("リテラル {s:?} は1個のトークンでない")).at(sp));
            }
            let mut segs = Vec::with_capacity(non_eof.len());
            for tok in non_eof {
                let Some(txt) = tok.tok.text() else {
                    return Err(Error::new(format!("リテラル {s:?} は1個のトークンでない")).at(sp));
                };
                segs.push(txt.to_string());
            }
            Ok(Atom::Lit(segs))
        }
        Tok::Ident(n) => {
            let sp = p.bump().span;
            if !p.cur().nl_before && (p.eat_punct("::") || p.eat_punct(".")) {
                let (member, msp) = p.expect_ident()?;
                return Ok(Atom::Rule(
                    RuleRef::Qualified {
                        module: n,
                        name: member,
                    },
                    sp.merge(msp),
                ));
            }
            if n == "Text" {
                Ok(Atom::Text(Vec::new()))
            } else if let Some(b) = builtin_cat(&n) {
                Ok(Atom::Builtin(b))
            } else {
                Ok(Atom::Rule(RuleRef::Unqualified(n), sp))
            }
        }
        Tok::Punct("(") => {
            p.bump();
            let inner = parse_pattern_from(p)?;
            p.expect_punct(")")?;
            Ok(Atom::Group(inner))
        }
        _ => p.err("パターンの項が必要です"),
    }
}

pub fn parse_pattern_tokens(tokens: &[Token]) -> R<Pattern> {
    let mut toks = tokens.to_vec();
    let eof_span = toks.last().map(|t| t.span).unwrap_or_default();
    toks.push(Token {
        tok: Tok::Eof,
        span: eof_span,
        gap_before: false,
        nl_before: false,
        ctx: SyntaxContext::default(),
    });
    let mut p = Parser::new(toks, None);
    let pat = parse_pattern_from(&mut p)?;
    if !p.at_eof() {
        return Err(Error::new("パターンに余分なトークンがあります").at(p.cur().span));
    }
    Ok(pat)
}

pub fn pattern_fields(p: &Pattern, err_span: Span) -> R<Vec<(String, bool)>> {
    let mut all: Vec<(String, bool)> = Vec::new();
    for seq in &p.0 {
        let mut seen: Vec<(String, bool)> = Vec::new();
        for t in &seq.0 {
            let fs = match (&t.name, &t.atom) {
                (Some(n), _) => vec![(n.clone(), !matches!(t.op, Op::One | Op::Opt))],
                (None, Atom::Group(inner)) => {
                    let rep = !matches!(t.op, Op::One | Op::Opt);
                    pattern_fields(inner, err_span)?
                        .into_iter()
                        .map(|(n, r)| (n, r || rep))
                        .collect()
                }
                _ => Vec::new(),
            };
            for f in fs {
                if seen.iter().any(|s| s.0 == f.0) {
                    return Err(Error::new(format!("束縛名 {} が重複している", f.0)).at(err_span));
                }
                seen.push(f);
            }
        }
        for f in seen {
            if let Some(existing) = all.iter_mut().find(|a| a.0 == f.0) {
                existing.1 |= f.1;
            } else {
                all.push(f);
            }
        }
    }
    Ok(all)
}

pub fn pattern_field_kinds(p: &Pattern) -> FieldKinds {
    let mut out: FieldKinds = Vec::new();
    for t in p.0.iter().flat_map(|s| &s.0) {
        let rep = !matches!(t.op, Op::One | Op::Opt);
        let wrap = |k: String| {
            if rep && !k.is_empty() {
                format!("[{k}]")
            } else if rep {
                String::new()
            } else {
                k
            }
        };
        let fs = match (&t.name, &t.atom) {
            (Some(n), a) => vec![(n.clone(), wrap(atom_kind(a)))],
            (None, Atom::Group(inner)) => pattern_field_kinds(inner)
                .into_iter()
                .map(|(n, k)| (n, wrap(k)))
                .collect(),
            _ => Vec::new(),
        };
        for (n, k) in fs {
            match out.iter_mut().find(|f| f.0 == n) {
                Some(f) if f.1 != k => f.1 = String::new(),
                Some(_) => {}
                None => out.push((n, k)),
            }
        }
    }
    out
}

fn atom_kind(a: &Atom) -> String {
    match a {
        Atom::Lit(_) => "Token".into(),
        Atom::Builtin(b) => format!("{b:?}"),
        Atom::Rule(r, _) => r.display_name(),
        Atom::Text(_) => "Text".into(),
        Atom::Group(p) => match p.0.as_slice() {
            [s] if s.0.len() == 1 && s.0[0].name.is_none() && pattern_field_kinds(p).is_empty() => {
                let t = &s.0[0];
                let k = atom_kind(&t.atom);
                if matches!(t.op, Op::One | Op::Opt) || k.is_empty() {
                    k
                } else {
                    format!("[{k}]")
                }
            }
            _ => String::new(),
        },
    }
}

pub fn rewrite_template_body_tokens(
    raw: &[Token],
    fields: &[(String, bool)],
    key: &str,
    span: Span,
) -> R<Option<Vec<Token>>> {
    let is_do = |i: usize| match raw.get(i..i + 5) {
        Some([x, dot, m, open, close]) => {
            matches!(&x.tok, Tok::Ident(c) if fields.iter().any(|f| f.0 == *c))
                && dot.tok == Tok::Punct(".")
                && matches!(&m.tok, Tok::Ident(s) if s == "do")
                && open.tok == Tok::Punct("(")
                && close.tok == Tok::Punct(")")
        }
        _ => false,
    };
    if raw.is_empty() || !(0..raw.len()).any(is_do) {
        return Ok(None);
    }
    if raw.iter().any(|t| t.tok == Tok::Kw("quote")) {
        return Err(Error::new(format!(
            "マクロ {key}: quote と .do() は同じマクロで混ぜられません"
        ))
        .at(span));
    }
    let mk = |base: &Token, tok: Tok| Token {
        tok,
        ..base.clone()
    };
    let first = &raw[0];
    let last = &raw[raw.len() - 1];
    let mut out = vec![
        mk(first, Tok::Kw("quote")),
        mk(first, Tok::Punct("{")),
        mk(first, Tok::Punct("{")),
    ];
    let mut i = 0usize;
    while i < raw.len() {
        if is_do(i) {
            out.push(mk(&raw[i], Tok::Punct("$")));
            out.push(Token {
                gap_before: false,
                nl_before: false,
                ..raw[i].clone()
            });
            i += 5;
        } else if raw[i].tok == Tok::Kw("return") {
            let mut ret_tok = raw[i].clone();
            ret_tok.ctx.mark = u32::MAX;
            out.push(ret_tok);
            i += 1;
        } else {
            out.push(raw[i].clone());
            i += 1;
        }
    }
    out.push(mk(last, Tok::Punct("}")));
    out.push(mk(last, Tok::Punct("}")));
    Ok(Some(out))
}

pub fn rule_key(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}::{name}")
    }
}

impl MacroGrammar {
    pub fn add_syntax(
        &mut self,
        module_id: u32,
        module_prefix: &str,
        name: &str,
        pattern_tokens: &[Token],
        span: Span,
    ) -> R<()> {
        let key = rule_key(module_prefix, name);
        if builtin_cat(name).is_some() || name == "Text" || self.rules.contains_key(&key) {
            return Err(Error::new(format!("規則 {key} が重複している")).at(span));
        }
        let pat = parse_pattern_tokens(pattern_tokens)?;
        let fields = pattern_fields(&pat, span).map_err(|e| {
            Error::new(format!("規則 {name}: {}", e.msg)).at(e.span.unwrap_or(span))
        })?;
        self.rules.insert(
            key.clone(),
            SyntaxRuleDef {
                key,
                module_id,
                local_name: name.to_string(),
                pat,
                fields,
                span,
                name_span: span,
                signature: crate::doc::format_syntax_signature(name, pattern_tokens),
                doc: None,
            },
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_macro(
        &mut self,
        module_id: u32,
        module_prefix: &str,
        name: &str,
        pattern_tokens: &[Token],
        target: MacroTarget,
        body_tokens: &[Token],
        span: Span,
    ) -> R<()> {
        let key = rule_key(module_prefix, name);
        if self.macros.iter().any(|m| m.key == key) {
            return Err(Error::new(format!("マクロ {key} が重複している")).at(span));
        }
        let pat = parse_pattern_tokens(pattern_tokens)?;
        let fields = pattern_fields(&pat, span).map_err(|e| {
            Error::new(format!("マクロ {key}: {}", e.msg)).at(e.span.unwrap_or(span))
        })?;
        let template = rewrite_template_body_tokens(body_tokens, &fields, &key, span)?;
        let is_template = template.is_some();
        let body = if body_tokens.is_empty() {
            None
        } else {
            Some(template.unwrap_or_else(|| body_tokens.to_vec()))
        };
        self.macros.push(MacroDef {
            key,
            module_id,
            module_prefix: module_prefix.to_string(),
            local_name: name.to_string(),
            pat,
            fields,
            target,
            body_tokens: body,
            is_template,
            compiled: OnceCell::new(),
            first: (Vec::new(), true),
            span,
            name_span: span,
            signature: crate::doc::format_macro_signature(name, pattern_tokens, target),
            doc: None,
            source_text: None,
        });
        Ok(())
    }

    /// モジュールの元ソース文字列を紐付け、`syntax` / `macro` 宣言の識別子スパンと `///` docstring を抽出する。
    pub fn attach_module_source(&mut self, module_id: u32, src: &str) {
        if src.is_empty() {
            return;
        }
        for r in self.rules.values_mut() {
            if r.module_id == module_id {
                r.name_span = crate::doc::find_ident_span_in_source(src, r.span, &r.local_name);
                r.doc = crate::doc::extract_leading_doc_comment(src, r.span.start.offset);
            }
        }
        for m in &mut self.macros {
            if m.module_id == module_id {
                m.name_span = crate::doc::find_ident_span_in_source(src, m.span, &m.local_name);
                m.doc = crate::doc::extract_leading_doc_comment(src, m.span.start.offset);
                m.source_text = Some(src.to_string());
            }
        }
    }

    /// 登録済みの全 `syntax` / `macro` 宣言の IDE 用メタデータを返す。
    pub fn export_doc_defs(&self) -> Vec<crate::doc::MacroDocDef> {
        let mut out = Vec::with_capacity(self.rules.len() + self.macros.len());
        for r in self.rules.values() {
            out.push(crate::doc::MacroDocDef {
                module_id: r.module_id,
                is_syntax: true,
                name: r.local_name.clone(),
                name_span: r.name_span,
                full_span: r.span,
                signature: r.signature.clone(),
                doc: r.doc.clone(),
            });
        }
        for m in &self.macros {
            out.push(crate::doc::MacroDocDef {
                module_id: m.module_id,
                is_syntax: false,
                name: m.local_name.clone(),
                name_span: m.name_span,
                full_span: m.span,
                signature: m.signature.clone(),
                doc: m.doc.clone(),
            });
        }
        out.sort_by_key(|d| (d.full_span.source.0, d.full_span.start.offset));
        out
    }

    pub fn validate_all(&mut self) -> R<()> {
        let known_rules: HashMap<String, (u32, String)> = self
            .rules
            .iter()
            .map(|(k, r)| (k.clone(), (r.module_id, r.local_name.clone())))
            .collect();
        let rule_keys: Vec<String> = self.rules.keys().cloned().collect();
        for rk in &rule_keys {
            let mod_id = self.rules[rk].module_id;
            let mut pat = self.rules[rk].pat.clone();
            self.resolve_pattern_refs(&mut pat, mod_id, &known_rules)?;
            self.rules.get_mut(rk).unwrap().pat = pat;
        }
        for i in 0..self.macros.len() {
            let mod_id = self.macros[i].module_id;
            let mut pat = self.macros[i].pat.clone();
            self.resolve_pattern_refs(&mut pat, mod_id, &known_rules)?;
            self.macros[i].pat = pat;
        }
        for rk in &rule_keys {
            self.first_pat(&self.rules[rk].pat, &mut vec![rk.clone()])?;
        }
        for rk in &rule_keys {
            let mut pat = self.rules[rk].pat.clone();
            self.resolve_text_stops(&mut pat, &[])?;
            self.rules.get_mut(rk).unwrap().pat = pat;
        }
        for i in 0..self.macros.len() {
            let mut pat = self.macros[i].pat.clone();
            self.resolve_text_stops(&mut pat, &[])?;
            let first = self.first_pat(&pat, &mut Vec::new())?;
            if first.0.contains(&First::ExprOrStmt) {
                return Err(Error::new(format!(
                    "マクロ {} が Atom・Expr・Stmt で始まる（左再帰になる）",
                    self.macros[i].key
                ))
                .at(self.macros[i].span));
            }
            self.macros[i].pat = pat;
            self.macros[i].first = first;
        }
        let rule_field_kinds: HashMap<String, FieldKinds> = self
            .rules
            .iter()
            .map(|(k, r)| (k.clone(), pattern_field_kinds(&r.pat)))
            .collect();
        for m in &self.macros {
            if m.body_tokens.is_some() {
                check_and_compile_macro(m, &rule_field_kinds)?;
            }
        }
        Ok(())
    }

    fn resolve_pattern_refs(
        &self,
        p: &mut Pattern,
        mod_id: u32,
        known_rules: &HashMap<String, (u32, String)>,
    ) -> R<()> {
        for t in p.0.iter_mut().flat_map(|s| &mut s.0) {
            let sep = match &mut t.op {
                Op::Sep(a) => Some(&mut **a),
                _ => None,
            };
            for a in std::iter::once(&mut t.atom).chain(sep) {
                match a {
                    Atom::Rule(rref, sp) => {
                        let resolved = self.resolve_one_rule(rref, mod_id, *sp, known_rules)?;
                        *rref = RuleRef::Resolved(resolved);
                    }
                    Atom::Group(inner) => self.resolve_pattern_refs(inner, mod_id, known_rules)?,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn resolve_one_rule(
        &self,
        rref: &RuleRef,
        mod_id: u32,
        span: Span,
        known_rules: &HashMap<String, (u32, String)>,
    ) -> R<String> {
        let uses = self
            .module_uses
            .get(&mod_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        match rref {
            RuleRef::Resolved(k) => Ok(k.clone()),
            RuleRef::Qualified { module, name } => {
                let target_key = rule_key(module, name);
                let has_qual_import = uses
                    .iter()
                    .any(|u| u.is_explicit && u.target_prefix == *module && u.selection.is_none());
                if has_qual_import && known_rules.contains_key(&target_key) {
                    Ok(target_key)
                } else {
                    Err(Error::new(format!("未定義の規則 {module}::{name}")).at(span))
                }
            }
            RuleRef::Unqualified(name) => {
                let cur_prefix = self
                    .module_prefixes
                    .get(&mod_id)
                    .map(String::as_str)
                    .unwrap_or("");
                let local_key = rule_key(cur_prefix, name);
                if known_rules.contains_key(&local_key) {
                    return Ok(local_key);
                }
                let mut candidates = Vec::new();
                for u in uses {
                    if !u.is_explicit {
                        continue;
                    }
                    let imported = match &u.selection {
                        Some(UseSelection::All) => true,
                        Some(UseSelection::Names(ns)) => ns.iter().any(|(n, _)| n == name),
                        None => false,
                    };
                    if imported {
                        let k = rule_key(&u.target_prefix, name);
                        if known_rules.contains_key(&k) {
                            candidates.push(k);
                        }
                    }
                }
                candidates.sort_unstable();
                candidates.dedup();
                match candidates.len() {
                    0 => Err(Error::new(format!("未定義の規則 {name}")).at(span)),
                    1 => Ok(candidates.pop().unwrap()),
                    _ => Err(Error::new(format!(
                        "規則 {name} の参照が曖昧（{}）",
                        candidates.join(", ")
                    ))
                    .at(span)),
                }
            }
        }
    }

    fn first_pat(&self, p: &Pattern, stack: &mut Vec<String>) -> R<Firsts> {
        let mut acc = Vec::new();
        let mut nullable = false;
        for s in &p.0 {
            let (f, n) = self.first_seq(&s.0, stack)?;
            acc.extend(f);
            nullable |= n;
        }
        Ok((acc, nullable))
    }

    fn first_seq(&self, terms: &[Term], stack: &mut Vec<String>) -> R<Firsts> {
        let mut acc = Vec::new();
        for t in terms {
            let (f, n) = self.first_term(t, stack)?;
            acc.extend(f);
            if !n {
                return Ok((acc, false));
            }
        }
        Ok((acc, true))
    }

    fn first_term(&self, t: &Term, stack: &mut Vec<String>) -> R<Firsts> {
        let (f, n) = match &t.atom {
            Atom::Lit(segs) => (vec![First::Lit(segs[0].clone())], false),
            Atom::Text(_) => (vec![First::Any], false),
            Atom::Builtin(b) => (
                vec![match b {
                    BuiltinCat::Atom | BuiltinCat::Expr | BuiltinCat::Stmt => First::ExprOrStmt,
                    BuiltinCat::Block => First::Lit("{".into()),
                    BuiltinCat::Type => First::Class(BuiltinCat::Ident),
                    other => First::Class(*other),
                }],
                false,
            ),
            Atom::Group(p) => self.first_pat(p, stack)?,
            Atom::Rule(rref, sp) => {
                let key = rref.display_name();
                if stack.contains(&key) {
                    return Err(Error::new(format!("規則 {key} が左再帰している")).at(*sp));
                }
                stack.push(key.clone());
                let res = self.first_pat(&self.rules[&key].pat, stack);
                stack.pop();
                res?
            }
        };
        Ok((f, n || matches!(t.op, Op::Opt | Op::Many | Op::Sep(_))))
    }

    fn collect_lit_heads(&self, terms: &[Term]) -> R<Vec<Vec<String>>> {
        let mut out = Vec::new();
        for t in terms {
            self.collect_atom_lit_heads(&t.atom, &mut out);
            let (_, nullable) = self.first_term(t, &mut Vec::new())?;
            if !nullable {
                break;
            }
        }
        Ok(out)
    }

    fn collect_atom_lit_heads(&self, a: &Atom, out: &mut Vec<Vec<String>>) {
        match a {
            Atom::Lit(segs) => out.push(segs.clone()),
            Atom::Builtin(BuiltinCat::Block) => out.push(vec!["{".into()]),
            Atom::Group(p) => {
                for s in &p.0 {
                    if let Ok(heads) = self.collect_lit_heads(&s.0) {
                        out.extend(heads);
                    }
                }
            }
            Atom::Rule(RuleRef::Resolved(k), _) => {
                for s in &self.rules[k].pat.0 {
                    if let Ok(heads) = self.collect_lit_heads(&s.0) {
                        out.extend(heads);
                    }
                }
            }
            _ => {}
        }
    }

    fn resolve_text_stops(&self, p: &mut Pattern, outer: &[Vec<String>]) -> R<()> {
        let branch_heads: Vec<Vec<Vec<String>>> =
            p.0.iter()
                .map(|s| self.collect_lit_heads(&s.0))
                .collect::<R<_>>()?;
        for i in 0..p.0.len() {
            let mut stop = outer.to_vec();
            for (j, h) in branch_heads.iter().enumerate() {
                if j != i {
                    stop.extend(h.iter().cloned());
                }
            }
            for k in 0..p.0[i].0.len() {
                let mut s = stop.clone();
                if k + 1 < p.0[i].0.len() {
                    s.extend(self.collect_lit_heads(&p.0[i].0[k + 1..])?);
                }
                let t = &mut p.0[i].0[k];
                let sep = match &mut t.op {
                    Op::Sep(a) => Some(&mut **a),
                    _ => None,
                };
                for a in std::iter::once(&mut t.atom).chain(sep) {
                    match a {
                        Atom::Text(st) => *st = s.clone(),
                        Atom::Group(inner) => self.resolve_text_stops(inner, &s)?,
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }
}
