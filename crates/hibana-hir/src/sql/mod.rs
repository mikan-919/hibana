//! ネイティブ `.sql` モジュールローダ統合エントリポイントと DDL スキーマ自動発見。

mod analyze;
mod analyze_call;
mod analyze_expr;
mod ast;
mod check_refine;
mod lexer;
mod lower_ast;
mod lower_struct;
mod parser;
mod parser_expr;
mod parser_query;
mod schema;
mod table_check_refine;

use crate::ModuleId;
use crate::vfs::{FileOverlays, normalize_path, vfs_is_file, vfs_read_to_string, vfs_resolve_file};
use analyze::analyze_query_stmt;
use ast::SqlStmt;
use hibana_span::{Error, Pos, R, SourceFile, SourceId, Span};
use hibana_syntax::Program;
use hibana_syntax::lexer::SyntaxContext;
use lexer::lex_sql;
use lower_ast::build_sql_module_program;
use parser::parse_sql_document;
use schema::SchemaCatalog;
use std::fs;
use std::path::{Path, PathBuf};

/// `.sql` ファイル（および関連する `schema.sql` / `migrations/*.sql`）を直接解析・型検査し、
/// ディスク上に一切の中間生成物を作らずインメモリの型付き `Program` AST へ変換する。
pub(crate) fn compile_sql_module(
    sql_path: &Path,
    sql_text: &str,
    mod_id: ModuleId,
    main_source_id: SourceId,
    sources: &mut Vec<SourceFile>,
    overlays: &FileOverlays,
) -> R<Program> {
    let lexed = lex_sql(sql_text, main_source_id).map_err(|e| e.with_sources(sources))?;
    let main_stmts = parse_sql_document(sql_text, &lexed).map_err(|e| e.with_sources(sources))?;

    let sql_canon = vfs_resolve_file(sql_path, overlays).or_else(|| Some(normalize_path(sql_path)));
    let base_dir = sql_canon
        .as_deref()
        .and_then(Path::parent)
        .or_else(|| sql_path.parent())
        .unwrap_or_else(|| Path::new("."));

    let external_ddl_files = discover_external_schema_files(
        base_dir,
        sql_canon.as_deref(),
        &lexed.leading_schemas,
        sources,
        overlays,
    )?;

    let mut catalog = SchemaCatalog::default();

    // 1. 発見された外部スキーマ / マイグレーション DDL を順番に再生
    for ddl_path in external_ddl_files {
        let ddl_text = vfs_read_to_string(&ddl_path, overlays).map_err(|e| {
            Error::new(format!(
                "SQL スキーマファイルを読めません ({}): {e}",
                ddl_path.display()
            ))
        })?;
        let display_name = ddl_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("schema.sql")
            .to_string();
        let ddl_sid = SourceId(sources.len() as u32);
        sources.push(SourceFile {
            id: ddl_sid,
            name: display_name,
            path: Some(normalize_path(&ddl_path)),
        });
        let ddl_lexed = lex_sql(&ddl_text, ddl_sid).map_err(|e| e.with_sources(sources))?;
        let ddl_stmts =
            parse_sql_document(&ddl_text, &ddl_lexed).map_err(|e| e.with_sources(sources))?;
        for stmt in &ddl_stmts {
            catalog
                .replay_ddl(stmt)
                .map_err(|e| e.with_sources(sources))?;
        }
    }

    // 2. 対象 `.sql` ファイル自身の内部に含まれる DDL を再生しつつ、クエリ文を収集
    let mut query_stmts = Vec::new();
    let mut has_own_ddl = false;
    for stmt in &main_stmts {
        match stmt {
            SqlStmt::Query(q) => query_stmts.push(q),
            ddl => {
                has_own_ddl = true;
                catalog
                    .replay_ddl(ddl)
                    .map_err(|e| e.with_sources(sources))?;
            }
        }
    }

    // 3. 全クエリのスコープ解決・静的型検査・バインド引数型推論
    let ctx = SyntaxContext {
        origin_mod: mod_id.0,
        mark: 0,
    };
    let mut analyzed_queries = Vec::with_capacity(query_stmts.len());
    for q in query_stmts {
        let analyzed = analyze_query_stmt(&catalog, q, ctx).map_err(|e| e.with_sources(sources))?;
        analyzed_queries.push(analyzed);
    }

    let mod_span = Span {
        source: main_source_id,
        start: Pos {
            line: 1,
            column: 1,
            offset: 0,
        },
        end: Pos {
            line: 1,
            column: 1,
            offset: 0,
        },
    };
    build_sql_module_program(&catalog, &analyzed_queries, has_own_ddl, ctx, mod_span)
        .map_err(|e| e.with_sources(sources))
}

