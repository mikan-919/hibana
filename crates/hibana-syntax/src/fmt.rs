//! 決定論的コードフォーマッタ（`hibana fmt`）。
//! トークン列と改行の意味を変えず、字下げ（4空白）・行内空白・空行・コメント位置を整える。
//! JSX 形式の `<tag>...</tag>` 本文と `$(...)` / `${...}` スプライス内は元ソースをそのまま保つ。

use crate::lexer::{Tok, Token, lex_text_apostrophes, lex_with_source};
use hibana_span::{Error, R, SourceId};

const OPEN: &[&str] = &["(", "[", "{"];
const CLOSE: &[&str] = &[")", "]", "}"];
const BIN: &[&str] = &[
    "=", "+=", "-=", "*=", "/=", "%=", "==", "!=", "<=", ">=", "&&", "||", "=>", "->",
];
const STARTS: &[&str] = &[
    "fn",
    "let",
    "type",
    "syntax",
    "macro",
    "use",
    "module",
    "extern",
    "return",
    "exit",
    "trait",
    "capability",
    "impl",
    "struct",
    "enum",
    "pub",
    "break",
    "continue",
    "test",
    "verify",
];

fn tok_str(t: &Token) -> &str {
    t.tok.text().unwrap_or("")
}

fn ends_value(t: &Token) -> bool {
    matches!(
        t.tok,
        Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Template { .. } | Tok::Ident(_)
    ) || matches!(tok_str(t), ")" | "]" | "}" | "true" | "false")
}

/// `/>`（空白なし `/` `>`）かどうか。
fn is_self_close(toks: &[Token], k: usize) -> bool {
    tok_str(&toks[k]) == "/"
        && toks
            .get(k + 1)
            .is_some_and(|n| tok_str(n) == ">" && !n.gap_before)
}

/// `</` `Ident` `>` またはフラグメント閉じ `</>`（空白なし `<` `/`）かどうか。該当すれば閉じ `>` のインデックスを返す。
fn close_tag_end(toks: &[Token], k: usize) -> Option<usize> {
    if tok_str(&toks[k]) == "<"
        && toks
            .get(k + 1)
            .is_some_and(|n| tok_str(n) == "/" && !n.gap_before)
    {
        if toks.get(k + 2).is_some_and(|n| tok_str(n) == ">") {
            return Some(k + 2);
        }
        if matches!(toks.get(k + 2).map(|t| &t.tok), Some(Tok::Ident(_)))
            && toks.get(k + 3).is_some_and(|n| tok_str(n) == ">")
        {
            return Some(k + 3);
        }
    }
    None
}

/// `i` 番目から始まる JSX 形式要素 `<tag ...>...</tag>`・`<tag .../>`・`<>...</>` の終端トークン番号。
fn jsx_end(toks: &[Token], i: usize) -> Option<usize> {
    let starts_tag = |k: usize| {
        tok_str(&toks[k]) == "<"
            && matches!(toks.get(k + 1).map(|t| &t.tok), Some(Tok::Ident(_)))
            && !toks[k + 1].gap_before
    };
    let starts_frag = |k: usize| {
        tok_str(&toks[k]) == "<"
            && toks
                .get(k + 1)
                .is_some_and(|n| tok_str(n) == ">" && !n.gap_before)
    };
    let starts = |k: usize| starts_tag(k) || starts_frag(k);
    if !starts(i)
        || (i > 0
            && !toks[i].nl_before
            && (ends_value(&toks[i - 1]) || tok_str(&toks[i - 1]) == ">"))
    {
        return None;
    }
    let mut depth = 0usize;
    let mut k = i;
    while k < toks.len() {
        if starts_frag(k) {
            depth += 1;
            k += 2;
        } else if starts_tag(k) {
            depth += 1;
            k += 1;
        } else if is_self_close(toks, k) {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(k + 1);
            }
            k += 2;
        } else if let Some(end_idx) = close_tag_end(toks, k) {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(end_idx);
            }
            k = end_idx + 1;
        } else {
            k += 1;
        }
    }
    None
}

fn format_tokens(src: &str) -> R<Vec<Token>> {
    if let Some(tokens) = lex_text_apostrophes(src, SourceId(0), 0) {
        let mut i = 0;
        while i < tokens.len() {
            if let Some(end) = jsx_end(&tokens, i) {
                i = end + 1;
            } else if tokens[i].tok == Tok::Raw('\'') {
                return lex_with_source(src, SourceId(0));
            } else {
                i += 1;
            }
        }
        return Ok(tokens);
    }
    lex_with_source(src, SourceId(0))
}

