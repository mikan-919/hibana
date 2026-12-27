//! 純 Rust SQL 字句解析器（正確な 1 始まり行・列番号 `Span`、構造化 `--` アノテーション、バインド位置追跡）。

use super::ast::{BindKind, QueryMode};
use hibana_span::{Error, Pos, R, SourceId, Span};

#[derive(Debug, Clone)]
pub(crate) enum DocDirective {
    Schema(String),
    Struct(String),
    Name(String, QueryMode),
    Row(String),
    Param(String, String),
}

#[derive(Debug, Clone)]
pub(crate) enum SqlTok {
    Ident(String),
    QuotedIdent(String),
    Int(i64),
    Float(f64),
    Str(String),
    Blob,
    Bind(BindKind),
    Punct(&'static str),
    Doc(DocDirective),
    Eof,
}

#[derive(Debug, Clone)]
pub(crate) struct SqlToken {
    pub tok: SqlTok,
    pub span: Span,
    pub byte_start: usize,
    pub byte_end: usize,
}

pub(crate) struct LexedSql {
    pub tokens: Vec<SqlToken>,
    /// クエリ文字列書き換え時に空白へ置換するコメントのバイト区間一覧 `(start, end, is_line)`。
    pub comment_ranges: Vec<(usize, usize, bool)>,
    /// 先頭コメント部の `-- schema: <path>` 指定一覧。
    pub leading_schemas: Vec<(String, Span)>,
}

pub(crate) fn lex_sql(src: &str, source_id: SourceId) -> R<LexedSql> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1u32;
    let mut col = 1u32;
    let mut tokens = Vec::new();
    let mut comment_ranges = Vec::new();
    let mut leading_schemas = Vec::new();
    let mut seen_sql_tok = false;

