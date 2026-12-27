//! 構文解析器エントリ（責務別サブモジュール構成）。
//! - `decl.rs`: トップレベル宣言（`use`, `type`, `struct`, `enum`, `trait`, `impl`, `fn`, `test`, `syntax`, `macro`）と `-> Decl` マクロ展開
//! - `types.rs`: 型式・細分化述語・`match`/`let` パターン解析
//! - `stmt.rs`: ブロック・文・`test` 内 `describe`/`it` 解析と `-> Stmt`/`-> Expr` マクロ展開
//! - `expr.rs`: 式・`**`・`quote { ... }`・雛形 `return` 変換

mod decl;
mod expr;
mod lambda_with;
pub(crate) mod quote;
mod stmt;
mod types;

use crate::ast::Program;
use crate::lexer::{SyntaxContext, Tok, Token};
use crate::macro_pat::MacroGrammar;
use hibana_span::{Error, R, SourceId, Span};
use std::collections::HashMap;
use std::rc::Rc;

/// マクロ展開環境（モジュールごとの `SourceId` -> 元ソース文字列・`use` 可視性・文法テーブル）。
pub struct MacroEnv<'a> {
    pub grammar: &'a MacroGrammar,
    /// `SourceId.0` -> 元ソース文字列（`Text` カテゴリが元ソースを切り出すために使用）。
    pub sources: &'a HashMap<SourceId, &'a str>,
    /// マクロ展開ネスト深さ（上限 64）。
    pub depth: usize,
    /// 現在のパース対象モジュール ID。
    pub current_mod: u32,
    /// IDE / LSP 向けのマクロ呼び出し・分岐 docstring トレース出力先。
    pub traces: Option<&'a std::cell::RefCell<Vec<crate::doc::MacroExpansionTrace>>>,
}

pub fn parse_tokens(tokens: &[Token]) -> R<Program> {
    parse_tokens_with_macros(tokens, None)
}

pub fn parse_tokens_with_macros(tokens: &[Token], macro_env: Option<&MacroEnv<'_>>) -> R<Program> {
    let mut p = Parser::new(tokens.to_vec(), macro_env);
    p.parse_program()
}

/// トップレベル（括弧の深さ 0）の `use`・`syntax`・`macro` 宣言だけを事前走査して収集する。
/// まだ展開されていないマクロ呼び出しを含むファイルから、モジュールグラフと文法規則を集めるために使う。
pub fn scan_module_header(
    tokens: &[Token],
) -> R<(Vec<crate::ast::UseDecl>, Vec<crate::ast::Item>)> {
    let mut p = Parser::new(tokens.to_vec(), None);
    let mut uses = Vec::new();
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < p.tokens.len() {
        match &p.tokens[i].tok {
            Tok::Punct("(" | "[" | "{") => {
                depth += 1;
                i += 1;
            }
            Tok::Punct(")" | "]" | "}") => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            Tok::Kw("use") if depth == 0 => {
                p.pos = i;
                p.parse_use_into(&mut uses)?;
                i = p.pos;
            }
            Tok::Kw("syntax") if depth == 0 => {
                p.pos = i;
                items.push(crate::ast::Item::Syntax(p.parse_syntax_decl()?));
                i = p.pos;
            }
            Tok::Kw("macro") if depth == 0 => {
                p.pos = i;
                items.push(crate::ast::Item::Macro(p.parse_macro_decl()?));
                i = p.pos;
            }
            _ => {
                i += 1;
            }
        }
    }
    Ok((uses, items))
}

/// トークン列を単一の式として解析する（マクロ本体内の `${expr}` や埋め込み文字列用）。
pub(crate) fn parse_sub_expr(
    tokens: &[Token],
    macro_env: Option<&MacroEnv<'_>>,
) -> R<crate::ast::Expr> {
    let mut p = Parser::new(tokens.to_vec(), macro_env);
    let e = p.parse_expr()?;
    if !p.at_eof() {
        return Err(Error::new("式が途中で終わっています").at(p.cur().span));
    }
    Ok(e)
}

