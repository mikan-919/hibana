//! LSP `textDocument/semanticTokens/full` エンコーダ（`.hb` / `.spec.hb` / `.sql` 対応）。

use super::uri_pos::LineIndex;
use hibana_hir::{SqlIdeTokenKind, lex_sql_for_ide};
use hibana_span::SourceId;
use hibana_syntax::lexer::{Tok, lex_text_apostrophes, lex_with_origin};

pub const SEMANTIC_TOKEN_TYPES: &[&str] = &[
    "keyword",
    "type",
    "function",
    "variable",
    "parameter",
    "property",
    "enumMember",
    "macro",
    "string",
    "number",
    "comment",
    "operator",
];

pub const SEMANTIC_TOKEN_MODIFIERS: &[&str] = &["declaration", "readonly"];

const TT_KEYWORD: u32 = 0;
const TT_TYPE: u32 = 1;
const TT_FUNCTION: u32 = 2;
const TT_VARIABLE: u32 = 3;
const TT_PARAMETER: u32 = 4;
const TT_PROPERTY: u32 = 5;
const TT_MACRO: u32 = 7;
const TT_STRING: u32 = 8;
const TT_NUMBER: u32 = 9;
const TT_COMMENT: u32 = 10;
const TT_OPERATOR: u32 = 11;

const TM_DECLARATION: u32 = 1 << 0;

struct RawSemTok {
    start: usize,
    end: usize,
    tok_type: u32,
    tok_mods: u32,
}

pub fn encode_semantic_tokens(src: &str, line_idx: &LineIndex, is_sql: bool) -> Vec<u32> {
    let mut raw = if is_sql {
        collect_sql_tokens(src)
    } else {
        collect_hb_tokens(src)
    };
    raw.sort_by_key(|t| (t.start, t.end));

    let mut data = Vec::with_capacity(raw.len() * 5);
    let mut prev_line = 0u32;
    let mut prev_start = 0u32;
    let mut last_byte_end = 0usize;

    for tok in raw {
        if tok.end <= tok.start || tok.start < last_byte_end || tok.end > src.len() {
            continue;
        }
        last_byte_end = tok.end;
        let slice = &src[tok.start..tok.end];
        let mut seg_rel = 0usize;
        for part in slice.split('\n') {
            let clean = part.strip_suffix('\r').unwrap_or(part);
            if !clean.is_empty() {
                let b_start = (tok.start + seg_rel) as u32;
                let b_end = (tok.start + seg_rel + clean.len()) as u32;
                let (line, col) = line_idx.byte_offset_to_lsp(src, b_start);
                let (_, end_col) = line_idx.byte_offset_to_lsp(src, b_end);
                let len_utf16 = end_col.saturating_sub(col);
                if len_utf16 > 0 {
                    let delta_line = line - prev_line;
                    let delta_start = if delta_line == 0 {
                        col - prev_start
                    } else {
                        col
                    };
                    data.extend_from_slice(&[
                        delta_line,
                        delta_start,
                        len_utf16,
                        tok.tok_type,
                        tok.tok_mods,
                    ]);
                    prev_line = line;
                    prev_start = col;
                }
            }
            seg_rel += part.len() + 1;
        }
    }
    data
}

fn collect_sql_tokens(src: &str) -> Vec<RawSemTok> {
    lex_sql_for_ide(src)
        .into_iter()
        .map(|t| {
            let (tok_type, tok_mods) = match t.kind {
                SqlIdeTokenKind::Keyword => (TT_KEYWORD, 0),
                SqlIdeTokenKind::Type => (TT_TYPE, 0),
                SqlIdeTokenKind::Identifier => (TT_VARIABLE, 0),
                SqlIdeTokenKind::Number => (TT_NUMBER, 0),
                SqlIdeTokenKind::String => (TT_STRING, 0),
                SqlIdeTokenKind::Parameter => (TT_PARAMETER, 0),
                SqlIdeTokenKind::Directive => (TT_MACRO, TM_DECLARATION),
                SqlIdeTokenKind::Comment => (TT_COMMENT, 0),
                SqlIdeTokenKind::Operator => (TT_OPERATOR, 0),
            };
            RawSemTok {
                start: t.byte_start,
                end: t.byte_end,
                tok_type,
                tok_mods,
            }
        })
        .collect()
}

fn collect_hb_tokens(src: &str) -> Vec<RawSemTok> {
    let mut out = scan_hb_comments(src);
    let tokens = match lex_with_origin(src, SourceId(0), 0) {
        Ok(ts) => ts,
        Err(_) => lex_text_apostrophes(src, SourceId(0), 0).unwrap_or_default(),
    };
    for (idx, t) in tokens.iter().enumerate() {
        let start = t.span.start.offset as usize;
        let end = t.span.end.offset as usize;
        if end <= start || end > src.len() {
            continue;
        }
        let prev_tok = idx
            .checked_sub(1)
            .and_then(|i| tokens.get(i))
            .map(|p| &p.tok);
        let next_tok = tokens.get(idx + 1).map(|n| &n.tok);
        let (tok_type, tok_mods) = match &t.tok {
            Tok::Kw(k) => {
                if matches!(*k, "int" | "float" | "bool" | "String") {
                    (TT_TYPE, 0)
                } else {
                    (TT_KEYWORD, 0)
                }
            }
            Tok::Int(_) | Tok::Float(_) => (TT_NUMBER, 0),
            Tok::Str(_) | Tok::Template { .. } => (TT_STRING, 0),
            Tok::Punct(_) => (TT_OPERATOR, 0),
            Tok::Ident(name) => {
                if matches!(name.as_str(), "verify" | "assume" | "assert" | "capability") {
                    (TT_KEYWORD, 0)
                } else if matches!(prev_tok, Some(Tok::Kw("fn"))) {
                    (TT_FUNCTION, TM_DECLARATION)
                } else if matches!(prev_tok, Some(Tok::Kw("syntax" | "macro"))) {
                    (TT_MACRO, TM_DECLARATION)
                } else if matches!(
                    prev_tok,
                    Some(Tok::Kw("struct" | "enum" | "type" | "trait"))
                ) || matches!(prev_tok, Some(Tok::Ident(pk)) if pk == "capability")
                {
                    (TT_TYPE, TM_DECLARATION)
                } else if matches!(prev_tok, Some(Tok::Ident(pk)) if pk == "verify") {
                    (TT_FUNCTION, TM_DECLARATION)
                } else if matches!(
                    name.as_str(),
                    "Byte" | "SafeInt" | "Vec" | "Ref" | "Option" | "Result" | "Pair"
                ) || name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                {
                    (TT_TYPE, 0)
                } else if matches!(next_tok, Some(Tok::Punct("("))) {
                    (TT_FUNCTION, 0)
                } else if matches!(prev_tok, Some(Tok::Punct("."))) {
                    (TT_PROPERTY, 0)
                } else {
                    (TT_VARIABLE, 0)
                }
            }
            Tok::Raw(_) | Tok::Eof => continue,
        };
        out.push(RawSemTok {
            start,
            end,
            tok_type,
            tok_mods,
        });
    }
    out
}

fn scan_hb_comments(src: &str) -> Vec<RawSemTok> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < len {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(len);
                } else if bytes[i] == quote {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let s = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(RawSemTok {
                start: s,
                end: i,
                tok_type: TT_COMMENT,
                tok_mods: 0,
            });
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let s = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            out.push(RawSemTok {
                start: s,
                end: i,
                tok_type: TT_COMMENT,
                tok_mods: 0,
            });
        } else {
            i += 1;
        }
    }
    out
}