    let make_pos = |line: u32, col: u32, off: usize| Pos {
        line,
        column: col,
        offset: off as u32,
    };

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            if b == b'\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            i += 1;
            continue;
        }

        // 行コメント `-- ...`
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            let start_off = i;
            let start_pos = make_pos(line, col, i);
            i += 2;
            col += 2;
            let body_start = i;
            while i < len && bytes[i] != b'\n' {
                let ch = src[i..].chars().next().unwrap_or(' ');
                i += ch.len_utf8();
                col += 1;
            }
            let body_end = i;
            let end_pos = make_pos(line, col, i);
            let sp = Span {
                source: source_id,
                start: start_pos,
                end: end_pos,
            };
            comment_ranges.push((start_off, body_end, true));
            let body = src[body_start..body_end].trim();
            if let Some(dir) = parse_doc_directive(body, sp)? {
                if let DocDirective::Schema(p) = &dir {
                    if !seen_sql_tok {
                        leading_schemas.push((p.clone(), sp));
                    } else {
                        return Err(Error::new(
                            "'-- schema:' は .sql ファイルの先頭コメントに記述してください",
                        )
                        .at(sp));
                    }
                } else {
                    tokens.push(SqlToken {
                        tok: SqlTok::Doc(dir),
                        span: sp,
                        byte_start: start_off,
                        byte_end: body_end,
                    });
                }
            }
            continue;
        }

        // ブロックコメント `/* ... */`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start_off = i;
            let start_pos = make_pos(line, col, i);
            i += 2;
            col += 2;
            let mut closed = false;
            while i + 1 < len {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    col += 2;
                    closed = true;
                    break;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                    col = 1;
                    i += 1;
                } else {
                    let ch = src[i..].chars().next().unwrap_or(' ');
                    i += ch.len_utf8();
                    col += 1;
                }
            }
            if !closed {
                return Err(
                    Error::new("閉じられていないブロックコメント '/*' です").at(Span {
                        source: source_id,
                        start: start_pos,
                        end: make_pos(line, col, i),
                    }),
                );
            }
            comment_ranges.push((start_off, i, false));
            continue;
        }

        seen_sql_tok = true;
        let start_off = i;
        let start_pos = make_pos(line, col, i);

        // 16進 BLOB リテラル `X'...'` / `x'...'`
        if (b == b'X' || b == b'x') && i + 1 < len && bytes[i + 1] == b'\'' {
            i += 2;
            col += 2;
            let hex_start = i;
            while i < len && bytes[i] != b'\'' {
                if bytes[i] == b'\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += 1;
            }
            if i >= len {
                return Err(
                    Error::new("閉じられていない BLOB リテラル X'...' です").at(Span {
                        source: source_id,
                        start: start_pos,
                        end: make_pos(line, col, i),
                    }),
                );
            }
            let hex_str = &src[hex_start..i];
            i += 1;
            col += 1;
            let sp = Span {
                source: source_id,
                start: start_pos,
                end: make_pos(line, col, i),
            };
            let _ = decode_hex_blob(hex_str, sp)?;
            tokens.push(SqlToken {
                tok: SqlTok::Blob,
                span: sp,
                byte_start: start_off,
                byte_end: i,
            });
            continue;
        }

        // 文字列リテラル `'...'`（`''` エスケープ対応）
        if b == b'\'' {
            i += 1;
            col += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < len {
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        s.push('\'');
                        i += 2;
                        col += 2;
                        continue;
                    }
                    i += 1;
                    col += 1;
                    closed = true;
                    break;
                }
                let ch = src[i..].chars().next().unwrap_or(' ');
                s.push(ch);
                i += ch.len_utf8();
                if ch == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
            }
            let sp = Span {
                source: source_id,
                start: start_pos,
                end: make_pos(line, col, i),
            };
            if !closed {
                return Err(Error::new("閉じられていない SQL 文字列リテラルです").at(sp));
            }
            tokens.push(SqlToken {
                tok: SqlTok::Str(s),
                span: sp,
                byte_start: start_off,
                byte_end: i,
            });
            continue;
        }

        // クォート識別子 `"..."`, `` `...` ``, `[...]`
        if matches!(b, b'"' | b'`' | b'[') {
            let closer = if b == b'[' { b']' } else { b };
            i += 1;
            col += 1;
            let mut ident = String::new();
            let mut closed = false;
            while i < len {
                if bytes[i] == closer {
                    if closer != b']' && i + 1 < len && bytes[i + 1] == closer {
                        ident.push(closer as char);
                        i += 2;
                        col += 2;
                        continue;
                    }
                    i += 1;
                    col += 1;
                    closed = true;
                    break;
                }
                let ch = src[i..].chars().next().unwrap_or(' ');
                ident.push(ch);
                i += ch.len_utf8();
                if ch == '\n' {
                    line += 1;
                    col += 1;
                } else {
                    col += 1;
                }
            }
            let sp = Span {
                source: source_id,
                start: start_pos,
                end: make_pos(line, col, i),
            };
            if !closed || ident.is_empty() {
                return Err(Error::new("不正なクォート識別子です").at(sp));
            }
            tokens.push(SqlToken {
                tok: SqlTok::QuotedIdent(ident),
                span: sp,
                byte_start: start_off,
                byte_end: i,
            });
            continue;
        }

        // 名前付きプレースホルダ `:name`, `@name`, `$name`
        if matches!(b, b':' | b'@' | b'$')
            && i + 1 < len
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
        {
            i += 1;
            col += 1;
            let name_start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
                col += 1;
            }
            let name = src[name_start..i].to_string();
            let sp = Span {
                source: source_id,
                start: start_pos,
                end: make_pos(line, col, i),
            };
            tokens.push(SqlToken {
                tok: SqlTok::Bind(BindKind::Named(name)),
                span: sp,
                byte_start: start_off,
                byte_end: i,
            });
            continue;
        }

        // 位置プレースホルダ `?` / `?123`
        if b == b'?' {
            i += 1;
            col += 1;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
                col += 1;
            }
            let sp = Span {
                source: source_id,
                start: start_pos,
                end: make_pos(line, col, i),
            };
            tokens.push(SqlToken {
                tok: SqlTok::Bind(BindKind::Positional),
                span: sp,
                byte_start: start_off,
                byte_end: i,
            });
            continue;
        }

        // 数値リテラル
        if b.is_ascii_digit() || (b == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            let mut is_float = b == b'.';
            if b == b'.' {
                i += 1;
                col += 1;
            }
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
                col += 1;
            }
            if !is_float && i < len && bytes[i] == b'.' {
                is_float = true;
                i += 1;
                col += 1;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                    col += 1;
                }
            }
            if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
                is_float = true;
                i += 1;
                col += 1;
                if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                    col += 1;
                }
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                    col += 1;
                }
            }
            let sp = Span {
                source: source_id,
                start: start_pos,
                end: make_pos(line, col, i),
            };
            let raw_num = &src[start_off..i];
            let tok = if is_float {
                let v = raw_num.parse::<f64>().map_err(|_| {
                    Error::new(format!("不正な浮動小数点リテラル '{raw_num}' です")).at(sp)
                })?;
                SqlTok::Float(v)
            } else {
                let v = raw_num.parse::<i64>().map_err(|_| {
                    Error::new(format!("64ビット範囲外の整数リテラル '{raw_num}' です")).at(sp)
                })?;
                SqlTok::Int(v)
            };
            tokens.push(SqlToken {
                tok,
                span: sp,
                byte_start: start_off,
                byte_end: i,
            });
            continue;
        }

        // 識別子・キーワード
        if b.is_ascii_alphabetic() || b == b'_' {
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
                col += 1;
            }
            let sp = Span {
                source: source_id,
                start: start_pos,
                end: make_pos(line, col, i),
            };
            tokens.push(SqlToken {
                tok: SqlTok::Ident(src[start_off..i].to_string()),
                span: sp,
                byte_start: start_off,
                byte_end: i,
            });
            continue;
        }

        // 2文字演算子
        let two = if i + 1 < len {
            match (b, bytes[i + 1]) {
                (b'|', b'|') => Some("||"),
                (b'<', b'>') => Some("<>"),
                (b'!', b'=') => Some("!="),
                (b'<', b'=') => Some("<="),
                (b'>', b'=') => Some(">="),
                (b'=', b'=') => Some("=="),
                _ => None,
            }
        } else {
            None
        };
        if let Some(p) = two {
            i += 2;
            col += 2;
            tokens.push(SqlToken {
                tok: SqlTok::Punct(p),
                span: Span {
                    source: source_id,
                    start: start_pos,
                    end: make_pos(line, col, i),
                },
                byte_start: start_off,
                byte_end: i,
            });
            continue;
        }

        // 1文字記号
        let one = match b {
            b'(' => Some("("),
            b')' => Some(")"),
            b',' => Some(","),
            b';' => Some(";"),
            b'.' => Some("."),
            b'=' => Some("="),
            b'<' => Some("<"),
            b'>' => Some(">"),
            b'+' => Some("+"),
            b'-' => Some("-"),
            b'*' => Some("*"),
            b'/' => Some("/"),
            b'%' => Some("%"),
            _ => None,
        };
        if let Some(p) = one {
            i += 1;
            col += 1;
            tokens.push(SqlToken {
                tok: SqlTok::Punct(p),
                span: Span {
                    source: source_id,
                    start: start_pos,
                    end: make_pos(line, col, i),
                },
                byte_start: start_off,
                byte_end: i,
            });
            continue;
        }

        let ch = src[i..].chars().next().unwrap_or('?');
        return Err(
            Error::new(format!("SQL 内に予期しない文字 '{ch}' があります")).at(Span {
                source: source_id,
                start: start_pos,
                end: make_pos(line, col + 1, i + ch.len_utf8()),
            }),
        );
    }

    let eof_pos = make_pos(line, col, len);
    tokens.push(SqlToken {
        tok: SqlTok::Eof,
        span: Span {
            source: source_id,
            start: eof_pos,
            end: eof_pos,
        },
        byte_start: len,
        byte_end: len,
    });

    Ok(LexedSql {
        tokens,
        comment_ranges,
        leading_schemas,
    })
}