fn comments(gap: &str) -> (Vec<(usize, &str)>, usize) {
    let mut out = Vec::new();
    let mut nl = 0;
    let mut i = 0;
    while i < gap.len() {
        let rest = &gap[i..];
        if rest.starts_with("//") {
            let n = rest.find('\n').unwrap_or(rest.len());
            out.push((nl, rest[..n].trim_end()));
            nl = 0;
            i += n;
        } else if rest.starts_with("/*") {
            let n = rest.find("*/").map_or(rest.len(), |k| k + 2);
            out.push((nl, &rest[..n]));
            nl = 0;
            i += n;
        } else {
            let c = rest.chars().next().unwrap();
            if c == '\n' {
                nl += 1;
            }
            i += c.len_utf8();
        }
    }
    (out, nl)
}

pub fn format(src: &str) -> R<String> {
    let toks = format_tokens(src)?;
    let mut out = String::new();
    let mut stack: Vec<(usize, bool)> = vec![(0, false)];
    let mut cont: Option<usize> = None;
    let mut in_syntax = false;
    let mut line_indent = 0usize;
    let mut line_base = 1usize;
    let mut prev: Option<usize> = None;
    let mut prev_end = 0usize;
    let mut prev_bin = false;
    let mut prev_rep = false;
    let mut i = 0usize;
    let newline = |out: &mut String, blank: bool, indent: usize| {
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('\n');
        if blank {
            out.push('\n');
        }
        out.push_str(&"    ".repeat(indent));
    };

    while i < toks.len() {
        let t = &toks[i];
        let start_off = t.span.start.offset as usize;
        let end_off = t.span.end.offset as usize;
        let gap = &src[prev_end..start_off];
        let (cs, nl) = comments(gap);
        let after_open = prev.is_some_and(|p| OPEN.contains(&tok_str(&toks[p])));
        let is_close = CLOSE.contains(&tok_str(t));
        let mut fresh_line = prev.is_none();

        for (k, (cnl, c)) in cs.iter().enumerate() {
            if *cnl == 0 && k == 0 && prev.is_some() {
                out.push(' ');
            } else if !out.is_empty() {
                let top = stack.last().unwrap().0;
                newline(&mut out, *cnl >= 2 && !after_open, top);
                line_indent = top;
                line_base = stack.len();
            }
            out.push_str(c);
            fresh_line = false;
        }
        if prev.is_none() && tok_str(t) == "syntax" {
            in_syntax = true;
        }
        if t.tok == Tok::Eof {
            break;
        }
        if nl > 0 || (!cs.is_empty() && cs.last().unwrap().1.starts_with("//")) {
            let closers = toks[i..]
                .iter()
                .enumerate()
                .take_while(|(k, x)| CLOSE.contains(&tok_str(x)) && (*k == 0 || !x.gap_before))
                .count();
            if is_close {
                stack.pop();
            }
            let mut top = stack[stack.len().saturating_sub(closers.max(1))].0;
            if closers == 0 {
                top = stack.last().unwrap().0;
            }
            let blank = nl >= 2 && !is_close && (!after_open || !cs.is_empty());
            let starts = prev.is_some_and(|p| BIN.contains(&tok_str(&toks[p])))
                || matches!(tok_str(t), "|" | "." | "?" | "->");
            if blank || STARTS.contains(&tok_str(t)) {
                in_syntax = tok_str(t) == "syntax";
            }
            let keeps = in_syntax
                && cont == Some(stack.len())
                && closers == 0
                && !STARTS.contains(&tok_str(t));
            cont = (starts || keeps).then_some(stack.len());
            if cont.is_some() {
                top += 1;
            }
            newline(&mut out, blank, top);
            line_indent = top;
            line_base = stack.len();
        } else if !fresh_line {
            let p = &toks[prev.unwrap()];
            let (pp, c) = (tok_str(p), tok_str(t));
            let had = !gap.is_empty();
            let bin = BIN.contains(&c);
            let splice = stack.last().unwrap().1;
            let space =
                if prev_rep || (splice && (matches!(pp, "(" | "{") || matches!(c, ")" | "}"))) {
                    had
                } else if matches!(c, "," | ")" | "]" | ";" | ":") || matches!(pp, "(" | "[") {
                    false
                } else if pp == "}" && c == "else" {
                    true
                } else if pp == "," {
                    !matches!(c, "*" | "+" | "?")
                } else if c == "{" {
                    pp != "$"
                } else if pp == "{" {
                    c != "}"
                } else if c == "}"
                    || bin
                    || prev_bin
                    || (c == "("
                        && matches!(p.tok, Tok::Str(_))
                        && prev
                            .and_then(|pi| pi.checked_sub(1))
                            .is_some_and(|kpi| tok_str(&toks[kpi]) == "verify"))
                {
                    true
                } else {
                    had
                };
            if is_close {
                stack.pop();
                line_base = line_base.min(stack.len());
            }
            if c == "->" && gap.len() > 1 && gap.bytes().all(|b| b == b' ') {
                out.push_str(gap);
            } else if space {
                out.push(' ');
            }
        }

        if let Some(end) = jsx_end(&toks, i) {
            let jsx_end_off = toks[end].span.end.offset as usize;
            out.push_str(&src[start_off..jsx_end_off]);
            prev = Some(end);
            prev_end = jsx_end_off;
            prev_bin = false;
            prev_rep = false;
            i = end + 1;
            continue;
        }

        out.push_str(&src[start_off..end_off]);
        let c = tok_str(t);
        prev_rep = false;
        if OPEN.contains(&c) {
            let level = if stack.len() > line_base {
                stack.last().unwrap().0
            } else {
                line_indent + 1
            };
            let splice = c != "[" && prev.is_some_and(|p| tok_str(&toks[p]) == "$");
            stack.push((level, splice));
        } else if is_close {
            prev_rep = c == ")" && rep_close(&toks, i);
        }
        prev_bin = BIN.contains(&c);
        prev = Some(i);
        prev_end = end_off;
        i += 1;
    }

    let mut out: String = out
        .lines()
        .map(|l| l.trim_end())
        .collect::<Vec<_>>()
        .join("\n");
    out = out.trim().to_string();
    out.push('\n');

    let after = format_tokens(&out)?;
    let key = |ts: &[Token]| -> Vec<(Tok, bool)> {
        ts.iter()
            .enumerate()
            .map(|(idx, t)| {
                let tok = match &t.tok {
                    Tok::Template { raw, .. } => Tok::Template {
                        raw: raw.clone(),
                        parts: Vec::new(),
                    },
                    other => other.clone(),
                };
                (tok, idx > 0 && t.nl_before)
            })
            .collect()
    };
    if key(&toks) != key(&after) {
        return Err(Error::new(
            "整形でトークンの並びが変わった（フォーマッタの誤り）",
        ));
    }
    Ok(out)
}

