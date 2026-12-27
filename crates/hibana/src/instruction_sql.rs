//! `hibana instruction sql`（エイリアス: `db`, `sqlite`, `d1`）トピック本文。

pub const TOPIC_SQL: &str = r#"# [sql] ネイティブ `.sql` 直接インポート・`CHECK` 細分化型変換・`std::sql::SqlDb`

## 1. 生成物ゼロの設計原則（`.hb` も `.sql` も常に手書きの正本）

Hibana は `*.gen.hb` のような中間コード生成ファイルを一切作りません。`use db::queries -> *` と書くだけで、コンパイラ内部の純 Rust SQL フロントエンドが `.sql` とスキーマ DDL をメモリ上で直接解析・照合し、行構造体・細分化型・型付きクエリ関数・`.sql` 行番号スパンへ変換します。

- **単体検査**: `hibana check db/queries.sql` で `.sql` と関連スキーマの整合性を直接検査できます。
- **仕様証明連動**: `db/queries.sql` と同階層に `db/queries.spec.hb` を置くと、自動ペアリングにより行構造体や細分化型を対象とした `verify` 形式証明がコンパイル時に実行されます。
- **DDL スキーマ発見順序**:
  1. `.sql` 先頭コメントの `-- schema: <相対パス.sql または migrations ディレクトリ>`（複数行可、ディレクトリは `*.sql` 辞書順）
  2. 指定がない場合は同階層（または親階層）の `schema.sql`、なければ `migrations/*.sql`（辞書順）
  3. 対象 `.sql` 自身の内部に含まれる DDL（`CREATE TABLE`, `ALTER TABLE`, `DROP TABLE`, `CREATE INDEX`）
  - DDL を含むモジュールからはマイグレーション実行用の純粋関数 `pub fn schema_sql() -> String with {}` と `pub fn schema_stmts() -> Vec<String> with {}` が自動公開されます。

## 2. SQL スキーマ・`CHECK` 細分化型・名前付きクエリの書き方

- **型と NULL 可能性**:
  - `INT`/`INTEGER`/`BIGINT` → `int`、`BOOL`/`BOOLEAN` → `bool`、`REAL`/`FLOAT`/`DOUBLE` → `float`、`TEXT`/`VARCHAR`/`UUID`/`TIMESTAMP` → `String`、`BLOB`/`BYTEA` → `Vec<Byte>`。
  - `NOT NULL` / `PRIMARY KEY` は `T`、nullable 列および **`LEFT [OUTER] JOIN` の右側テーブル由来列**は自動的に `Option<T>` へ昇格します。
- **`CHECK (...)` から Hibana 細分化型への自動変換**:
  - 単一列の `CHECK` 制約（比較、`AND`/`OR`/`NOT`、`BETWEEN`、`IN (...)`、`length(col)` → `len(col)`、四則演算）は構造体フィールドと `INSERT` / `UPDATE SET` 引数の細分化型へ変換されます。
  - 例: `price INTEGER NOT NULL CHECK (price >= 0)` → `int[price -> price >= 0]`（負数や未証明の `int` を渡すとコンパイルエラー、証明済みなら実行時コストゼロ）。
  - 複数列にまたがる非 NULL テーブル制約（例: `CHECK (start_day <= end_day)`）は、構造体横断細分化型エイリアス `pub type <Struct>Checked = <Struct>[__r -> __r.start_day <= __r.end_day]`、全列射影クエリの戻り値型＋行復元時検証、および単一行 `INSERT` 関数の引数間依存細分化型（例: `end_day: int[end_day -> start_day <= end_day]`）へ自動変換されます。
- **クエリアノテーション**:
  - `-- name: <fn_name> :one` → `Result<Option<RowTy>, String> with SqlDb`
  - `-- name: <fn_name> :many` → `Result<Vec<RowTy>, String> with SqlDb`
  - `-- name: <fn_name> :exec` → `Result<SqlExecMeta, String> with SqlDb`
  - `-- name: <fn_name> :scalar` → `Result<ColTy, String> with SqlDb`（単一列、0 行時は `Err`）
  - 補助注釈: テーブル直前の `-- struct: Order`（省略時はテーブル名の PascalCase）、クエリ直前の `-- row: CustomRow`、`-- param: name Type`。
  - 名前付きバインド `:name` / `@name` / `$name`（同一クエリ内の重複 `:uid` は関数引数 1 つに自動統合）および `?` に対応します。