/// トークン列をブロック（`{` 無しの中身）として解析する（マクロ本体・展開結果用）。
pub(crate) fn parse_body_tokens(
    tokens: &[Token],
    macro_env: Option<&MacroEnv<'_>>,
    in_macro_def: bool,
    in_template_expansion: bool,
) -> R<crate::ast::Block> {
    parse_body_tokens_with_source(tokens, macro_env, in_macro_def, in_template_expansion, None)
}

pub(crate) fn parse_body_tokens_with_source<'a>(
    tokens: &[Token],
    macro_env: Option<&'a MacroEnv<'a>>,
    in_macro_def: bool,
    in_template_expansion: bool,
    raw_source: Option<&'a str>,
) -> R<crate::ast::Block> {
    let mut p = Parser::new(tokens.to_vec(), macro_env);
    p.in_macro_def = in_macro_def;
    p.in_template_expansion = in_template_expansion;
    if raw_source.is_some() {
        p.raw_source = raw_source;
    }
    p.parse_naked_block()
}

pub(crate) struct Parser<'a> {
    pub(crate) tokens: Rc<Vec<Token>>,
    pub(crate) pos: usize,
    pub(crate) allow_struct_lit: bool,
    pub(crate) macro_env: Option<&'a MacroEnv<'a>>,
    pub(crate) in_macro_def: bool,
    pub(crate) in_template_expansion: bool,
    pub(crate) raw_source: Option<&'a str>,
}

impl<'a> Parser<'a> {
    pub(crate) fn new(tokens: Vec<Token>, macro_env: Option<&'a MacroEnv<'a>>) -> Self {
        let raw_source = macro_env.and_then(|env| {
            tokens
                .first()
                .and_then(|t| env.sources.get(&t.span.source).copied())
        });
        Self {
            tokens: Rc::new(tokens),
            pos: 0,
            allow_struct_lit: true,
            macro_env,
            in_macro_def: false,
            in_template_expansion: false,
            raw_source,
        }
    }

    pub(crate) fn cur(&self) -> &Token {
        &self.tokens[self.pos]
    }

    pub(crate) fn peek_tok(&self, offset: usize) -> &Tok {
        self.tokens
            .get(self.pos + offset)
            .map(|t| &t.tok)
            .unwrap_or(&Tok::Eof)
    }

    pub(crate) fn at_eof(&self) -> bool {
        matches!(self.cur().tok, Tok::Eof)
    }

    pub(crate) fn bump(&mut self) -> Token {
        let t = self.tokens[self.pos].clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        t
    }

    pub(crate) fn prev_span(&self) -> Span {
        if self.pos > 0 {
            self.tokens[self.pos - 1].span
        } else {
            self.cur().span
        }
    }

    pub(crate) fn span_from(&self, start_pos: usize) -> Span {
        let s = self.tokens[start_pos].span;
        if self.pos > start_pos {
            s.merge(self.tokens[self.pos - 1].span)
        } else {
            s
        }
    }

    pub(crate) fn err<T>(&self, msg: impl Into<String>) -> R<T> {
        Err(Error::new(msg).at(self.cur().span))
    }

    pub(crate) fn is_punct(&self, p: &str) -> bool {
        matches!(self.cur().tok, Tok::Punct(s) if s == p)
    }

    pub(crate) fn is_kw(&self, k: &str) -> bool {
        matches!(self.cur().tok, Tok::Kw(s) if s == k)
    }

    pub(crate) fn eat_punct(&mut self, p: &str) -> bool {
        if self.is_punct(p) {
            self.bump();
            true
        } else {
            false
        }
    }

    pub(crate) fn eat_kw(&mut self, k: &str) -> bool {
        if self.is_kw(k) {
            self.bump();
            true
        } else {
            false
        }
    }

    pub(crate) fn expect_punct(&mut self, p: &str) -> R<Span> {
        if self.is_punct(p) {
            Ok(self.bump().span)
        } else {
            self.err(format!("'{p}' が必要です"))
        }
    }

    pub(crate) fn expect_kw(&mut self, k: &str) -> R<Span> {
        if self.is_kw(k) {
            Ok(self.bump().span)
        } else {
            self.err(format!("キーワード '{k}' が必要です"))
        }
    }

    pub(crate) fn expect_ident_ctx(&mut self) -> R<(String, SyntaxContext, Span)> {
        match &self.cur().tok {
            Tok::Ident(s) => {
                let name = s.clone();
                let t = self.bump();
                Ok((name, t.ctx, t.span))
            }
            _ => self.err("識別子が必要です"),
        }
    }

