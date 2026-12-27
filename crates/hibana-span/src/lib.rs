//! ソース位置・ファイル情報・診断エラー。

use std::fmt;
use std::path::PathBuf;

/// ソースファイルの識別子（0 はエントリモジュール）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SourceId(pub u32);

/// ソースファイルのメタデータ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub id: SourceId,
    pub name: String,
    pub path: Option<PathBuf>,
}

/// ソース上の位置。行と列は 1 から数える。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pos {
    pub line: u32,
    pub column: u32,
    pub offset: u32,
}

/// ソース上の区間。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub source: SourceId,
    pub start: Pos,
    pub end: Pos,
}

impl Span {
    /// 2 つの区間を包む区間を返す。
    pub fn merge(self, other: Self) -> Self {
        if self.start.line == 0 {
            return other;
        }
        if other.start.line == 0 {
            return self;
        }
        let start = if self.source != other.source || self.start.offset <= other.start.offset {
            self.start
        } else {
            other.start
        };
        let end = if self.source == other.source && other.end.offset > self.end.offset {
            other.end
        } else {
            self.end
        };
        Self {
            source: self.source,
            start,
            end,
        }
    }
}

/// コンパイル時または実行時の位置付きエラー。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub msg: String,
    pub span: Option<Span>,
    pub file_name: Option<Box<str>>,
    pub source_path: Option<PathBuf>,
    pub help: Option<Box<str>>,
}

pub type R<T> = Result<T, Error>;

impl Error {
    pub fn new(msg: impl Into<String>) -> Self {
        Self {
            msg: msg.into(),
            span: None,
            file_name: None,
            source_path: None,
            help: None,
        }
    }

    /// 位置がまだ無ければ付ける。内側の式の位置を優先する。
    pub fn at(mut self, span: Span) -> Self {
        if self.span.is_none() && span.start.line > 0 {
            self.span = Some(span);
        }
        self
    }

    /// ソースファイル一覧からエラー発生ファイル名と実パスを解決する。
    pub fn with_sources(mut self, sources: &[SourceFile]) -> Self {
        if let Some(sp) = self.span
            && let Some(sf) = sources.iter().find(|f| f.id == sp.source)
        {
            if self.file_name.is_none() && !sf.name.is_empty() {
                self.file_name = Some(sf.name.clone().into_boxed_str());
            }
            if self.source_path.is_none() {
                self.source_path = sf.path.clone();
            }
        }
        self
    }

    /// 直し方の提案を付ける。
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        if self.help.is_none() {
            self.help = Some(help.into().into_boxed_str());
        }
        self
    }

    /// 行番号（および別モジュールの場合はファイル名）付きの文字列表現を返す。
    pub fn render(&self) -> String {
        match (&self.file_name, self.span) {
            (Some(fname), Some(s)) if s.start.line > 0 && s.source.0 > 0 => {
                format!("{fname}: 行 {}: {}", s.start.line, self.msg)
            }
            (_, Some(s)) if s.start.line > 0 => format!("行 {}: {}", s.start.line, self.msg),
            _ => self.msg.clone(),
        }
    }
}

impl From<String> for Error {
    fn from(msg: String) -> Self {
        Self::new(msg)
    }
}

impl From<&str> for Error {
    fn from(msg: &str) -> Self {
        Self::new(msg)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render())
    }
}

impl std::error::Error for Error {}
