//! 埋め込み SQL ケイパビリティ標準ライブラリ（`std::sql`）。

pub const STD_SQL_SOURCE: &str = r#"
use std -> { Option, Result, Pair, Eq, Display }
use std::collections -> { Map }

pub type Byte = int[b -> 0 <= b && b <= 255]

pub enum SqlValue {
    Null,
    Int(v: int),
    Float(v: float),
    Text(v: String),
    Blob(v: Vec<Byte>),
}

fn bytes_eq(a: Vec<Byte>, b: Vec<Byte>) -> bool {
    if len(a) != len(b) {
        return false
    }
    let mut i: int[k -> k >= 0] = 0
    while i < len(a) {
        if i < len(b) {
            if a[i] != b[i] {
                return false
            }
        }
        i = i + 1
    }
    true
}

fn hex_nibble(n: int) -> String {
    let digits = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f']
    if 0 <= n && n < 16 {
        digits[n]
    } else {
        '0'
    }
}

fn bytes_to_sql_hex(bs: Vec<Byte>) -> String {
    let mut out = 'X\''
    let mut i: int[k -> k >= 0] = 0
    while i < len(bs) {
        let b = bs[i]
        out = out + hex_nibble(b / 16) + hex_nibble(b % 16)
        i = i + 1
    }
    out + '\''
}

impl Eq for SqlValue {
    fn eq(self, other: SqlValue) -> bool {
        match self {
            SqlValue::Null -> match other {
                SqlValue::Null -> true,
                _ -> false,
            },
            SqlValue::Int(a) -> match other {
                SqlValue::Int(b) -> a == b,
                _ -> false,
            },
            SqlValue::Float(a) -> match other {
                SqlValue::Float(b) -> a == b,
                _ -> false,
            },
            SqlValue::Text(a) -> match other {
                SqlValue::Text(b) -> a == b,
                _ -> false,
            },
            SqlValue::Blob(a) -> match other {
                SqlValue::Blob(b) -> bytes_eq(a, b),
                _ -> false,
            },
        }
    }
}

impl Display for SqlValue {
    fn to_string(self) -> String {
        match self {
            SqlValue::Null -> 'NULL',
            SqlValue::Int(v) -> v.to_string(),
            SqlValue::Float(v) -> v.to_string(),
            SqlValue::Text(v) -> v,
            SqlValue::Blob(v) -> bytes_to_sql_hex(v),
        }
    }
}

pub fn sql_null() -> SqlValue with {} {
    SqlValue::Null
}

pub fn sql_int(n: int) -> SqlValue with {} {
    SqlValue::Int(n)
}

pub fn sql_float(x: float) -> SqlValue with {} {
    SqlValue::Float(x)
}

pub fn sql_bool(b: bool) -> SqlValue with {} {
    SqlValue::Int(if b { 1 } else { 0 })
}

pub fn sql_text(s: String) -> SqlValue with {} {
    SqlValue::Text(s)
}

pub fn sql_blob(bytes: Vec<Byte>) -> SqlValue with {} {
    SqlValue::Blob(bytes)
}

pub fn sql_opt_int(opt: Option<int>) -> SqlValue with {} {
    match opt {
        Some(n) -> SqlValue::Int(n),
        None -> SqlValue::Null,
    }
}

pub fn sql_opt_float(opt: Option<float>) -> SqlValue with {} {
    match opt {
        Some(x) -> SqlValue::Float(x),
        None -> SqlValue::Null,
    }
}

pub fn sql_opt_bool(opt: Option<bool>) -> SqlValue with {} {
    match opt {
        Some(b) -> sql_bool(b),
        None -> SqlValue::Null,
    }
}

pub fn sql_opt_text(opt: Option<String>) -> SqlValue with {} {
    match opt {
        Some(s) -> SqlValue::Text(s),
        None -> SqlValue::Null,
    }
}

pub fn sql_opt_blob(opt: Option<Vec<Byte>>) -> SqlValue with {} {
    match opt {
        Some(bs) -> SqlValue::Blob(bs),
        None -> SqlValue::Null,
    }
}

pub struct SqlRow {
    columns: Map<String, SqlValue>,
}

impl Eq for SqlRow {
    fn eq(self, other: SqlRow) -> bool {
        self.columns.eq(other.columns)
    }
}

impl Display for SqlRow {
    fn to_string(self) -> String {
        self.columns.to_string()
    }
}

pub fn SqlRow::empty() -> SqlRow with {} {
    SqlRow {
        columns: Map::empty<String, SqlValue>(),
    }
}