    pub(crate) fn expect_ident(&mut self) -> R<(String, Span)> {
        let (name, _, sp) = self.expect_ident_ctx()?;
        Ok((name, sp))
    }

    pub(crate) fn expect_member_name(&mut self) -> R<(String, Span)> {
        match &self.cur().tok {
            Tok::Ident(s) => {
                let name = s.clone();
                let t = self.bump();
                Ok((name, t.span))
            }
            Tok::Kw("exit") => {
                let t = self.bump();
                Ok(("exit".into(), t.span))
            }
            _ => self.err("識別子が必要です"),
        }
    }

    pub(crate) fn parse_ident_path_ctx(&mut self) -> R<(Vec<String>, SyntaxContext, Span)> {
        let (first, ctx, start) = self.expect_ident_ctx()?;
        let mut path = vec![first];
        let mut end = start;
        while !self.cur().nl_before
            && self.is_punct("::")
            && matches!(self.peek_tok(1), Tok::Ident(_) | Tok::Kw("exit"))
        {
            self.bump();
            let (seg, sp) = self.expect_member_name()?;
            path.push(seg);
            end = sp;
        }
        Ok((path, ctx, start.merge(end)))
    }

    pub(crate) fn parse_ident_path(&mut self) -> R<(Vec<String>, Span)> {
        let (p, _, sp) = self.parse_ident_path_ctx()?;
        Ok((p, sp))
    }

    pub(crate) fn skip_semi(&mut self) {
        while self.eat_punct(";") {}
    }

    pub(crate) fn source_text(&self, source_id: SourceId) -> Option<&'a str> {
        self.macro_env
            .and_then(|env| env.sources.get(&source_id).copied())
    }
}

pub(crate) fn split_opt_module(mut path: Vec<String>, span: Span) -> R<(Option<String>, String)> {
    match path.len() {
        1 => Ok((None, path.pop().unwrap())),
        2 => {
            let name = path.pop().unwrap();
            let module = path.pop().unwrap();
            Ok((Some(module), name))
        }
        _ => Err(Error::new("修飾パスが深すぎます").at(span)),
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::Item;
    use crate::parse;

    #[test]
    fn parse_generics_enum_match_try_pow_test_and_use() {
        let src = r#"
use std -> *
use support::math -> { double }

pub enum Shape<T> {
    Circle(Point, T),
    Empty
}

pub fn run<T: Eq + Display>(s: Option<T>) -> Option<T> with {} {
    let v = refine<int[n -> n > 0]>(2 ** 3 ** 2)
    let x = s?
    match Some(x) {
        Some(y) -> Some(y)
        None -> None
    }
}

test 'sample' {
    describe 'grp' {
        it 'ok' { assert(true) }
    }
}
"#;
        let prog = parse(src).unwrap();
        assert_eq!(prog.uses.len(), 2);
        assert_eq!(prog.items.len(), 3);
        assert!(matches!(prog.items[0], Item::Enum(_)));
        assert!(matches!(prog.items[1], Item::Fn(_)));
        assert!(matches!(prog.items[2], Item::Test(_)));
    }

    #[test]
    fn parse_v04_typed_ufcs_newline_question_and_cmp_disambiguation() {
        let src = r#"
fn main() {
    let mut x = 42.id<int>()
    x += '10'.parse_as::<int>()
        ? { e -> panic(e) }
    let ok = s.x < b && c > (d)
}
"#;
        let prog = parse(src).unwrap();
        assert_eq!(prog.items.len(), 1);
    }

    #[test]
    fn parse_verify_decl_and_dependent_params() {
        let src = r#"
verify 'clamp stays within bounds' (x: int, lo: int, hi: int[h -> lo <= h]) {
    let y = clamp(x, lo, hi)
    assert(lo <= y && y <= hi)
}

verify 'zero args' () {
    assume(true)
    assert(1 == 1)
}
"#;
        let prog = parse(src).unwrap();
        assert_eq!(prog.items.len(), 2);
        assert!(matches!(prog.items[0], Item::Verify(_)));
        assert!(matches!(prog.items[1], Item::Verify(_)));
    }
}
