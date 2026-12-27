//! Hibana v0.6.0 ネイティブ `.sql` モジュールローダ・`CHECK` 細分化型変換・`std::sql::SqlDb` 4 バックエンドパリティ統合テスト。

mod common;

use hibana::{BuildTarget, build_file_for_target, emit_wasm_main_runner_mjs};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hibana_v060_sql_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn hibana_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_hibana"))
}

fn run_node_script(dir: &Path, filename: &str, code: &str) -> (bool, String, String) {
    let script = dir.join(filename);
    fs::write(&script, code).expect("write node script");
    let out = Command::new("node")
        .arg(&script)
        .current_dir(dir)
        .output()
        .expect("run node");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn collect_all_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for ent in fs::read_dir(dir).expect("read_dir") {
        let p = ent.expect("dir entry").path();
        if p.is_dir() {
            collect_all_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn write_sample_sql_project(dir: &Path) {
    let db_dir = dir.join("db");
    let mig_dir = db_dir.join("migrations");
    fs::create_dir_all(&mig_dir).expect("create db/migrations");

    fs::write(
        db_dir.join("schema.sql"),
        r#"-- struct: Account
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY,
    handle TEXT NOT NULL UNIQUE CHECK (length(handle) >= 2),
    active BOOLEAN NOT NULL DEFAULT 1,
    avatar BLOB
);

CREATE TABLE orders (
    id INTEGER PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id),
    status TEXT NOT NULL CHECK (status IN ('pending', 'paid')),
    legacy_tag TEXT,
    CHECK (account_id > 0)
);

CREATE TABLE order_items (
    id INTEGER PRIMARY KEY,
    order_id INTEGER NOT NULL REFERENCES orders(id),
    qty INTEGER NOT NULL CHECK (qty BETWEEN 1 AND 100),
    unit_price INTEGER NOT NULL CHECK (unit_price >= 0),
    discount REAL NOT NULL CHECK (discount >= 0.0 AND discount <= 1.0)
);
"#,
    )
    .unwrap();

    fs::write(
        mig_dir.join("001_alter_orders.sql"),
        r#"ALTER TABLE orders ADD COLUMN memo TEXT;
ALTER TABLE orders RENAME COLUMN legacy_tag TO tag;
CREATE TABLE temp_cleanup (id INTEGER PRIMARY KEY, extra TEXT);
ALTER TABLE temp_cleanup DROP COLUMN extra;
DROP TABLE IF EXISTS temp_cleanup;
"#,
    )
    .unwrap();

    fs::write(
        mig_dir.join("002_indexes.sql"),
        "CREATE INDEX IF NOT EXISTS idx_orders_account ON orders (account_id);\n",
    )
    .unwrap();

    fs::write(
        db_dir.join("migrate.sql"),
        "-- schema: schema.sql\n-- schema: migrations\nCREATE INDEX IF NOT EXISTS idx_order_items_order ON order_items (order_id);\n",
    )
    .unwrap();

    fs::write(
        db_dir.join("queries.sql"),
        r#"-- schema: schema.sql
-- schema: migrations

-- name: create_account :one
INSERT INTO accounts (handle, active, avatar)
VALUES (:handle, :active, :avatar)
RETURNING id, handle, active, avatar;

-- name: create_order :one
INSERT INTO orders (account_id, status, tag, memo)
VALUES (:account_id, :status, :tag, :memo)
RETURNING *;

-- name: add_order_item :exec
INSERT INTO order_items (order_id, qty, unit_price, discount)
VALUES (:order_id, :qty, :unit_price, :discount);

-- name: mark_order_status :one
UPDATE orders
SET status = :status, memo = :memo
WHERE id = :order_id
RETURNING id, account_id, status, tag, memo;

-- row: AccountOrderView
-- name: list_account_orders_left :many
SELECT
    a.id AS account_id,
    a.handle AS handle,
    o.id AS order_id,
    o.status AS order_status,
    COALESCE(o.memo, 'none') AS memo_text
FROM accounts a
LEFT JOIN orders o ON o.account_id = a.id
WHERE a.id = :uid OR o.account_id = :uid
ORDER BY a.id ASC, o.id ASC
LIMIT :lim;

-- name: spending_summary :many
WITH item_totals AS (
    SELECT
        oi.order_id AS order_id,
        SUM(oi.qty * oi.unit_price) AS gross
    FROM order_items oi
    GROUP BY oi.order_id
)
SELECT
    a.handle AS handle,
    COUNT(o.id) AS order_count,
    COALESCE(SUM(it.gross), 0) AS total_spent
FROM accounts a
INNER JOIN orders o ON o.account_id = a.id
INNER JOIN item_totals it ON it.order_id = o.id
WHERE o.status = :status
GROUP BY a.id, a.handle
HAVING COUNT(o.id) >= :min_orders
ORDER BY total_spent DESC;

-- name: count_paid_orders :scalar
SELECT COUNT(*) AS cnt FROM orders WHERE status = 'paid';
"#,
    )
    .unwrap();
}

const WORKFLOW_HB: &str = r#"
fn must_some<T>(opt: Option<T>, msg: String) -> Result<T, String> {
    match opt {
        Some(v) -> Ok(v),
        None -> Err(msg),
    }
}

pub fn run_store_workflow() -> Result<String, String> with SqlDb {
    let stmts = schema_stmts().map({ s -> sql_stmt(s, []) })
    let batch_metas = SqlDb::batch(stmts)?
    if batch_metas.len() == 0 {
        return Err('empty ddl batch')
    }

    let avatar_bytes: Vec<Byte> = [137, 80]
    let alice = must_some(create_account('alice', true, Some(avatar_bytes))?, 'missing alice')?
    let bob = must_some(create_account('bob', false, None)?, 'missing bob')?
    let av_len = match alice.avatar {
        Some(bs) -> bs.len(),
        None -> 0,
    }

    let ord1 = match refine<int[x -> x > 0]>(alice.id) {
        Ok(aid) -> must_some(create_order(aid, 'pending', Some('vip'), None)?, 'missing ord1')?,
        Err(e) -> return Err(e),
    }
    add_order_item(ord1.id, 2, 1500, 0.1)?
    add_order_item(ord1.id, 1, 500, 0.0)?

    let updated = must_some(mark_order_status('paid', Some('shipped'), ord1.id)?, 'missing updated')?

    let alice_views = list_account_orders_left(alice.id, 10)?
    if alice_views.len() == 0 {
        return Err('empty alice_views')
    }
    let av0 = alice_views[0]

    let bob_views = list_account_orders_left(bob.id, 10)?
    if bob_views.len() == 0 {
        return Err('empty bob_views')
    }
    let bv0 = bob_views[0]
    let bob_order_tag = match bv0.order_status {
        Some(st) -> st,
        None -> 'no-order',
    }

    let summary = spending_summary('paid', 1)?
    if summary.len() == 0 {
        return Err('empty summary')
    }
    let sum0 = summary[0]
    let paid_cnt = count_paid_orders()?

    Ok(
        `{alice.handle}:{av_len}|ord={updated.status}:{updated.memo.unwrap_or('')}|` +
        `alice_rows={alice_views.len()}:{av0.memo_text}|` +
        `bob_left={bob_views.len()}:{bob_order_tag}|` +
        `sum={sum0.handle}:{sum0.order_count}:{sum0.total_spent}|` +
        `paid={paid_cnt}`
    )
}
"#;

#[test]
fn four_backend_sql_module_parity_and_zero_disk_artifacts() {
    let dir = make_temp_dir("four_backend_parity");
    write_sample_sql_project(&dir);

    let main_hb = format!(
        r#"use std -> *
use std::sql -> *
use db::schema -> {{ Account, OrderItems }}
use db::migrate -> {{ schema_sql, schema_stmts }}
use db::queries -> *

{WORKFLOW_HB}

fn mock_query(sql: String, params: Vec<SqlValue>, dup_bind_ok: Ref<bool>) -> Result<Vec<SqlRow>, String> {{
    if sql.contains('INSERT INTO accounts') {{
        if params.len() < 3 {{
            return Err('bad account params')
        }}
        let handle = match params[0] {{
            SqlValue::Text(s) -> s,
            _ -> '?',
        }}
        let id = if handle == 'alice' {{ 1 }} else {{ 2 }}
        Ok([SqlRow::from_pairs([
            Pair::new('id', sql_int(id)),
            Pair::new('handle', params[0]),
            Pair::new('active', params[1]),
            Pair::new('avatar', params[2]),
        ])])
    }} else if sql.contains('INSERT INTO orders') {{
        if params.len() < 4 {{
            return Err('bad order params')
        }}
        Ok([SqlRow::from_pairs([
            Pair::new('id', sql_int(10)),
            Pair::new('account_id', params[0]),
            Pair::new('status', params[1]),
            Pair::new('tag', params[2]),
            Pair::new('memo', params[3]),
        ])])
    }} else if sql.contains('UPDATE orders') {{
        if params.len() < 3 {{
            return Err('bad update params')
        }}
        Ok([SqlRow::from_pairs([
            Pair::new('id', params[2]),
            Pair::new('account_id', sql_int(1)),
            Pair::new('status', params[0]),
            Pair::new('tag', sql_text('vip')),
            Pair::new('memo', params[1]),
        ])])
    }} else if sql.contains('LEFT JOIN orders') {{
        if params.len() < 3 {{
            return Err('bad left join params')
        }}
        if params.len() == 3 && params[0] == params[1] {{
            dup_bind_ok.set(true)
        }}
        let uid = match params[0] {{
            SqlValue::Int(v) -> v,
            _ -> 0,
        }}
        if uid == 1 {{
            Ok([SqlRow::from_pairs([
                Pair::new('account_id', sql_int(1)),
                Pair::new('handle', sql_text('alice')),
                Pair::new('order_id', sql_int(10)),
                Pair::new('order_status', sql_text('paid')),
                Pair::new('memo_text', sql_text('shipped')),
            ])])
        }} else {{
            Ok([SqlRow::from_pairs([
                Pair::new('account_id', sql_int(2)),
                Pair::new('handle', sql_text('bob')),
                Pair::new('order_id', sql_null()),
                Pair::new('order_status', sql_null()),
                Pair::new('memo_text', sql_text('none')),
            ])])
        }}
    }} else if sql.contains('WITH item_totals') {{
        Ok([SqlRow::from_pairs([
            Pair::new('handle', sql_text('alice')),
            Pair::new('order_count', sql_int(1)),
            Pair::new('total_spent', sql_int(3500)),
        ])])
    }} else {{
        Ok([SqlRow::from_pairs([Pair::new('cnt', sql_int(1))])])
    }}
}}

fn main() {{
    let sample_row = SqlRow::from_pairs([
        Pair::new('n', sql_int(7)),
        Pair::new('s', sql_text('ok')),
    ])
    let miss_err = match sample_row.require_int('missing_col') {{
        Ok(_) -> 'unexpected',
        Err(msg) -> if msg.contains('missing_col') {{ 'col-mentioned' }} else {{ msg }},
    }}
    assert(SqlValue::Int(7) == sql_int(7))
    match SqlRow::empty().get('n') {{
        None -> assert(true),
        Some(_) -> assert(false),
    }}
    assert(schema_sql().contains('CREATE TABLE accounts'))

    let dup_bind_ok = Ref::new(false)
    let res = with SqlDb {{
        batch(stmts) -> Ok(stmts.map({{ _s -> SqlExecMeta {{ changes: 0, last_row_id: 0 }} }})),
        execute(_sql, _params) -> Ok(SqlExecMeta {{ changes: 1, last_row_id: 1 }}),
        query(sql, params) -> mock_query(sql, params, dup_bind_ok),
    }} in {{
        run_store_workflow()
    }}

    match res {{
        Ok(line) -> println(`{{miss_err}}|dup={{dup_bind_ok.get()}}|{{line}}`),
        Err(e) -> println(`ERR:{{e}}`),
    }}
}}
"#
    );

    let main_path = dir.join("main.hb");
    fs::write(&main_path, &main_hb).expect("write main.hb");
    let expected = "col-mentioned|dup=true|alice:2|ord=paid:shipped|alice_rows=1:shipped|bob_left=1:no-order|sum=alice:1:3500|paid=1\n";

    let host = hibana::default_host_externs(Some(&dir));
    let ev = hibana::eval_file_with_host(&main_path, &host).expect("eval sql workflow");
    assert_eq!(ev.stdout, expected, "Eval stdout mismatch");

    let js_bytes = build_file_for_target(&main_path, BuildTarget::Js).expect("build JS");
    let (js_ok, js_out, js_err) =
        run_node_script(&dir, "app.mjs", std::str::from_utf8(&js_bytes).unwrap());
    assert!(js_ok, "JS execution failed: {js_err}");
    assert_eq!(js_out, expected, "JS stdout mismatch");

    let wasm_bytes = build_file_for_target(&main_path, BuildTarget::Wasm).expect("build WASM");
    fs::write(dir.join("app.wasm"), &wasm_bytes).expect("write app.wasm");
    let runner = emit_wasm_main_runner_mjs("./app.wasm");
    let (wasm_ok, wasm_out, wasm_err) = run_node_script(&dir, "run_wasm.mjs", &runner);
    assert!(wasm_ok, "WASM execution failed: {wasm_err}");
    assert_eq!(wasm_out, expected, "WASM stdout mismatch");

    if let Some((nat_ok, _code, nat_out, nat_err)) =
        common::compile_both_and_run_host_native(&dir, "sql_app", &main_hb, Some(&dir), &[])
    {
        assert!(nat_ok, "Native execution failed: {nat_err}");
        assert_eq!(nat_out, expected, "Native stdout mismatch");
    }

    let mut db_files = Vec::new();
    collect_all_files(&dir.join("db"), &mut db_files);
    for f in &db_files {
        let name = f.file_name().and_then(|s| s.to_str()).unwrap_or("");
        assert!(
            name.ends_with(".sql"),
            "unexpected generated file inside db/: {}",
            f.display()
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn js_colorless_async_d1_and_real_node_sqlite_end_to_end_match() {
    let dir = make_temp_dir("node_sqlite_d1_async");
    write_sample_sql_project(&dir);

    let bridge_mjs = r#"import { DatabaseSync } from "node:sqlite";
const db = new DatabaseSync(":memory:");

function decodeParam(p) {
  const tag = Number(p.tag);
  if (tag === 0) return null;
  if (tag === 1) return typeof p.int_val === "bigint" ? p.int_val : Number(p.int_val);
  if (tag === 2) return Number(p.float_val);
  if (tag === 4) return Uint8Array.from(p.blob_val);
  return String(p.text_val ?? "");
}

function encodeVal(v) {
  const empty = new Uint8Array(0);
  if (v === null || v === undefined) return { tag: 0, int_val: 0, float_val: 0.0, text_val: "", blob_val: empty };
  if (v instanceof Uint8Array) return { tag: 4, int_val: 0, float_val: 0.0, text_val: "", blob_val: Uint8Array.from(v) };
  if (typeof v === "bigint") return { tag: 1, int_val: Number(v), float_val: 0.0, text_val: "", blob_val: empty };
  if (typeof v === "number") {
    return Number.isInteger(v)
      ? { tag: 1, int_val: v, float_val: 0.0, text_val: "", blob_val: empty }
      : { tag: 2, int_val: 0, float_val: v, text_val: "", blob_val: empty };
  }
  return { tag: 3, int_val: 0, float_val: 0.0, text_val: String(v), blob_val: empty };
}

export async function d1_query(sql, rawParams) {
  await Promise.resolve();
  try {
    const rows = db.prepare(String(sql)).all(...rawParams.map(decodeParam));
    const encoded = rows.map((r) => ({
      cells: Object.entries(r).map(([name, val]) => ({ name, val: encodeVal(val) })),
    }));
    return { ok: true, rows: encoded, error: "" };
  } catch (e) {
    return { ok: false, rows: [], error: String(e?.message ?? e) };
  }
}

export async function d1_execute(sql, rawParams) {
  await Promise.resolve();
  try {
    const info = db.prepare(String(sql)).run(...rawParams.map(decodeParam));
    return { ok: true, changes: Number(info.changes ?? 0), last_row_id: Number(info.lastInsertRowid ?? 0), error: "" };
  } catch (e) {
    return { ok: false, changes: 0, last_row_id: 0, error: String(e?.message ?? e) };
  }
}

export async function d1_batch(stmts) {
  await Promise.resolve();
  try {
    const metas = stmts.map((s) => {
      const info = db.prepare(String(s.sql)).run(...s.params.map(decodeParam));
      return { changes: Number(info.changes ?? 0), last_row_id: Number(info.lastInsertRowid ?? 0) };
    });
    return { ok: true, metas, error: "" };
  } catch (e) {
    return { ok: false, metas: [], error: String(e?.message ?? e) };
  }
}
"#;
    fs::write(dir.join("d1_bridge.mjs"), bridge_mjs).unwrap();

    let app_hb = format!(
        r#"use std -> *
use std::sql -> *
use db::migrate -> {{ schema_stmts }}
use db::queries -> *

struct RawVal {{ tag: int, int_val: int, float_val: float, text_val: String, blob_val: Vec<Byte> }}
struct RawCell {{ name: String, val: RawVal }}
struct RawRow {{ cells: Vec<RawCell> }}
struct RawStmt {{ sql: String, params: Vec<RawVal> }}
struct RawQueryRes {{ ok: bool, rows: Vec<RawRow>, error: String }}
struct RawExecRes {{ ok: bool, changes: int, last_row_id: int, error: String }}
struct RawBatchRes {{ ok: bool, metas: Vec<SqlExecMeta>, error: String }}

extern './d1_bridge.mjs' {{
    fn d1_query(sql: String, params: Vec<RawVal>) -> RawQueryRes with Async
    fn d1_execute(sql: String, params: Vec<RawVal>) -> RawExecRes with Async
    fn d1_batch(stmts: Vec<RawStmt>) -> RawBatchRes with Async
}}

fn to_raw(v: SqlValue) -> RawVal {{
    let empty_bs: Vec<Byte> = []
    match v {{
        SqlValue::Null -> RawVal {{ tag: 0, int_val: 0, float_val: 0.0, text_val: '', blob_val: empty_bs }},
        SqlValue::Int(n) -> RawVal {{ tag: 1, int_val: n, float_val: 0.0, text_val: '', blob_val: empty_bs }},
        SqlValue::Float(x) -> RawVal {{ tag: 2, int_val: 0, float_val: x, text_val: '', blob_val: empty_bs }},
        SqlValue::Text(s) -> RawVal {{ tag: 3, int_val: 0, float_val: 0.0, text_val: s, blob_val: empty_bs }},
        SqlValue::Blob(bs) -> RawVal {{ tag: 4, int_val: 0, float_val: 0.0, text_val: '', blob_val: bs }},
    }}
}}

fn from_raw(r: RawVal) -> SqlValue {{
    if r.tag == 0 {{ SqlValue::Null }}
    else if r.tag == 1 {{ SqlValue::Int(r.int_val) }}
    else if r.tag == 2 {{ SqlValue::Float(r.float_val) }}
    else if r.tag == 4 {{ SqlValue::Blob(r.blob_val) }}
    else {{ SqlValue::Text(r.text_val) }}
}}

{WORKFLOW_HB}

fn main() {{
    let out = with SqlDb {{
        query(sql, params) -> {{
            let res = d1_query(sql, params.map(to_raw))
            if !res.ok {{ Err(res.error) }}
            else {{
                Ok(res.rows.map({{ row ->
                    SqlRow::from_pairs(row.cells.map({{ c -> Pair::new(c.name, from_raw(c.val)) }}))
                }}))
            }}
        }},
        execute(sql, params) -> {{
            let res = d1_execute(sql, params.map(to_raw))
            if !res.ok {{ Err(res.error) }}
            else {{ Ok(SqlExecMeta {{ changes: res.changes, last_row_id: res.last_row_id }}) }}
        }},
        batch(stmts) -> {{
            let res = d1_batch(stmts.map({{ s -> RawStmt {{ sql: s.sql, params: s.params.map(to_raw) }} }}))
            if !res.ok {{ Err(res.error) }} else {{ Ok(res.metas) }}
        }},
    }} in {{
        run_store_workflow()
    }}

    match out {{
        Ok(s) -> println(s),
        Err(e) -> println(`SQLITE_ERR:{{e}}`),
    }}
}}
"#
    );

    let main_path = dir.join("main.hb");
    fs::write(&main_path, &app_hb).unwrap();
    let js_bytes = build_file_for_target(&main_path, BuildTarget::Js).expect("build async D1 JS");
    let js_code = std::str::from_utf8(&js_bytes).unwrap();
    assert!(js_code.contains("async function"));

    let (ok, stdout, stderr) = run_node_script(&dir, "d1_app.mjs", js_code);
    assert!(ok, "node:sqlite async execution failed: {stderr}");
    assert_eq!(
        stdout,
        "alice:2|ord=paid:shipped|alice_rows=1:shipped|bob_left=1:no-order|sum=alice:1:3500|paid=1\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn check_refinements_enforce_compile_time_proofs_and_runtime_boundary_guards() {
    let dir = make_temp_dir("check_refinements");
    write_sample_sql_project(&dir);

    for bad_src in [
        "use std -> *\nuse std::sql -> *\nuse db::queries -> *\npub fn bad() -> Result<SqlExecMeta, String> with SqlDb { add_order_item(1, 2, -10, 0.0) }\n",
        "use std -> *\nuse std::sql -> *\nuse db::queries -> *\npub fn bad(p: int) -> Result<SqlExecMeta, String> with SqlDb { add_order_item(1, 2, p, 0.0) }\n",
        "use std -> *\nuse std::sql -> *\nuse db::queries -> *\npub fn bad() -> Result<Option<Account>, String> with SqlDb { create_account('a', true, None) }\n",
        "use std -> *\nuse std::sql -> *\nuse db::queries -> *\npub fn bad() -> Result<Option<Orders>, String> with SqlDb { create_order(1, 'canceled', None, None) }\n",
        "use std -> *\nuse std::sql -> *\nuse db::queries -> *\npub fn bad() -> Result<Vec<AccountOrderView>, String> with SqlDb { list_account_orders_left(1, -1) }\n",
    ] {
        assert!(
            hibana::check_source_with_dir(bad_src, Some(&dir)).is_err(),
            "expected compile error for:\n{bad_src}"
        );
    }

    let proved_and_boundary = r#"use std -> *
use std::sql -> *
use db::queries -> *

pub fn safe_add(q: int, p: int) -> Result<SqlExecMeta, String> with SqlDb {
    if q >= 1 && q <= 100 && p >= 0 {
        add_order_item(1, q, p, 0.25)
    } else {
        Err('out of range')
    }
}

fn main() {
    let corrupt = with SqlDb {
        query(_s, _p) -> Ok([SqlRow::from_pairs([
            Pair::new('id', sql_int(1)),
            Pair::new('handle', sql_text('x')),
            Pair::new('active', sql_int(1)),
            Pair::new('avatar', sql_null()),
        ])]),
        execute(_s, _p) -> Ok(SqlExecMeta { changes: 1, last_row_id: 1 }),
        batch(_b) -> Ok([]),
    } in {
        let _ok = safe_add(3, 400)?
        create_account('ok_name', true, None)
    }
    match corrupt {
        Ok(_) -> println('UNEXPECTED_OK'),
        Err(_) -> println('CAUGHT_CORRUPT_DB_ROW'),
    }
}
"#;
    let host = hibana::default_host_externs(Some(&dir));
    let ev = hibana::eval_with_host(proved_and_boundary, Some(&dir), &host).unwrap();
    assert_eq!(ev.stdout, "CAUGHT_CORRUPT_DB_ROW\n");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn static_sql_diagnostics_report_exact_sql_filename_and_line_numbers() {
    let dir = make_temp_dir("sql_diagnostics");
    fs::write(
        dir.join("schema.sql"),
        "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL, age INTEGER NOT NULL);\nCREATE TABLE posts (id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL, title TEXT NOT NULL);\n",
    )
    .unwrap();

    fs::write(
        dir.join("bad_col.sql"),
        "-- name: f :many\nSELECT\n    no_such_col\nFROM users;\n",
    )
    .unwrap();
    let e_col = hibana::check_file(&dir.join("bad_col.sql"))
        .unwrap_err()
        .to_string();
    assert!(
        e_col.contains("bad_col.sql") && e_col.contains("行 3"),
        "got: {e_col}"
    );

    fs::write(
        dir.join("bad_ambig.sql"),
        "-- name: f :many\nSELECT id\nFROM users u\nINNER JOIN posts p ON p.user_id = u.id;\n",
    )
    .unwrap();
    let e_amb = hibana::check_file(&dir.join("bad_ambig.sql"))
        .unwrap_err()
        .to_string();
    assert!(
        e_amb.contains("bad_ambig.sql") && e_amb.contains("行 2") && e_amb.contains("曖昧"),
        "got: {e_amb}"
    );

    fs::write(
        dir.join("bad_type.sql"),
        "-- name: f :many\nSELECT id, email, age FROM users\nWHERE age = 'twenty';\n",
    )
    .unwrap();
    let e_ty = hibana::check_file(&dir.join("bad_type.sql"))
        .unwrap_err()
        .to_string();
    assert!(
        e_ty.contains("bad_type.sql") && e_ty.contains("行 3"),
        "got: {e_ty}"
    );

    fs::write(
        dir.join("bad_arity.sql"),
        "-- name: f :exec\nINSERT INTO users (email, age) VALUES ('a@b.c');\n",
    )
    .unwrap();
    let e_ar = hibana::check_file(&dir.join("bad_arity.sql"))
        .unwrap_err()
        .to_string();
    assert!(
        e_ar.contains("bad_arity.sql") && e_ar.contains("行 2"),
        "got: {e_ar}"
    );

    fs::write(
        dir.join("bad_notnull.sql"),
        "-- name: f :exec\nINSERT INTO users (email) VALUES ('a@b.c');\n",
    )
    .unwrap();
    let e_nn = hibana::check_file(&dir.join("bad_notnull.sql"))
        .unwrap_err()
        .to_string();
    assert!(
        e_nn.contains("bad_notnull.sql") && e_nn.contains("行 2") && e_nn.contains("age"),
        "got: {e_nn}"
    );

    fs::write(dir.join("dup_mod.hb"), "pub fn x() -> int with {} { 1 }\n").unwrap();
    fs::write(
        dir.join("dup_mod.sql"),
        "-- name: y :scalar\nSELECT COUNT(*) FROM users;\n",
    )
    .unwrap();
    let e_dup = hibana::check_source_with_dir("use dup_mod -> *\nfn main() {}\n", Some(&dir))
        .unwrap_err()
        .to_string();
    assert!(
        e_dup.contains(".hb と .sql の両方が存在します"),
        "got: {e_dup}"
    );

    let cli_ok = Command::new(hibana_bin())
        .arg("check")
        .arg(dir.join("schema.sql"))
        .output()
        .unwrap();
    assert!(cli_ok.status.success());

    let cli_fail = Command::new(hibana_bin())
        .arg("check")
        .arg(dir.join("bad_col.sql"))
        .output()
        .unwrap();
    assert!(!cli_fail.status.success());
    let fail_stderr = String::from_utf8_lossy(&cli_fail.stderr);
    assert!(
        fail_stderr.contains("bad_col.sql") && fail_stderr.contains("行 3"),
        "stderr: {fail_stderr}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn companion_spec_hb_pairs_automatically_with_sql_modules() {
    let dir = make_temp_dir("sql_companion_spec");
    write_sample_sql_project(&dir);

    let spec_path = dir.join("db").join("queries.spec.hb");
    fs::write(
        &spec_path,
        r#"use std -> { assert }

verify 'order_items CHECK refinements hold' (item: OrderItems) {
    assert(item.qty >= 1 && item.qty <= 100)
    assert(item.unit_price >= 0)
}

verify 'orders CHECK refinement guarantees positive account_id' (ord: Orders) {
    assert(ord.account_id >= 1)
}
"#,
    )
    .unwrap();

    let rep = hibana::check_file(&dir.join("db").join("queries.sql")).expect("check paired .sql");
    assert_eq!(rep.verified_count, 2);

    let cli_ver = Command::new(hibana_bin())
        .args(["verify", dir.join("db").to_str().unwrap(), "--strict"])
        .output()
        .unwrap();
    assert!(cli_ver.status.success());

    fs::write(
        &spec_path,
        "use std -> { assert }\nverify 'false claim' (item: OrderItems) { assert(item.unit_price > 10) }\n",
    )
    .unwrap();
    fs::write(
        dir.join("app.hb"),
        "use std -> *\nuse db::queries -> *\nfn main() {}\n",
    )
    .unwrap();
    let err_spec = hibana::check_file(&dir.join("app.hb"))
        .unwrap_err()
        .to_string();
    assert!(
        err_spec.contains("証明失敗") && err_spec.contains("反例"),
        "got: {err_spec}"
    );
    let _ = fs::remove_dir_all(&dir);
}
