//! 純 Rust SQL フロントエンドの構文木（DDL・クエリ・式・アノテーション）。

use hibana_span::{Error, R, Span};

/// SQL カラムの基底型（Hibana 型への 1 対 1 マッピング元）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SqlBaseType {
    Int,
    Bool,
    Float,
    Text,
    Blob,
}

impl SqlBaseType {
    pub(crate) fn hibana_type_name(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Bool => "bool",
            Self::Float => "float",
            Self::Text => "String",
            Self::Blob => "Vec<Byte>",
        }
    }

    pub(crate) fn is_numeric(self) -> bool {
        matches!(self, Self::Int | Self::Float)
    }

    /// SQL 型名トークン列（例: `["INTEGER"]`, `["DOUBLE", "PRECISION"]`, `["VARCHAR"]`）を基底型へ解決する。
    pub(crate) fn from_sql_words(words: &[String], span: Span) -> R<Self> {
        if words.is_empty() {
            return Err(Error::new("SQL カラムの型指定が必要です").at(span));
        }
        let joined = words
            .iter()
            .map(|w| w.to_ascii_uppercase())
            .collect::<Vec<_>>()
            .join(" ");
        let first = words[0].to_ascii_uppercase();
        match joined.as_str() {
            "DOUBLE PRECISION" => return Ok(Self::Float),
            "CHARACTER VARYING" | "NATIONAL CHARACTER" | "NATIVE CHARACTER" => {
                return Ok(Self::Text);
            }
            _ => {}
        }
        match first.as_str() {
            "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TINYINT" | "MEDIUMINT" | "INT2"
            | "INT4" | "INT8" => Ok(Self::Int),
            "BOOL" | "BOOLEAN" => Ok(Self::Bool),
            "REAL" | "FLOAT" | "DOUBLE" | "NUMERIC" | "DECIMAL" => Ok(Self::Float),
            "TEXT" | "VARCHAR" | "CHAR" | "CHARACTER" | "NVARCHAR" | "NCHAR" | "CLOB" | "UUID"
            | "TIMESTAMP" | "DATETIME" | "DATE" | "TIME" | "JSON" => Ok(Self::Text),
            "BLOB" | "BYTEA" | "BINARY" | "VARBINARY" => Ok(Self::Blob),
            _ => Err(Error::new(format!("未対応の SQL カラム型 '{joined}' です")).at(span)),
        }
    }
}

/// `-- name: <fn_name> :<mode>` の実行モード。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueryMode {
    One,
    Many,
    Exec,
    Scalar,
}

