//! `///` ドキュメントコメント抽出（宣言直前および `quote { /// ... }` 分岐内）とマクロ展開トレース。

use crate::ast::MacroTarget;
use crate::lexer::{Tok, Token};
use crate::macro_pat::SynNode;
use hibana_span::{Pos, Span};

/// ユーザーコード上のマクロ呼び出し箇所と展開された分岐ドキュメントの対応記録。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroExpansionTrace {
    /// ホバー・ハイライト対象となる呼び出し先頭スパン（例: `@section`, `unless`）。
    pub call_head_span: Span,
    /// マクロ呼び出し全体のスパン。
    pub call_full_span: Span,
    /// マクロ定義名の識別子スパン（定義ジャンプ先）。
    pub def_span: Span,
    /// 定義元モジュール ID。
    pub def_module_id: u32,
    /// マクロのローカル名。
    pub macro_name: String,
    /// 表示用シグネチャ（例: `macro TaggedBlock(ann: Annotation, block: Block)`）。
    pub signature: String,
    /// マクロ宣言直前の静的 `///` docstring。
    pub outer_doc: Option<String>,
    /// 実際に選択された `quote { /// ... }` ブランチの展開済み docstring。
    pub branch_doc: Option<String>,
}

/// `macro` / `syntax` 宣言自体の IDE 索引メタデータ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroDocDef {
    pub module_id: u32,
    pub is_syntax: bool,
    pub name: String,
    pub name_span: Span,
    pub full_span: Span,
    pub signature: String,
    pub doc: Option<String>,
}

/// 宣言開始オフセットの直前に連続する `///` 行（`////` は除外）を抽出する。
pub fn extract_leading_doc_comment(src: &str, decl_start_offset: u32) -> Option<String> {
    let idx = (decl_start_offset as usize).min(src.len());
    let prefix = &src[..idx];
    let line_start = prefix.rfind('\n').map(|p| p + 1).unwrap_or(0);
    // 同一行の宣言前に別トークンがある場合は直前コメントとみなさない
    if !prefix[line_start..].trim().is_empty() {
        return None;
    }
    if line_start == 0 {
        return None;
    }
    let before_lines = prefix[..line_start - 1].lines().rev();
    let mut rev_docs = Vec::new();
    for raw_line in before_lines {
        let trimmed = raw_line
            .trim_end_matches('\r')
            .trim_start_matches([' ', '\t']);
        if let Some(rest) = strip_triple_slash_doc(trimmed) {
            rev_docs.push(rest.to_string());
        } else {
            break;
        }
    }
    if rev_docs.is_empty() {
        None
    } else {
        rev_docs.reverse();
        Some(rev_docs.join("\n"))
    }
}

/// `quote {` の開き波括弧直後から最初の内部トークン（または `}`）までの先頭 `///` 行を抽出する。
pub fn extract_quote_inner_doc(
    src: &str,
    after_open_brace_offset: u32,
    first_tok_offset: u32,
) -> Option<String> {
    let start = (after_open_brace_offset as usize).min(src.len());
    let end = (first_tok_offset as usize).min(src.len());
    if start >= end {
        return None;
    }
    let gap = &src[start..end];
    let mut docs = Vec::new();
    for raw_line in gap.lines() {
        let trimmed = raw_line
            .trim_end_matches('\r')
            .trim_start_matches([' ', '\t']);
        if docs.is_empty() && trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = strip_triple_slash_doc(trimmed) {
            docs.push(rest.to_string());
        } else {
            break;
        }
    }
    (!docs.is_empty()).then(|| docs.join("\n"))
}

fn strip_triple_slash_doc(trimmed: &str) -> Option<&str> {
    if !trimmed.starts_with("///") || trimmed.starts_with("////") {
        return None;
    }
    let after = &trimmed[3..];
    Some(after.strip_prefix(' ').unwrap_or(after))
}

