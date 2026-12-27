//! LSP JSON-RPC 2.0 `Content-Length` ストリームフレーミング。

use super::json::Json;
use std::io::{self, BufRead, Write};

/// `Content-Length: <N>\r\n\r\n` フレームから 1 メッセージを読み取る。EOF 時は `Ok(None)`。
pub fn read_rpc_message<R: BufRead>(reader: &mut R) -> io::Result<Option<Json>> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    let mut saw_header = false;

    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            if !saw_header {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "LSP ヘッダ途中で EOF に達しました",
            ));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if saw_header {
                break;
            }
            continue;
        }
        saw_header = true;
        if let Some((name, val)) = trimmed.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            let parsed = val.trim().parse::<usize>().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "不正な Content-Length 値です")
            })?;
            content_length = Some(parsed);
        }
    }

    let len = content_length.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Content-Length ヘッダがありません",
        )
    })?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    let text = std::str::from_utf8(&buf).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "LSP 本文が UTF-8 ではありません",
        )
    })?;
    let msg = Json::parse(text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(msg))
}

/// JSON メッセージを `Content-Length` ヘッダ付きで書き出してフラッシュする。
pub fn write_rpc_message<W: Write>(writer: &mut W, msg: &Json) -> io::Result<()> {
    let body = msg.to_json_string();
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(body.as_bytes())?;
    writer.flush()
}