/// 文直前の構造化コメント（`-- struct:`, `-- name:`, `-- row:`, `-- param:`）。
#[derive(Debug, Clone, Default)]
pub(crate) struct StmtAnnotations {
    pub struct_name: Option<(String, Span)>,
    pub query_name: Option<(String, QueryMode, Span)>,
    pub row_name: Option<(String, Span)>,
    pub param_types: Vec<(String, String, Span)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BindKind {
    Named(String),
    Positional,
}

#[derive(Debug, Clone)]
pub(crate) struct BindToken {
    pub kind: BindKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub(crate) enum SqlStmt {
    CreateTable(CreateTableStmt),
    AlterTable(AlterTableStmt),
    DropTable {
        if_exists: bool,
        table: String,
        span: Span,
        raw_sql: String,
    },
    CreateIndex {
        table: String,
        table_span: Span,
        columns: Vec<(String, Span)>,
        raw_sql: String,
    },
    DropIndex {
        raw_sql: String,
    },
    Pragma {
        raw_sql: String,
    },
    Query(SqlQueryStmt),
}

#[derive(Debug, Clone)]
pub(crate) struct CreateTableStmt {
    pub if_not_exists: bool,
    pub name: String,
    pub name_span: Span,
    pub columns: Vec<SqlColumnDef>,
    pub pk_columns: Vec<(String, Span)>,
    pub table_checks: Vec<(SqlExpr, Span)>,
    pub annotations: StmtAnnotations,
    pub raw_sql: String,
}

#[derive(Debug, Clone)]
pub(crate) struct SqlColumnDef {
    pub name: String,
    pub span: Span,
    pub base_ty: SqlBaseType,
    pub not_null: bool,
    pub is_primary_key: bool,
    pub has_default: bool,
    pub checks: Vec<(SqlExpr, Span)>,
}

#[derive(Debug, Clone)]
pub(crate) struct AlterTableStmt {
    pub table: String,
    pub table_span: Span,
    pub action: AlterAction,
    pub raw_sql: String,
}

#[derive(Debug, Clone)]
pub(crate) enum AlterAction {
    AddColumn(Box<SqlColumnDef>),
    RenameColumn {
        old_name: String,
        old_span: Span,
        new_name: String,
        new_span: Span,
    },
    DropColumn {
        name: String,
        span: Span,
    },
    RenameTable {
        new_name: String,
        new_span: Span,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct CteDef {
    pub name: String,
    pub col_aliases: Vec<(String, Span)>,
    pub query: SelectStmt,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub(crate) struct SqlQueryStmt {
    pub annotations: StmtAnnotations,
    pub ctes: Vec<CteDef>,
    pub body: SqlQueryBody,
    pub rewritten_sql: String,
    pub binds: Vec<BindToken>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub(crate) enum SqlQueryBody {
    Select(Box<SelectStmt>),
    Insert(Box<InsertStmt>),
    Update(Box<UpdateStmt>),
    Delete(Box<DeleteStmt>),
}

#[derive(Debug, Clone)]
pub(crate) struct SelectStmt {
    pub items: Vec<SelectItem>,
    pub from: Option<FromClause>,
    pub where_expr: Option<SqlExpr>,
    pub group_by: Vec<SqlExpr>,
    pub having: Option<SqlExpr>,
    pub order_by: Vec<SqlExpr>,
    pub limit: Option<SqlExpr>,
    pub offset: Option<SqlExpr>,
    pub compound: Option<Box<SelectStmt>>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub(crate) enum SelectItem {
    Wildcard(Span),
    QualifiedWildcard(String, Span),
    Expr {
        expr: SqlExpr,
        alias: Option<(String, Span)>,
        raw_label: String,
        span: Span,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct FromClause {
    pub head: TableFactor,
    pub joins: Vec<JoinClause>,
}

#[derive(Debug, Clone)]
pub(crate) enum TableFactor {
    Table {
        name: String,
        alias: Option<String>,
        span: Span,
    },
    Subquery {
        query: Box<SelectStmt>,
        alias: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinKind {
    Inner,
    Left,
    Right,
    Full,
    Cross,
}

#[derive(Debug, Clone)]
pub(crate) enum JoinCond {
    None,
    On(SqlExpr),
    Using(Vec<(String, Span)>),
}

#[derive(Debug, Clone)]
pub(crate) struct JoinClause {
    pub kind: JoinKind,
    pub factor: TableFactor,
    pub cond: JoinCond,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub(crate) struct InsertStmt {
    pub table: String,
    pub table_span: Span,
    pub alias: Option<String>,
    pub columns: Option<Vec<(String, Span)>>,
    pub source: InsertSource,
    pub on_conflict: Option<OnConflictUpdate>,
    pub returning: Vec<SelectItem>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub(crate) enum InsertSource {
    Values(Vec<(Vec<SqlExpr>, Span)>),
    Select(Box<SelectStmt>),
}

#[derive(Debug, Clone)]
pub(crate) struct OnConflictUpdate {
    pub assignments: Vec<(String, Span, SqlExpr)>,
    pub where_expr: Option<SqlExpr>,
}

#[derive(Debug, Clone)]
pub(crate) struct UpdateStmt {
    pub table: String,
    pub table_span: Span,
    pub alias: Option<String>,
    pub assignments: Vec<(String, Span, SqlExpr)>,
    pub where_expr: Option<SqlExpr>,
    pub returning: Vec<SelectItem>,
}

#[derive(Debug, Clone)]
pub(crate) struct DeleteStmt {
    pub table: String,
    pub table_span: Span,
    pub alias: Option<String>,
    pub where_expr: Option<SqlExpr>,
    pub returning: Vec<SelectItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SqlUnaryOp {
    Neg,
    Pos,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SqlBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Like,
    Glob,
}

#[derive(Debug, Clone)]
pub(crate) struct SqlExpr {
    pub kind: SqlExprKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub(crate) enum SqlExprKind {
    Null,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Blob,
    Bind(usize),
    Col {
        table: Option<String>,
        name: String,
    },
    Unary {
        op: SqlUnaryOp,
        expr: Box<SqlExpr>,
    },
    Binary {
        op: SqlBinOp,
        lhs: Box<SqlExpr>,
        rhs: Box<SqlExpr>,
    },
    IsNull {
        expr: Box<SqlExpr>,
        negated: bool,
    },
    Between {
        expr: Box<SqlExpr>,
        low: Box<SqlExpr>,
        high: Box<SqlExpr>,
        negated: bool,
    },
    InList {
        expr: Box<SqlExpr>,
        list: Vec<SqlExpr>,
        negated: bool,
    },
    InSubquery {
        expr: Box<SqlExpr>,
        subquery: Box<SelectStmt>,
    },
    Exists {
        subquery: Box<SelectStmt>,
    },
    Call {
        name: String,
        distinct: bool,
        star: bool,
        args: Vec<SqlExpr>,
    },
    Cast {
        expr: Box<SqlExpr>,
        target_ty: SqlBaseType,
    },
    Case {
        operand: Option<Box<SqlExpr>>,
        branches: Vec<(SqlExpr, SqlExpr)>,
        else_expr: Option<Box<SqlExpr>>,
    },
    ScalarSubquery(Box<SelectStmt>),
}