/// 指定スパン内のソース文字列から、コメント・文字列リテラル外の識別子 `ident` の最初の出現スパンを返す。
pub fn find_ident_span_in_source(src: &str, outer: Span, ident: &str) -> Span {
    if outer.start.line == 0 || ident.is_empty() {
        return outer;
    }
    let start = (outer.start.offset as usize).min(src.len());
    let end = (outer.end.offset as usize).min(src.len());
    if start >= end {
        return outer;
    }
    if let Some(rel) = find_code_ident_offset(&src[start..end], ident, false) {
        return sub_span_at(src, outer, start + rel, ident.len());
    }
    outer
}

/// 指定スパン内のソース文字列から、コメント・文字列リテラル外の識別子 `ident` の最後の出現スパンを返す。
pub fn find_last_ident_span_in_source(src: &str, outer: Span, ident: &str) -> Span {
    if outer.start.line == 0 || ident.is_empty() {
        return outer;
    }
    let start = (outer.start.offset as usize).min(src.len());
    let end = (outer.end.offset as usize).min(src.len());
    if start >= end {
        return outer;
    }
    if let Some(rel) = find_code_ident_offset(&src[start..end], ident, true) {
        return sub_span_at(src, outer, start + rel, ident.len());
    }
    outer
}

pub fn sub_span_at(src: &str, base: Span, abs_byte_start: usize, byte_len: usize) -> Span {
    let base_off = (base.start.offset as usize).min(src.len());
    let target_start = abs_byte_start.clamp(base_off, src.len());
    let target_end = (target_start + byte_len).min(src.len());

    let mut line = base.start.line;
    let mut col = base.start.column;
    for ch in src[base_off..target_start].chars() {
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    let start_pos = Pos {
        line,
        column: col,
        offset: target_start as u32,
    };
    for ch in src[target_start..target_end].chars() {
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    let end_pos = Pos {
        line,
        column: col,
        offset: target_end as u32,
    };
    Span {
        source: base.source,
        start: start_pos,
        end: end_pos,
    }
}

fn is_ident_continue(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn find_code_ident_offset(slice: &str, ident: &str, find_last: bool) -> Option<usize> {
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    let mut last_hit = None;
    while i < bytes.len() {
        let rest = &slice[i..];
        if rest.starts_with("//") {
            i += rest.find('\n').map(|n| n + 1).unwrap_or(rest.len());
            continue;
        }
        if rest.starts_with("/*") {
            i += rest.find("*/").map(|n| n + 2).unwrap_or(rest.len());
            continue;
        }
        if matches!(bytes[i], b'\'' | b'`' | b'"') {
            let q = bytes[i];
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == q {
                    i += 1;
                    break;
                } else {
                    let ch = slice[i..].chars().next().unwrap();
                    i += ch.len_utf8();
                }
            }
            continue;
        }
        if let Some(after_ident) = rest.strip_prefix(ident) {
            let prev_ok = slice[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !is_ident_continue(c));
            let next_ok = after_ident
                .chars()
                .next()
                .is_none_or(|c| !is_ident_continue(c));
            if prev_ok && next_ok {
                if !find_last {
                    return Some(i);
                }
                last_hit = Some(i);
                i += ident.len();
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        i += ch.len_utf8();
    }
    last_hit
}

/// マクロ呼び出しトークン範囲 `start..end` から、引数ブロック・式を除いた先頭ヘッダのスパンを計算する。
pub fn compute_macro_call_head_span(
    tokens: &[Token],
    start: usize,
    end: usize,
    rec: &SynNode,
) -> Span {
    if start >= tokens.len() {
        return Span::default();
    }
    let safe_end = end.min(tokens.len()).max(start + 1);
    let mut first_code_tok = safe_end;
    min_code_arg_start(rec, &mut first_code_tok);
    let limit = safe_end.min(first_code_tok).max(start + 1);

    let mut head_end = start + 1;
    if tokens[start].tok == Tok::Punct("<") {
        if head_end < limit
            && !tokens[head_end].gap_before
            && matches!(tokens[head_end].tok, Tok::Ident(_) | Tok::Kw(_))
        {
            head_end += 1;
        }
    } else {
        while head_end < limit {
            match &tokens[head_end].tok {
                Tok::Punct("(" | "{" | "[" | ";")
                | Tok::Str(_)
                | Tok::Int(_)
                | Tok::Float(_)
                | Tok::Template { .. } => break,
                _ => head_end += 1,
            }
        }
    }
    tokens[start].span.merge(tokens[head_end - 1].span)
}

fn min_code_arg_start(node: &SynNode, min_idx: &mut usize) {
    match node {
        SynNode::At(range, inner) => {
            if matches!(
                inner.strip(),
                SynNode::Expr(_) | SynNode::Block(_) | SynNode::Stmt(_) | SynNode::Type(_)
            ) {
                if range.start < *min_idx {
                    *min_idx = range.start;
                }
            } else {
                min_code_arg_start(inner, min_idx);
            }
        }
        SynNode::Record { fields, .. } => {
            for (_, v) in fields {
                min_code_arg_start(v, min_idx);
            }
        }
        SynNode::List(items) => {
            for it in items {
                min_code_arg_start(it, min_idx);
            }
        }
        _ => {}
    }
}

pub fn format_macro_signature(name: &str, pattern_tokens: &[Token], target: MacroTarget) -> String {
    let pat = format_pattern_tokens(pattern_tokens);
    let ret = match target {
        MacroTarget::Expr => "",
        MacroTarget::Stmt => " -> Stmt",
        MacroTarget::Decl => " -> Decl",
    };
    format!("macro {name}({pat}){ret}")
}

pub fn format_syntax_signature(name: &str, pattern_tokens: &[Token]) -> String {
    let pat = format_pattern_tokens(pattern_tokens);
    format!("syntax {name} = {pat}")
}

fn format_pattern_tokens(tokens: &[Token]) -> String {
    let mut out = String::new();
    for (idx, t) in tokens.iter().enumerate() {
        if idx > 0 && t.gap_before {
            out.push(' ');
        }
        match &t.tok {
            Tok::Ident(s) => out.push_str(s),
            Tok::Kw(k) => out.push_str(k),
            Tok::Punct(p) => out.push_str(p),
            Tok::Str(s) => {
                out.push('\'');
                out.push_str(s);
                out.push('\'');
            }
            Tok::Int(n) => out.push_str(&n.to_string()),
            Tok::Float(x) => out.push_str(&x.to_string()),
            Tok::Raw(c) => out.push(*c),
            Tok::Template { raw, .. } => {
                out.push('`');
                out.push_str(raw);
                out.push('`');
            }
            Tok::Eof => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hibana_span::SourceId;

    #[test]
    fn extracts_leading_and_quote_doc_comments() {
        let src =
            "// 通常コメント\n/// 1行目\n/// 2行目\npub fn add(a: int, b: int) -> int { a + b }\n";
        let fn_off = src.find("pub fn").unwrap() as u32;
        assert_eq!(
            extract_leading_doc_comment(src, fn_off).as_deref(),
            Some("1行目\n2行目")
        );

        let qsrc = "quote {\n    /// 分岐A: ${ann.name}\n    /// 詳細行\n    put('hi')\n}";
        let brace = (qsrc.find('{').unwrap() + 1) as u32;
        let put_off = qsrc.find("put").unwrap() as u32;
        assert_eq!(
            extract_quote_inner_doc(qsrc, brace, put_off).as_deref(),
            Some("分岐A: ${ann.name}\n詳細行")
        );
    }

    #[test]
    fn finds_ident_ignoring_comments_and_strings() {
        let src = "pub fn /* foo */ foo(a: int) { let s = 'foo' }";
        let outer = Span {
            source: SourceId(0),
            start: Pos {
                line: 1,
                column: 1,
                offset: 0,
            },
            end: Pos {
                line: 1,
                column: (src.len() + 1) as u32,
                offset: src.len() as u32,
            },
        };
        let sp = find_ident_span_in_source(src, outer, "foo");
        assert_eq!(sp.start.offset as usize, src.find("foo(").unwrap());
        assert_eq!(
            &src[sp.start.offset as usize..sp.end.offset as usize],
            "foo"
        );
    }
}
