//! `file://` URI 変換および `hibana_span::Pos` (UTF-8) <-> LSP `Position` (UTF-16) 相互変換。

use hibana_hir::normalize_path;
use hibana_span::{Pos, Span};
use std::path::{Path, PathBuf};

pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let raw_path = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(raw_path)?;
    let bytes = decoded.as_bytes();
    let adjusted = if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        &decoded[1..]
    } else {
        decoded.as_str()
    };
    Some(normalize_path(Path::new(adjusted)))
}

pub fn path_to_file_uri(path: &Path) -> String {
    let norm = normalize_path(path);
    let raw = norm.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !raw.starts_with('/') {
        out.push('/');
    }
    for (idx, b) in raw.bytes().enumerate() {
        let is_unreserved = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/')
            || (b == b':' && idx <= 2);
        if is_unreserved {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// UTF-8 ソース文字列の行頭バイトオフセット索引（UTF-16 コード単位列変換対応）。
#[derive(Debug, Clone)]
pub struct LineIndex {
    line_starts: Vec<u32>,
    text_len: u32,
}

impl LineIndex {
    pub fn new(src: &str) -> Self {
        let mut line_starts = vec![0u32];
        for (idx, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push((idx + 1) as u32);
            }
        }
        Self {
            line_starts,
            text_len: src.len() as u32,
        }
    }

    pub fn line_count(&self) -> u32 {
        self.line_starts.len() as u32
    }

    /// 0 始まり `(line, utf16_character)` を UTF-8 バイトオフセットへ変換する。
    pub fn lsp_to_byte_offset(&self, src: &str, line0: u32, utf16_col0: u32) -> u32 {
        if self.line_starts.is_empty() {
            return 0;
        }
        let li = (line0 as usize).min(self.line_starts.len() - 1);
        let start = self.line_starts[li] as usize;
        let end = self
            .line_starts
            .get(li + 1)
            .map(|&v| v as usize)
            .unwrap_or(src.len());
        let line_slice = &src[start..end];

        let mut utf16_acc = 0u32;
        let mut byte_off = start;
        for ch in line_slice.chars() {
            if matches!(ch, '\n' | '\r') || utf16_acc >= utf16_col0 {
                break;
            }
            utf16_acc += ch.len_utf16() as u32;
            byte_off += ch.len_utf8();
        }
        byte_off as u32
    }

    /// UTF-8 バイトオフセットを 0 始まり `(line, utf16_character)` へ変換する。
    pub fn byte_offset_to_lsp(&self, src: &str, byte_off: u32) -> (u32, u32) {
        let clamped = byte_off.min(self.text_len) as usize;
        let li = match self.line_starts.binary_search(&(clamped as u32)) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts[li] as usize;
        let prefix = &src[line_start..clamped];
        let utf16_col: u32 = prefix.chars().map(|c| c.len_utf16() as u32).sum();
        (li as u32, utf16_col)
    }

    pub fn pos_to_byte_offset(&self, src: &str, pos: Pos) -> u32 {
        if pos.line == 0 {
            return 0;
        }
        if pos.offset > 0 || (pos.line == 1 && pos.column <= 1) {
            return pos.offset.min(self.text_len);
        }
        let li = (pos.line.saturating_sub(1) as usize).min(self.line_starts.len() - 1);
        let start = self.line_starts[li] as usize;
        let target_chars = pos.column.saturating_sub(1) as usize;
        let mut off = start;
        for (idx, ch) in src[start..].chars().enumerate() {
            if idx >= target_chars || ch == '\n' {
                break;
            }
            off += ch.len_utf8();
        }
        off as u32
    }

    /// `Span` を LSP `Range` `((start_line, start_utf16), (end_line, end_utf16))` へ変換する。
    pub fn span_to_lsp_range(
        &self,
        src: &str,
        span: Span,
        widen_point: bool,
    ) -> ((u32, u32), (u32, u32)) {
        if span.start.line == 0 {
            return ((0, 0), (0, 0));
        }
        let s_off = self.pos_to_byte_offset(src, span.start);
        let mut e_off = self.pos_to_byte_offset(src, span.end).max(s_off);
        if widen_point && e_off == s_off && (s_off as usize) < src.len() {
            let rest = &src[s_off as usize..];
            let mut adv = 0usize;
            for (idx, ch) in rest.chars().enumerate() {
                if matches!(ch, '\n' | '\r') {
                    break;
                }
                if idx == 0 {
                    adv += ch.len_utf8();
                    if !(ch.is_alphanumeric() || ch == '_') {
                        break;
                    }
                } else if ch.is_alphanumeric() || ch == '_' {
                    adv += ch.len_utf8();
                } else {
                    break;
                }
            }
            e_off = s_off + adv as u32;
        }
        (
            self.byte_offset_to_lsp(src, s_off),
            self.byte_offset_to_lsp(src, e_off),
        )
    }
}