fn discover_external_schema_files(
    base_dir: &Path,
    self_canon: Option<&Path>,
    explicit_directives: &[(String, Span)],
    sources: &[SourceFile],
    overlays: &FileOverlays,
) -> R<Vec<PathBuf>> {
    let mut files = Vec::new();
    let is_self = |cand: &Path| -> bool {
        match self_canon {
            Some(me) => me == normalize_path(cand).as_path(),
            None => false,
        }
    };

    if !explicit_directives.is_empty() {
        for (rel, sp) in explicit_directives {
            let target = base_dir.join(rel);
            if !target.exists() && !vfs_is_file(&target, overlays) {
                return Err(Error::new(format!(
                    "'-- schema: {rel}' で指定されたパスが見つかりません"
                ))
                .at(*sp)
                .with_sources(sources));
            }
            if target.is_dir() {
                let dir_sqls = collect_sorted_sql_files_in_dir(&target)
                    .map_err(|e| e.at(*sp).with_sources(sources))?;
                for f in dir_sqls {
                    if !is_self(&f) {
                        files.push(f);
                    }
                }
            } else if !is_self(&target) {
                files.push(target);
            }
        }
        return Ok(files);
    }

    // `-- schema:` 指定がない場合:
    // (a) 同ディレクトリまたは親ディレクトリに `schema.sql` があれば適用
    let same_schema = base_dir.join("schema.sql");
    if vfs_is_file(&same_schema, overlays) {
        if !is_self(&same_schema) {
            files.push(same_schema);
        }
        return Ok(files);
    }
    if let Some(parent) = base_dir.parent() {
        let parent_schema = parent.join("schema.sql");
        if vfs_is_file(&parent_schema, overlays) {
            if !is_self(&parent_schema) {
                files.push(parent_schema);
            }
            return Ok(files);
        }
    }

    // (b) なければ同ディレクトリまたは親ディレクトリの `migrations/*.sql` を辞書順適用
    let same_mig = base_dir.join("migrations");
    if same_mig.is_dir() {
        let migs = collect_sorted_sql_files_in_dir(&same_mig)?;
        if !migs.is_empty() {
            for f in migs {
                if !is_self(&f) {
                    files.push(f);
                }
            }
            return Ok(files);
        }
    }
    if let Some(parent) = base_dir.parent() {
        let parent_mig = parent.join("migrations");
        if parent_mig.is_dir() {
            let migs = collect_sorted_sql_files_in_dir(&parent_mig)?;
            for f in migs {
                if !is_self(&f) {
                    files.push(f);
                }
            }
        }
    }

    Ok(files)
}

