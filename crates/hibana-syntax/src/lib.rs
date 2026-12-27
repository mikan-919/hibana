//! 字句解析と構文解析（Surface AST・衛生マクロ展開・フォーマッタ）。

use hibana_span::{R, SourceId};

pub mod ast;
pub mod doc;
pub mod fmt;
pub mod lexer;
pub mod macro_check;
pub mod macro_eval;
pub mod macro_match;
pub mod macro_pat;
pub mod parser;

pub use ast::{
    BinaryOp, Block, CapabilityDecl, CapabilityOpDecl, EnumDecl, EnumVariantDecl, Expr, ExprKind,
    ExternBlockDecl, ExternFnDecl, FnDecl, ForIter, GenericKind, GenericParam, ImplDecl,
    ImplMethodDecl, Item, MacroDecl, MacroTarget, MatchArm, Pat, PatKind, Program, PropagateMap,
    QuoteItem, Stmt, StructDecl, SyntaxDecl, TemplatePart, TestBody, TestDecl, TestSuiteEntry,
    TraitBound, TraitDecl, TraitMethodDecl, TypeAliasDecl, TypeExpr, TypeExprKind, UnaryOp,
    UseDecl, UseSelection, VerifyDecl, WithOpArm, WithProvision, WithReq,
};
pub use doc::{MacroDocDef, MacroExpansionTrace};

/// ソース文字列を構文解析し、不変の Surface AST を返す（`SourceId(0)`）。
pub fn parse(src: &str) -> R<Program> {
    parse_with_source(src, SourceId(0))
}

/// 指定した `SourceId` を付与してソース文字列を構文解析する。
pub fn parse_with_source(src: &str, source_id: SourceId) -> R<Program> {
    let tokens = lexer::lex_with_source(src, source_id)?;
    parser::parse_tokens(&tokens)
}

/// ソース文字列を決定論的に整形する。
pub fn format_source(src: &str) -> R<String> {
    fmt::format(src)
}