pub fn SqlRow::from_pairs(pairs: Vec<Pair<String, SqlValue>>) -> SqlRow with {} {
    SqlRow {
        columns: Map::from_entries(pairs),
    }
}

pub fn SqlRow::get(row: SqlRow, col: String) -> Option<SqlValue> with {} {
    row.columns.get(col)
}

pub fn SqlRow::get_int(row: SqlRow, col: String) -> Option<int> with {} {
    match row.columns.get(col) {
        Some(SqlValue::Int(n)) -> Some(n),
        _ -> None,
    }
}

pub fn SqlRow::get_float(row: SqlRow, col: String) -> Option<float> with {} {
    match row.columns.get(col) {
        Some(SqlValue::Float(x)) -> Some(x),
        Some(SqlValue::Int(n)) -> Some(n.to_float()),
        _ -> None,
    }
}

pub fn SqlRow::get_str(row: SqlRow, col: String) -> Option<String> with {} {
    match row.columns.get(col) {
        Some(SqlValue::Text(s)) -> Some(s),
        _ -> None,
    }
}

pub fn SqlRow::get_bool(row: SqlRow, col: String) -> Option<bool> with {} {
    match row.columns.get(col) {
        Some(SqlValue::Int(n)) -> if n == 0 {
            Some(false)
        } else if n == 1 {
            Some(true)
        } else {
            None
        },
        _ -> None,
    }
}

pub fn SqlRow::get_blob(row: SqlRow, col: String) -> Option<Vec<Byte>> with {} {
    match row.columns.get(col) {
        Some(SqlValue::Blob(bs)) -> Some(bs),
        _ -> None,
    }
}

fn decode_require_int(cell: Option<SqlValue>, col: String) -> Result<int, String> {
    match cell {
        Some(SqlValue::Int(n)) -> Ok(n),
        Some(SqlValue::Null) -> Err(`SQL カラム '{col}' が NULL です（期待: int）`),
        Some(_) -> Err(`SQL カラム '{col}' の型が不正です（期待: int）`),
        None -> Err(`SQL 行にカラム '{col}' が存在しません`),
    }
}

fn decode_require_float(cell: Option<SqlValue>, col: String) -> Result<float, String> {
    match cell {
        Some(SqlValue::Float(x)) -> Ok(x),
        Some(SqlValue::Int(n)) -> Ok(n.to_float()),
        Some(SqlValue::Null) -> Err(`SQL カラム '{col}' が NULL です（期待: float）`),
        Some(_) -> Err(`SQL カラム '{col}' の型が不正です（期待: float）`),
        None -> Err(`SQL 行にカラム '{col}' が存在しません`),
    }
}

fn decode_require_str(cell: Option<SqlValue>, col: String) -> Result<String, String> {
    match cell {
        Some(SqlValue::Text(s)) -> Ok(s),
        Some(SqlValue::Null) -> Err(`SQL カラム '{col}' が NULL です（期待: String）`),
        Some(_) -> Err(`SQL カラム '{col}' の型が不正です（期待: String）`),
        None -> Err(`SQL 行にカラム '{col}' が存在しません`),
    }
}

fn decode_require_bool(cell: Option<SqlValue>, col: String) -> Result<bool, String> {
    match cell {
        Some(SqlValue::Int(n)) -> if n == 0 {
            Ok(false)
        } else if n == 1 {
            Ok(true)
        } else {
            Err(`SQL カラム '{col}' の bool 値が不正です（期待: 0 または 1, 実際: {n}）`)
        },
        Some(SqlValue::Null) -> Err(`SQL カラム '{col}' が NULL です（期待: bool）`),
        Some(_) -> Err(`SQL カラム '{col}' の型が不正です（期待: bool）`),
        None -> Err(`SQL 行にカラム '{col}' が存在しません`),
    }
}

fn decode_require_blob(cell: Option<SqlValue>, col: String) -> Result<Vec<Byte>, String> {
    match cell {
        Some(SqlValue::Blob(bs)) -> Ok(bs),
        Some(SqlValue::Null) -> Err(`SQL カラム '{col}' が NULL です（期待: Vec<Byte>）`),
        Some(_) -> Err(`SQL カラム '{col}' の型が不正です（期待: Vec<Byte>）`),
        None -> Err(`SQL 行にカラム '{col}' が存在しません`),
    }
}

fn decode_optional_int(cell: Option<SqlValue>, col: String) -> Result<Option<int>, String> {
    match cell {
        Some(SqlValue::Int(n)) -> Ok(Some(n)),
        Some(SqlValue::Null) -> Ok(None),
        None -> Ok(None),
        Some(_) -> Err(`SQL カラム '{col}' の型が不正です（期待: Option<int>）`),
    }
}