fn parse_doc_directive(body: &str, span: Span) -> R<Option<DocDirective>> {
    if let Some(rest) = body.strip_prefix("schema:") {
        let p = rest.trim();
        if p.is_empty() {
            return Err(Error::new("'-- schema:' にパスが指定されていません").at(span));
        }
        return Ok(Some(DocDirective::Schema(p.to_string())));
    }
    if let Some(rest) = body.strip_prefix("struct:") {
        let name = rest.trim();
        if !is_valid_hibana_ident(name) {
            return Err(
                Error::new(format!("'-- struct:' の構造体名 '{name}' が不正です")).at(span),
            );
        }
        return Ok(Some(DocDirective::Struct(name.to_string())));
    }
    if let Some(rest) = body.strip_prefix("row:") {
        let name = rest.trim();
        if !is_valid_hibana_ident(name) {
            return Err(Error::new(format!("'-- row:' の構造体名 '{name}' が不正です")).at(span));
        }
        return Ok(Some(DocDirective::Row(name.to_string())));
    }
    if let Some(rest) = body.strip_prefix("name:") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() != 2 {
            return Err(Error::new(
                "'-- name:' は '-- name: <関数名> :<one|many|exec|scalar>' の形式で指定してください",
            )
            .at(span));
        }
        let fn_name = parts[0];
        if !is_valid_hibana_ident(fn_name) {
            return Err(Error::new(format!("クエリ関数名 '{fn_name}' が不正です")).at(span));
        }
        let mode = match parts[1] {
            ":one" => QueryMode::One,
            ":many" => QueryMode::Many,
            ":exec" => QueryMode::Exec,
            ":scalar" => QueryMode::Scalar,
            other => {
                return Err(Error::new(format!(
                    "不正なクエリモード '{other}' です（:one, :many, :exec, :scalar のいずれかを指定してください）"
                ))
                .at(span));
            }
        };
        return Ok(Some(DocDirective::Name(fn_name.to_string(), mode)));
    }
    if let Some(rest) = body.strip_prefix("param:") {
        let trimmed = rest.trim();
        let Some(split_idx) = trimmed.find(char::is_whitespace) else {
            return Err(Error::new(
                "'-- param:' は '-- param: <引数名> <型>' の形式で指定してください",
            )
            .at(span));
        };
        let pname = trimmed[..split_idx].trim();
        let pty = trimmed[split_idx..].trim();
        if !is_valid_hibana_ident(pname) || pty.is_empty() {
            return Err(Error::new(
                "'-- param:' は '-- param: <引数名> <型>' の形式で指定してください",
            )
            .at(span));
        }
        return Ok(Some(DocDirective::Param(
            pname.to_string(),
            pty.to_string(),
        )));
    }
    Ok(None)
}

fn decode_hex_blob(hex_str: &str, span: Span) -> R<Vec<u8>> {
    if !hex_str.len().is_multiple_of(2) {
        return Err(
            Error::new("BLOB リテラル X'...' の16進桁数は偶数である必要があります").at(span),
        );
    }
    let mut out = Vec::with_capacity(hex_str.len() / 2);
    let bytes = hex_str.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_val(bytes[i]).ok_or_else(|| {
            Error::new("BLOB リテラル X'...' に不正な16進文字が含まれています").at(span)
        })?;
        let lo = hex_val(bytes[i + 1]).ok_or_else(|| {
            Error::new("BLOB リテラル X'...' に不正な16進文字が含まれています").at(span)
        })?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Ok(out)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn is_valid_hibana_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