```sql
-- db/schema.sql
-- struct: Product
CREATE TABLE products (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL CHECK (length(title) > 0),
    price INTEGER NOT NULL CHECK (price >= 0),
    note TEXT
);
```

```sql
-- db/queries.sql
-- name: insert_product :one
INSERT INTO products (title, price, note)
VALUES (:title, :price, :note)
RETURNING *;

-- name: find_affordable :many
SELECT id, title, price, note
FROM products
WHERE price <= :max_price
ORDER BY id ASC
LIMIT :lim;

-- name: total_inventory_value :scalar
SELECT COALESCE(SUM(price), 0) AS total FROM products;
```

## 3. 本番 D1 / `node:sqlite` と色なし代数的ケイパビリティ `SqlDb`

`std::sql::SqlDb` は `with {}`（色なし）で宣言されているため、JS バックエンドで Cloudflare D1（非同期 `Promise`）や `node:sqlite` に接続する `with SqlDb` ハンドラを書けば `hibana-js` が自動で `async`/`await` を伝播し、テスト・WASM・Native では `Async` 不要の同期ハンドラのまま全 4 バックエンドでそのまま動作します。

```text
// app.hb（上記の db/queries.sql を生成物なしで直接インポートし、D1 / node:sqlite ハンドラで実行）
use std -> *
use std::sql -> *
use db::queries -> *

extern './d1_bridge.mjs' {
    fn d1_query(sql: String, params: Vec<SqlValue>) -> Result<Vec<SqlRow>, String> with Async
    fn d1_execute(sql: String, params: Vec<SqlValue>) -> Result<SqlExecMeta, String> with Async
    fn d1_batch(stmts: Vec<SqlStmt>) -> Result<Vec<SqlExecMeta>, String> with Async
}

pub fn create_and_sum(title: String[t -> t.len() > 0], price: int[p -> p >= 0]) -> Result<int, String> with SqlDb {
    let _created = insert_product(title, price, None)?
    total_inventory_value()
}
```

## 4. `std::sql` とテスト用インメモリ `with SqlDb` モック（単一ファイル完動例）

```hibana
use std -> *
use std::sql -> *

pub type NonNegPrice = int[p -> p >= 0]

pub fn record_and_fetch(price: NonNegPrice, memo: Option<String>) -> Result<String, String> with SqlDb {
    let meta = SqlDb::execute(
        'INSERT INTO items (price, memo) VALUES (?, ?)',
        [sql_int(price), sql_opt_text(memo)],
    )?
    let rows = SqlDb::query(
        'SELECT id, price, memo FROM items WHERE id = ?',
        [sql_int(meta.last_row_id)],
    )?
    if rows.len() == 0 {
        return Err('not found')
    }
    let row = rows[0]
    let id = row.require_int('id')?
    let p = refine<NonNegPrice>(row.require_int('price')?)?
    let note = row.optional_str('memo')?.unwrap_or('none')
    Ok(`id={id} price={p} note={note}`)
}

fn main() {
    let log = Ref::new(0)
    let out = with SqlDb {
        query(_sql, params) -> {
            let id_val = if params.len() > 0 { params[0] } else { sql_int(1) }
            Ok([SqlRow::from_pairs([
                Pair::new('id', id_val),
                Pair::new('price', sql_int(log.get())),
                Pair::new('memo', sql_null()),
            ])])
        },
        execute(_sql, params) -> {
            if params.len() > 0 {
                match params[0] {
                    SqlValue::Int(v) -> log.set(v),
                    _ -> log.set(0),
                }
            }
            Ok(SqlExecMeta { changes: 1, last_row_id: 42 })
        },
        batch(stmts) -> Ok(stmts.map({ _s -> SqlExecMeta { changes: 1, last_row_id: 0 } })),
    } in {
        record_and_fetch(1200, None)
    }
    put(out)
}
```
"#;