fn collect_sorted_sql_files_in_dir(dir: &Path) -> R<Vec<PathBuf>> {
    let entries = fs::read_dir(dir).map_err(|e| {
        Error::new(format!(
            "マイグレーションディレクトリを読めません ({}): {e}",
            dir.display()
        ))
    })?;
    let mut paths = Vec::new();
    for ent in entries {
        let ent = ent.map_err(|e| Error::new(format!("ディレクトリ走査エラー: {e}")))?;
        let p = ent.path();
        if p.is_file()
            && p.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("sql"))
        {
            paths.push(p);
        }
    }
    paths.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    Ok(paths)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlIdeTokenKind {
    Keyword,
    Type,
    Identifier,
    Number,
    String,
    Parameter,
    Directive,
    Comment,
    Operator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SqlIdeToken {
    pub byte_start: usize,
    pub byte_end: usize,
    pub kind: SqlIdeTokenKind,
}

/// LSP `semanticTokens` 用に SQL ソースをトークン列（コメント・注釈含むバイト区間順）へ分解する。
pub fn lex_sql_for_ide(src: &str) -> Vec<SqlIdeToken> {
    let Ok(lexed) = lex_sql(src, SourceId(0)) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(lexed.tokens.len() + lexed.comment_ranges.len());
    let mut doc_ranges = Vec::new();
    for t in &lexed.tokens {
        let kind = match &t.tok {
            lexer::SqlTok::Doc(_) => {
                doc_ranges.push((t.byte_start, t.byte_end));
                SqlIdeTokenKind::Directive
            }
            lexer::SqlTok::Bind(_) => SqlIdeTokenKind::Parameter,
            lexer::SqlTok::Int(_) | lexer::SqlTok::Float(_) => SqlIdeTokenKind::Number,
            lexer::SqlTok::Str(_) | lexer::SqlTok::Blob => SqlIdeTokenKind::String,
            lexer::SqlTok::QuotedIdent(_) => SqlIdeTokenKind::Identifier,
            lexer::SqlTok::Punct(_) => SqlIdeTokenKind::Operator,
            lexer::SqlTok::Ident(w) => classify_sql_word(w),
            lexer::SqlTok::Eof => continue,
        };
        if t.byte_end > t.byte_start {
            out.push(SqlIdeToken {
                byte_start: t.byte_start,
                byte_end: t.byte_end,
                kind,
            });
        }
    }
    for &(cs, ce, _) in &lexed.comment_ranges {
        if ce > cs && !doc_ranges.iter().any(|&(ds, de)| cs == ds && ce == de) {
            out.push(SqlIdeToken {
                byte_start: cs,
                byte_end: ce,
                kind: SqlIdeTokenKind::Comment,
            });
        }
    }
    out.sort_by_key(|t| t.byte_start);
    out
}

fn classify_sql_word(w: &str) -> SqlIdeTokenKind {
    let up = w.to_ascii_uppercase();
    match up.as_str() {
        "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TINYINT" | "BOOL" | "BOOLEAN" | "REAL"
        | "FLOAT" | "DOUBLE" | "NUMERIC" | "DECIMAL" | "TEXT" | "VARCHAR" | "CHAR" | "CLOB"
        | "UUID" | "TIMESTAMP" | "DATETIME" | "DATE" | "BLOB" | "BYTEA" => SqlIdeTokenKind::Type,
        "SELECT" | "FROM" | "WHERE" | "INSERT" | "INTO" | "VALUES" | "UPDATE" | "SET"
        | "DELETE" | "RETURNING" | "CREATE" | "ALTER" | "DROP" | "TABLE" | "INDEX" | "UNIQUE"
        | "PRIMARY" | "KEY" | "FOREIGN" | "REFERENCES" | "NOT" | "NULL" | "CHECK" | "DEFAULT"
        | "AUTOINCREMENT" | "IF" | "EXISTS" | "ADD" | "COLUMN" | "RENAME" | "TO" | "JOIN"
        | "INNER" | "LEFT" | "OUTER" | "CROSS" | "ON" | "AS" | "AND" | "OR" | "IN" | "IS"
        | "BETWEEN" | "LIKE" | "GLOB" | "ORDER" | "BY" | "ASC" | "DESC" | "GROUP" | "HAVING"
        | "LIMIT" | "OFFSET" | "DISTINCT" | "ALL" | "UNION" | "CASE" | "WHEN" | "THEN" | "ELSE"
        | "END" | "CAST" | "TRUE" | "FALSE" | "CONFLICT" | "DO" | "NOTHING" => {
            SqlIdeTokenKind::Keyword
        }
        _ => SqlIdeTokenKind::Identifier,
    }
}
