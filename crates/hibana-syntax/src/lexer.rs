//! 字句解析器（Phase 3: `**`, `~`, `|`, `$`, `gap_before`, `SyntaxContext`, JSX アポストロフィ保護対応）。

use hibana_span::{Error, Pos, R, SourceId, Span};

/// トークンおよび識別子の生成元モジュールと衛生展開マーク。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SyntaxContext {
    /// 生成元モジュール番号（`ModuleId(origin_mod)` に対応）。
    pub origin_mod: u32,
    /// `0` は元ソースまたは `ident(s)`、非 `0` は `quote` / 雛形展開ごとの一意マーク。
    pub mark: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Int(i128),
    Float(f64),
    Str(String),
    Template {
        raw: String,
        parts: Vec<TokTemplatePart>,
    },
    Ident(String),
    Kw(&'static str),
    Punct(&'static str),
    /// `<tag>Don't...</tag>` 内のアポストロフィ用の一時トークン。
    Raw(char),
    Eof,
}

impl Tok {
    /// パターンリテラル `'lit'` やフォーマッタで使う文字列表現。
    pub fn text(&self) -> Option<&str> {
        match self {
            Tok::Ident(s) => Some(s.as_str()),
            Tok::Kw(k) => Some(k),
            Tok::Punct(p) => Some(p),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokTemplatePart {
    Lit(String),
    Code(Vec<Token>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
    pub gap_before: bool,
    pub nl_before: bool,
    pub ctx: SyntaxContext,
}

const KEYWORDS: &[&str] = &[
    "fn",
    "pub",
    "let",
    "mut",
    "if",
    "else",
    "while",
    "for",
    "in",
    "break",
    "continue",
    "return",
    "exit",
    "match",
    "type",
    "struct",
    "enum",
    "trait",
    "capability",
    "impl",
    "use",
    "with",
    "try",
    "extern",
    "syntax",
    "macro",
    "quote",
    "true",
    "false",
];

const PUNCTS: &[&str] = &[
    "::", "->", "..", "**", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "(",
    ")", "{", "}", "[", "]", ",", ";", ":", ".", "=", "<", ">", "+", "-", "*", "/", "%", "!", "?",
    "~", "|", "$", "@",
];

#[derive(Clone, Copy)]
struct Lexer<'a> {
    src: &'a str,
    source_id: SourceId,
    origin_mod: u32,
    i: usize,
    line: u32,
    col: u32,
    text_apostrophes: bool,
    recovered_apostrophe: bool,
}

impl<'a> Lexer<'a> {
    fn pos(&self) -> Pos {
        Pos {
            line: self.line,
            column: self.col,
            offset: self.i as u32,
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.i..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn peek2(&self) -> Option<char> {
        self.rest().chars().nth(1)
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += c.len_utf8();
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    fn err<T>(&self, msg: &str) -> R<T> {
        let p = self.pos();
        Err(Error::new(msg).at(Span {
            source: self.source_id,
            start: p,
            end: Pos {
                offset: p.offset + 1,
                ..p
            },
        }))
    }

    /// 空白・コメントを飛ばし、1文字以上飛ばしたかどうかを返す。
    fn skip_ws_and_comments(&mut self) -> R<bool> {
        let start_i = self.i;
        loop {
            if self.peek().is_some_and(char::is_whitespace) {
                self.bump();
            } else if self.rest().starts_with("//") {
                while self.peek().is_some_and(|c| c != '\n') {
                    self.bump();
                }
            } else if self.rest().starts_with("/*") {
                let start = self.pos();
                self.bump();
                self.bump();
                while !self.rest().starts_with("*/") {
                    if self.bump().is_none() {
                        return Err(Error::new("ブロックコメントが閉じていない").at(Span {
                            source: self.source_id,
                            start,
                            end: Pos {
                                offset: start.offset + 2,
                                ..start
                            },
                        }));
                    }
                }
                self.bump();
                self.bump();
            } else {
                return Ok(self.i > start_i);
            }
        }
    }

    fn lex_number(&mut self, after_dot: bool) -> R<Tok> {
        let s = self.i;
        if !after_dot && (self.rest().starts_with("0x") || self.rest().starts_with("0X")) {
            self.bump();
            self.bump();
            let mut raw = String::new();
            while let Some(c) = self.peek() {
                if c.is_ascii_hexdigit() {
                    raw.push(c);
                    self.bump();
                } else if c == '_' {
                    self.bump();
                } else {
                    break;
                }
            }
            if raw.is_empty() {
                return self.err("16進数が不正");
            }
            return match i128::from_str_radix(&raw, 16) {
                Ok(n) => Ok(Tok::Int(n)),
                Err(_) => self.err("整数が大きすぎる"),
            };
        }
        let mut raw = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                raw.push(c);
                self.bump();
            } else if c == '_' {
                self.bump();
            } else {
                break;
            }
        }
        let mut is_float = false;
        if !after_dot
            && self.peek() == Some('.')
            && self.peek2() != Some('.')
            && self.peek2().is_some_and(|c| c.is_ascii_digit())
        {
            is_float = true;
            self.bump();
            raw.push('.');
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    raw.push(c);
                    self.bump();
                } else if c == '_' {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        if !after_dot && matches!(self.peek(), Some('e' | 'E')) {
            is_float = true;
            raw.push(self.bump().unwrap());
            if matches!(self.peek(), Some('+' | '-')) {
                raw.push(self.bump().unwrap());
            }
            let mut exp_digits = 0usize;
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    raw.push(c);
                    exp_digits += 1;
                    self.bump();
                } else if c == '_' {
                    self.bump();
                } else {
                    break;
                }
            }
            if exp_digits == 0 {
                return Err(Error::new("浮動小数点リテラルの指数部に数字がありません")
                    .at(self.current_span(s)));
            }
        }
        if is_float {
            let f: f64 = raw
                .parse()
                .map_err(|_| Error::new("浮動小数点数が不正").at(self.current_span(s)))?;
            if !f.is_finite() {
                return Err(Error::new("浮動小数点数が有限でない").at(self.current_span(s)));
            }
            return Ok(Tok::Float(f));
        }
        match raw.parse::<i128>() {
            Ok(n) => Ok(Tok::Int(n)),
            Err(_) => self.err("整数が大きすぎる"),
        }
    }

    fn current_span(&self, start_offset: usize) -> Span {
        let p = self.pos();
        Span {
            source: self.source_id,
            start: Pos {
                offset: start_offset as u32,
                ..p
            },
            end: p,
        }
    }

    fn quoted_char(&mut self) -> R<char> {
        match self.bump() {
            None => self.err("文字列リテラルが閉じていない"),
            Some('\\') => match self.bump() {
                Some('n') => Ok('\n'),
                Some('t') => Ok('\t'),
                Some('r') => Ok('\r'),
                Some('0') => Ok('\0'),
                Some(c @ ('\\' | '\'' | '"' | '`' | '{' | '}')) => Ok(c),
                _ => self.err("不明なエスケープ文字"),
            },
            Some(c) => Ok(c),
        }
    }

    fn lex_string_strict(&mut self, quote: char) -> R<Tok> {
        self.bump();
        let mut s = String::new();
        while self.peek() != Some(quote) {
            s.push(self.quoted_char()?);
        }
        self.bump();
        Ok(Tok::Str(s))
    }

    fn lex_string_or_apostrophe(&mut self, quote: char) -> R<Tok> {
        let mut probe = *self;
        let literal = probe.lex_string_strict(quote);
        if self.text_apostrophes
            && quote == '\''
            && self.src[..self.i].ends_with(char::is_alphanumeric)
            && (literal.is_err() || probe.peek().is_some_and(char::is_alphanumeric))
        {
            self.bump();
            self.recovered_apostrophe = true;
            return Ok(Tok::Raw(quote));
        }
        *self = probe;
        literal
    }

    fn lex_template(&mut self) -> R<Tok> {
        self.bump();
        let raw_start = self.i;
        let mut parts = Vec::new();
        let mut lit = String::new();
        loop {
            match self.peek() {
                Some('`') => {
                    let raw = self.src[raw_start..self.i].to_string();
                    self.bump();
                    if !lit.is_empty() {
                        parts.push(TokTemplatePart::Lit(lit));
                    }
                    return Ok(Tok::Template { raw, parts });
                }
                Some('{') => {
                    self.bump();
                    if !lit.is_empty() {
                        parts.push(TokTemplatePart::Lit(std::mem::take(&mut lit)));
                    }
                    let nested = lex_stream(self, true)?;
                    parts.push(TokTemplatePart::Code(nested));
                }
                None => return self.err("埋め込み文字列が閉じていない"),
                _ => lit.push(self.quoted_char()?),
            }
        }
    }
}

/// ソース文字列をトークン列へ分解する（`SourceId(0)`）。
pub fn lex(src: &str) -> R<Vec<Token>> {
    lex_with_source(src, SourceId(0))
}

/// 指定した `SourceId` を付与してソース文字列をトークン列へ分解する。
pub fn lex_with_source(src: &str, source_id: SourceId) -> R<Vec<Token>> {
    lex_with_origin(src, source_id, 0)
}

/// 指定した `SourceId` と `origin_mod` を付与してトークン列へ分解する。
pub fn lex_with_origin(src: &str, source_id: SourceId, origin_mod: u32) -> R<Vec<Token>> {
    let mut lx = Lexer {
        src,
        source_id,
        origin_mod,
        i: 0,
        line: 1,
        col: 1,
        text_apostrophes: false,
        recovered_apostrophe: false,
    };
    lex_stream(&mut lx, false)
}

/// `Text` 構文カテゴリや JSX 内のアポストロフィ（`Don't` 等）を許容してトークン列へ分解する。
/// 実際にアポストロフィ回復が起きた場合のみ `Some` を返す。
pub fn lex_text_apostrophes(src: &str, source_id: SourceId, origin_mod: u32) -> Option<Vec<Token>> {
    let mut lx = Lexer {
        src,
        source_id,
        origin_mod,
        i: 0,
        line: 1,
        col: 1,
        text_apostrophes: true,
        recovered_apostrophe: false,
    };
    let toks = lex_stream(&mut lx, false).ok()?;
    lx.recovered_apostrophe.then_some(toks)
}

fn lex_stream(lx: &mut Lexer<'_>, nested: bool) -> R<Vec<Token>> {
    let mut out: Vec<Token> = Vec::new();
    let mut brace_depth = 0usize;
    let ctx = SyntaxContext {
        origin_mod: lx.origin_mod,
        mark: 0,
    };
    loop {
        let prev_line = lx.line;
        let had_ws = lx.skip_ws_and_comments()?;
        let gap = had_ws && !out.is_empty();
        let nl = !out.is_empty() && lx.line > prev_line;
        let start = lx.pos();

        if nested && brace_depth == 0 && lx.peek() == Some('}') {
            lx.bump();
            out.push(Token {
                tok: Tok::Eof,
                span: Span {
                    source: lx.source_id,
                    start,
                    end: start,
                },
                gap_before: gap,
                nl_before: nl,
                ctx,
            });
            return Ok(out);
        }

        let Some(c) = lx.peek() else {
            if nested {
                return lx.err("埋め込み文字列内の { が閉じていない");
            }
            out.push(Token {
                tok: Tok::Eof,
                span: Span {
                    source: lx.source_id,
                    start,
                    end: start,
                },
                gap_before: gap,
                nl_before: nl,
                ctx,
            });
            return Ok(out);
        };

        let prev_was_dot = out.last().is_some_and(|t| t.tok == Tok::Punct("."));
        let tok = if c.is_ascii_digit() {
            lx.lex_number(prev_was_dot)?
        } else if c.is_alphabetic() || c == '_' {
            while lx
                .peek()
                .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
            {
                lx.bump();
            }
            let word = &lx.src[start.offset as usize..lx.i];
            if let Some(&kw) = KEYWORDS.iter().find(|&&k| k == word) {
                Tok::Kw(kw)
            } else {
                Tok::Ident(word.to_string())
            }
        } else if c == '\'' {
            lx.lex_string_or_apostrophe(c)?
        } else if c == '"' {
            return lx.err("文字列リテラルには '...' を使ってください（\"...\" は廃止されました）");
        } else if c == '`' {
            lx.lex_template()?
        } else if let Some(&p) = PUNCTS.iter().find(|&&p| lx.rest().starts_with(p)) {
            lx.i += p.len();
            lx.col += p.len() as u32;
            if nested {
                match p {
                    "{" => brace_depth += 1,
                    "}" => brace_depth = brace_depth.saturating_sub(1),
                    _ => {}
                }
            }
            Tok::Punct(p)
        } else {
            return lx.err(&format!("不正な文字: '{c}'"));
        };

        let end = lx.pos();
        out.push(Token {
            tok,
            span: Span {
                source: lx.source_id,
                start,
                end,
            },
            gap_before: gap,
            nl_before: nl,
            ctx,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lex_numbers_ranges_pow_and_templates() {
        let toks = lex("for i in 0..5 { let x = 2**3?\n`v={x}` }").unwrap();
        assert_eq!(toks[0].tok, Tok::Kw("for"));
        assert!(!toks[0].gap_before);
        assert!(toks[1].gap_before);
        assert!(toks.iter().any(|t| t.tok == Tok::Punct("**")));
        assert!(toks.iter().any(|t| t.tok == Tok::Punct("?")));
    }

    #[test]
    fn lex_scientific_floats_and_compound_assign() {
        let toks = lex("1e-3 1E6 2.5e+4 1_000e-2 0x1e x += 1 y -= 2 z *= 3 w /= 4 r %= 5").unwrap();
        assert_eq!(toks[0].tok, Tok::Float(1e-3));
        assert_eq!(toks[1].tok, Tok::Float(1e6));
        assert_eq!(toks[2].tok, Tok::Float(2.5e4));
        assert_eq!(toks[3].tok, Tok::Float(10.0));
        assert_eq!(toks[4].tok, Tok::Int(0x1e));
        assert!(toks.iter().any(|t| t.tok == Tok::Punct("+=")));
        assert!(toks.iter().any(|t| t.tok == Tok::Punct("%=")));
        assert!(lex("1e").is_err());
        assert!(lex("1e+").is_err());
        assert!(lex("2.5e-").is_err());
        assert!(lex("1e999").is_err());
    }
}