fn decode_optional_float(cell: Option<SqlValue>, col: String) -> Result<Option<float>, String> {
    match cell {
        Some(SqlValue::Float(x)) -> Ok(Some(x)),
        Some(SqlValue::Int(n)) -> Ok(Some(n.to_float())),
        Some(SqlValue::Null) -> Ok(None),
        None -> Ok(None),
        Some(_) -> Err(`SQL カラム '{col}' の型が不正です（期待: Option<float>）`),
    }
}

fn decode_optional_str(cell: Option<SqlValue>, col: String) -> Result<Option<String>, String> {
    match cell {
        Some(SqlValue::Text(s)) -> Ok(Some(s)),
        Some(SqlValue::Null) -> Ok(None),
        None -> Ok(None),
        Some(_) -> Err(`SQL カラム '{col}' の型が不正です（期待: Option<String>）`),
    }
}

fn decode_optional_bool(cell: Option<SqlValue>, col: String) -> Result<Option<bool>, String> {
    match cell {
        Some(SqlValue::Int(n)) -> if n == 0 {
            Ok(Some(false))
        } else if n == 1 {
            Ok(Some(true))
        } else {
            Err(`SQL カラム '{col}' の bool 値が不正です（期待: 0 または 1, 実際: {n}）`)
        },
        Some(SqlValue::Null) -> Ok(None),
        None -> Ok(None),
        Some(_) -> Err(`SQL カラム '{col}' の型が不正です（期待: Option<bool>）`),
    }
}

fn decode_optional_blob(cell: Option<SqlValue>, col: String) -> Result<Option<Vec<Byte>>, String> {
    match cell {
        Some(SqlValue::Blob(bs)) -> Ok(Some(bs)),
        Some(SqlValue::Null) -> Ok(None),
        None -> Ok(None),
        Some(_) -> Err(`SQL カラム '{col}' の型が不正です（期待: Option<Vec<Byte>>）`),
    }
}

fn scalar_lookup(row: SqlRow, col: String) -> Option<SqlValue> {
    match row.columns.get(col) {
        Some(v) -> Some(v),
        None -> if len(row.columns.entries) == 1 {
            Some(row.columns.entries[0].second)
        } else {
            None
        },
    }
}

pub fn SqlRow::require_int(row: SqlRow, col: String) -> Result<int, String> with {} {
    decode_require_int(row.columns.get(col), col)
}

pub fn SqlRow::require_float(row: SqlRow, col: String) -> Result<float, String> with {} {
    decode_require_float(row.columns.get(col), col)
}

pub fn SqlRow::require_str(row: SqlRow, col: String) -> Result<String, String> with {} {
    decode_require_str(row.columns.get(col), col)
}

pub fn SqlRow::require_bool(row: SqlRow, col: String) -> Result<bool, String> with {} {
    decode_require_bool(row.columns.get(col), col)
}

pub fn SqlRow::require_blob(row: SqlRow, col: String) -> Result<Vec<Byte>, String> with {} {
    decode_require_blob(row.columns.get(col), col)
}

pub fn SqlRow::optional_int(row: SqlRow, col: String) -> Result<Option<int>, String> with {} {
    decode_optional_int(row.columns.get(col), col)
}

pub fn SqlRow::optional_float(row: SqlRow, col: String) -> Result<Option<float>, String> with {} {
    decode_optional_float(row.columns.get(col), col)
}

pub fn SqlRow::optional_str(row: SqlRow, col: String) -> Result<Option<String>, String> with {} {
    decode_optional_str(row.columns.get(col), col)
}

pub fn SqlRow::optional_bool(row: SqlRow, col: String) -> Result<Option<bool>, String> with {} {
    decode_optional_bool(row.columns.get(col), col)
}

pub fn SqlRow::optional_blob(row: SqlRow, col: String) -> Result<Option<Vec<Byte>>, String> with {} {
    decode_optional_blob(row.columns.get(col), col)
}

pub fn SqlRow::scalar_require_int(row: SqlRow, col: String) -> Result<int, String> with {} {
    decode_require_int(scalar_lookup(row, col), col)
}

pub fn SqlRow::scalar_require_float(row: SqlRow, col: String) -> Result<float, String> with {} {
    decode_require_float(scalar_lookup(row, col), col)
}

pub fn SqlRow::scalar_require_str(row: SqlRow, col: String) -> Result<String, String> with {} {
    decode_require_str(scalar_lookup(row, col), col)
}

pub fn SqlRow::scalar_require_bool(row: SqlRow, col: String) -> Result<bool, String> with {} {
    decode_require_bool(scalar_lookup(row, col), col)
}