fn rep_close(toks: &[Token], i: usize) -> bool {
    let mut depth = 0usize;
    for k in (0..i).rev() {
        match tok_str(&toks[k]) {
            ")" | "]" | "}" => depth += 1,
            "(" | "[" | "{" if depth > 0 => depth -= 1,
            "(" => return k > 0 && tok_str(&toks[k - 1]) == "$",
            "[" | "{" => return false,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::format;

    #[test]
    fn layout_and_jsx_preservation() {
        let src = "fn add(a:int,b :int)->int{   a+b }  // 足す\n\n\n\nfn main(){\nlet x=add( 1,2 )\n      if x==3 {put( 'ok' )}else{\n  put('ng')\n}\n    /* c */\n  let ok = x == 3 ||\n  x == 4\n  put(<p>a   b {x}</p>)\n  put(<label>Don't touch</label>)\n}\n";
        let want = "fn add(a:int, b:int) -> int { a+b } // 足す\n\nfn main() {\n    let x = add(1, 2)\n    if x == 3 { put('ok') } else {\n        put('ng')\n    }\n    /* c */\n    let ok = x == 3 ||\n        x == 4\n    put(<p>a   b {x}</p>)\n    put(<label>Don't touch</label>)\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn use_continuation() {
        let src = "use std\n-> { map }\n        -> { Option, Result }\nfn main() {}\n";
        let want = "use std\n    -> { map }\n    -> { Option, Result }\nfn main() {}\n";
        assert_eq!(format(src).unwrap(), want);
    }

    #[test]
    fn question_continuation_and_compound_assign_format() {
        let src = "fn f(r: Result<int, String>) -> Result<int, String> {\nlet mut x=1\nx+=2\nlet v = r\n? { e -> 'err: ' + e }\nOk(v + x)\n}\n";
        let want = "fn f(r: Result<int, String>) -> Result<int, String> {\n    let mut x = 1\n    x += 2\n    let v = r\n        ? { e -> 'err: ' + e }\n    Ok(v + x)\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }

    #[test]
    fn verify_decl_idempotent_format() {
        let src = "verify  'clamp stays within bounds'  ( x:int , lo:int , hi:int[h -> lo<=h] ){\nassume(lo <= hi)\nlet y=clamp(x,lo,hi)\nassert(lo<=y && y<=hi)\n}\n\nverify 'zero args'(){\nassert(1 + 1 == 2)\n}\n";
        let want = "verify 'clamp stays within bounds' (x:int, lo:int, hi:int[h -> lo <= h]) {\n    assume(lo <= hi)\n    let y = clamp(x, lo, hi)\n    assert(lo <= y && y <= hi)\n}\n\nverify 'zero args' () {\n    assert(1 + 1 == 2)\n}\n";
        assert_eq!(format(src).unwrap(), want);
        assert_eq!(format(want).unwrap(), want);
    }
}