pub fn SqlRow::scalar_require_blob(row: SqlRow, col: String) -> Result<Vec<Byte>, String> with {} {
    decode_require_blob(scalar_lookup(row, col), col)
}

pub fn SqlRow::scalar_optional_int(row: SqlRow, col: String) -> Result<Option<int>, String> with {} {
    decode_optional_int(scalar_lookup(row, col), col)
}

pub fn SqlRow::scalar_optional_float(row: SqlRow, col: String) -> Result<Option<float>, String> with {} {
    decode_optional_float(scalar_lookup(row, col), col)
}

pub fn SqlRow::scalar_optional_str(row: SqlRow, col: String) -> Result<Option<String>, String> with {} {
    decode_optional_str(scalar_lookup(row, col), col)
}

pub fn SqlRow::scalar_optional_bool(row: SqlRow, col: String) -> Result<Option<bool>, String> with {} {
    decode_optional_bool(scalar_lookup(row, col), col)
}

pub fn SqlRow::scalar_optional_blob(row: SqlRow, col: String) -> Result<Option<Vec<Byte>>, String> with {} {
    decode_optional_blob(scalar_lookup(row, col), col)
}

pub fn get_int(row: SqlRow, col: String) -> Option<int> with {} {
    SqlRow::get_int(row, col)
}

pub fn get_float(row: SqlRow, col: String) -> Option<float> with {} {
    SqlRow::get_float(row, col)
}

pub fn get_str(row: SqlRow, col: String) -> Option<String> with {} {
    SqlRow::get_str(row, col)
}

pub fn get_bool(row: SqlRow, col: String) -> Option<bool> with {} {
    SqlRow::get_bool(row, col)
}

pub fn get_blob(row: SqlRow, col: String) -> Option<Vec<Byte>> with {} {
    SqlRow::get_blob(row, col)
}

pub fn require_int(row: SqlRow, col: String) -> Result<int, String> with {} {
    SqlRow::require_int(row, col)
}

pub fn require_float(row: SqlRow, col: String) -> Result<float, String> with {} {
    SqlRow::require_float(row, col)
}

pub fn require_str(row: SqlRow, col: String) -> Result<String, String> with {} {
    SqlRow::require_str(row, col)
}

pub fn require_bool(row: SqlRow, col: String) -> Result<bool, String> with {} {
    SqlRow::require_bool(row, col)
}

pub fn require_blob(row: SqlRow, col: String) -> Result<Vec<Byte>, String> with {} {
    SqlRow::require_blob(row, col)
}

pub fn optional_int(row: SqlRow, col: String) -> Result<Option<int>, String> with {} {
    SqlRow::optional_int(row, col)
}

pub fn optional_float(row: SqlRow, col: String) -> Result<Option<float>, String> with {} {
    SqlRow::optional_float(row, col)
}

pub fn optional_str(row: SqlRow, col: String) -> Result<Option<String>, String> with {} {
    SqlRow::optional_str(row, col)
}

pub fn optional_bool(row: SqlRow, col: String) -> Result<Option<bool>, String> with {} {
    SqlRow::optional_bool(row, col)
}

pub fn optional_blob(row: SqlRow, col: String) -> Result<Option<Vec<Byte>>, String> with {} {
    SqlRow::optional_blob(row, col)
}

pub struct SqlExecMeta {
    changes: int,
    last_row_id: int,
}

impl Eq for SqlExecMeta {
    fn eq(self, other: SqlExecMeta) -> bool {
        self.changes == other.changes && self.last_row_id == other.last_row_id
    }
}

impl Display for SqlExecMeta {
    fn to_string(self) -> String {
        `SqlExecMeta(changes={self.changes}, last_row_id={self.last_row_id})`
    }
}

pub struct SqlStmt {
    sql: String,
    params: Vec<SqlValue>,
}

impl Eq for SqlStmt {
    fn eq(self, other: SqlStmt) -> bool {
        self.sql == other.sql && self.params.eq(other.params)
    }
}

pub fn sql_stmt(sql: String, params: Vec<SqlValue>) -> SqlStmt with {} {
    SqlStmt {
        sql: sql,
        params: params,
    }
}

pub capability SqlDb {
    fn query(sql: String, params: Vec<SqlValue>) -> Result<Vec<SqlRow>, String> with {}
    fn execute(sql: String, params: Vec<SqlValue>) -> Result<SqlExecMeta, String> with {}
    fn batch(stmts: Vec<SqlStmt>) -> Result<Vec<SqlExecMeta>, String> with {}
}
"#;
