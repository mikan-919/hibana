//! Hibana v0.6.3 構造体横断細分化型（`Range[r -> r.lo <= r.hi]`）、`.sql` 複数列テーブル `CHECK` 変換、
//! およびコンパイル時 JSON Schema (Draft 2020-12) 自動導出（`std::json::schema<T>()` / `schema_str<T>()`）
//! の 4 バックエンド出力パリティ・静的検証・`verify` 証明/反例生成統合テスト。

mod common;

use hibana::{
    check_file, check_source_with_dir, emit_wasm_main_runner_mjs, eval_with_dir, to_js_with_dir,
    to_wasm_with_dir,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("hibana_v063_{tag}_{}_{}", std::process::id(), seq));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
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

fn assert_all_four_backends(tag: &str, src: &str, base_dir: Option<&Path>, expected_stdout: &str) {
    let dir = make_temp_dir(tag);

    let eval_out =
        eval_with_dir(src, base_dir).unwrap_or_else(|e| panic!("[{tag}] eval failed: {e}"));
    assert_eq!(eval_out.stdout, expected_stdout, "[{tag}] eval stdout");

    let js_code =
        to_js_with_dir(src, base_dir).unwrap_or_else(|e| panic!("[{tag}] to_js failed: {e}"));
    let (js_ok, js_stdout, js_stderr) = run_node_script(&dir, "app.mjs", &js_code);
    assert!(js_ok, "[{tag}] node js failed:\n{js_stderr}");
    assert_eq!(js_stdout, expected_stdout, "[{tag}] js stdout");

    let wasm_bytes =
        to_wasm_with_dir(src, base_dir).unwrap_or_else(|e| panic!("[{tag}] to_wasm failed: {e}"));
    fs::write(dir.join("app.wasm"), &wasm_bytes).expect("write app.wasm");
    let wasm_runner = emit_wasm_main_runner_mjs("./app.wasm");
    let (wasm_ok, wasm_stdout, wasm_stderr) = run_node_script(&dir, "run_wasm.mjs", &wasm_runner);
    assert!(wasm_ok, "[{tag}] wasm failed:\n{wasm_stderr}");
    assert_eq!(wasm_stdout, expected_stdout, "[{tag}] wasm stdout");

    if let Some((nat_ok, code, nat_stdout, nat_stderr)) =
        common::compile_both_and_run_host_native(&dir, "app", src, base_dir, &[])
    {
        assert!(nat_ok, "[{tag}] native exit={code:?} failed:\n{nat_stderr}");
        assert_eq!(nat_stdout, expected_stdout, "[{tag}] native stdout");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn struct_cross_field_refinement_and_json_schema_four_backend_parity() {
    let src = r##"
use std -> *
use std::json
use std::collections -> { Map, Set }

pub type Port = int[p -> 1 <= p && p <= 65535]
pub type Slug = String[s -> 2 <= len(s) && len(s) <= 16]
pub type Ratio = float[x -> 0.0 < x && x <= 1.0]
pub type Status = String[s -> s == 'pending' || s == 'paid']
pub type SinglePort = int[p -> p == 443]

pub struct Range {
    lo: int,
    hi: int,
}

pub type ValidRange = Range[r -> r.lo <= r.hi]

pub struct LabeledCap {
    label: String,
    max_len: int[m -> m >= 0],
}

pub type BoundedLabel = LabeledCap[x -> len(x.label) <= x.max_len]

pub enum ExprNode {
    Lit(n: int),
    Add(left: ExprNode, right: ExprNode),
}

pub struct JobSpec {
    name: Slug,
    status: Status,
    port: Port,
    tls_port: SinglePort,
    ratio: Ratio,
    window: ValidRange,
    note: Option<String>,
    tags: Set<Slug>,
    headers: Map<Slug, String>,
}

fn span_len(r: ValidRange) -> int[d -> d >= 0] {
    r.hi - r.lo
}

fn main() {
    let r1: ValidRange = Range { lo: 10, hi: 25 }
    put(`span={span_len(r1)}`)

    let lbl: BoundedLabel = LabeledCap { label: 'hibana', max_len: 8 }
    put(`lbl={lbl.label}:{lbl.max_len}`)

    match refine<ValidRange>(Range { lo: 30, hi: 12 }) {
        Ok(_) -> put('refine_bad=ok'),
        Err(_) -> put('refine_bad=err'),
    }
    match refine<ValidRange>(Range { lo: 5, hi: 9 }) {
        Ok(vr) -> put(`refine_ok={span_len(vr)}`),
        Err(e) -> put(e),
    }

    match json::decode<ValidRange>('{"lo":20,"hi":10}') {
        Ok(_) -> put('json_bad=ok'),
        Err(e) -> put(`json_bad={e}`),
    }
    match json::decode<ValidRange>('{"lo":4,"hi":19}') {
        Ok(vr) -> put(`json_ok={span_len(vr)}`),
        Err(e) -> put(e),
    }

    let job_schema = json::schema_str<JobSpec>()
    put(`has_draft={job_schema.contains('https://json-schema.org/draft/2020-12/schema')}`)
    put(`has_port_bounds={job_schema.contains('"minimum":1,"maximum":65535')}`)
    put(`has_const_port={job_schema.contains('"const":443')}`)
    put(`has_status_enum={job_schema.contains('"enum":["pending","paid"]')}`)
    put(`has_excl_min={job_schema.contains('"exclusiveMinimum":0')}`)
    put(`has_unique={job_schema.contains('"uniqueItems":true')}`)
    put(`has_struct_inv={job_schema.contains('"x-hibana-refinement":"self.lo <= self.hi"')}`)
    put(`omits_note_req={!job_schema.contains('"note","tags"')}`)

    let rec_schema = json::schema<ExprNode>()
    let rec_str = json::stringify(rec_schema)
    put(`has_defs={rec_str.contains('"$defs":{"ExprNode"')}`)
    put(`has_ref={rec_str.contains('"$ref":"#/$defs/ExprNode"')}`)
}
"##;

    let expected = [
        "span=15",
        "lbl=hibana:8",
        "refine_bad=err",
        "refine_ok=4",
        "json_bad=$: 細分化型の条件を満たしません",
        "json_ok=15",
        "has_draft=true",
        "has_port_bounds=true",
        "has_const_port=true",
        "has_status_enum=true",
        "has_excl_min=true",
        "has_unique=true",
        "has_struct_inv=true",
        "omits_note_req=true",
        "has_defs=true",
        "has_ref=true",
    ]
    .join("\n")
        + "\n";

    assert_all_four_backends("struct_refine_and_schema", src, None, &expected);
}

#[test]
fn struct_cross_field_refinement_rejects_invalid_literal_at_compile_time() {
    let bad_src = r#"
pub struct Range {
    lo: int,
    hi: int,
}
pub type ValidRange = Range[r -> r.lo <= r.hi]

fn main() {
    let _bad: ValidRange = Range { lo: 50, hi: 10 }
}
"#;
    let err =
        check_source_with_dir(bad_src, None).expect_err("invalid cross-field struct must fail");
    assert!(
        err.msg.contains("細分化型の条件を証明できません"),
        "unexpected error: {}",
        err.msg
    );
}

#[test]
fn sql_multi_column_table_check_and_json_schema_four_backend_parity() {
    let dir = make_temp_dir("sql_multi_col_check");
    fs::create_dir_all(dir.join("db")).unwrap();

    fs::write(
        dir.join("db/schema.sql"),
        r#"
-- struct: Booking
CREATE TABLE bookings (
    id INTEGER PRIMARY KEY,
    guest TEXT NOT NULL CHECK (length(guest) >= 2 AND length(guest) <= 24),
    status TEXT NOT NULL CHECK (status IN ('pending', 'confirmed', 'cancelled')),
    start_day INTEGER NOT NULL CHECK (start_day >= 1),
    end_day INTEGER NOT NULL CHECK (end_day <= 366),
    CHECK (start_day <= end_day)
);
"#,
    )
    .unwrap();

    fs::write(
        dir.join("db/queries.sql"),
        r#"
-- name: insert_booking :one
INSERT INTO bookings (guest, status, start_day, end_day)
VALUES (:guest, :status, :start_day, :end_day)
RETURNING *;

-- name: list_bookings :many
SELECT * FROM bookings ORDER BY id ASC;
"#,
    )
    .unwrap();

    let bad_insert = r#"
use std -> *
use std::sql -> *
use db::queries -> *

fn bad() -> Result<Option<BookingChecked>, String> with SqlDb {
    insert_booking('alice', 'confirmed', 20, 10)
}
fn main() {}
"#;
    let err = check_source_with_dir(bad_insert, Some(&dir))
        .expect_err("INSERT violating multi-column CHECK must fail at compile time");
    assert!(
        err.msg.contains("細分化型の条件を証明できません"),
        "unexpected sql multi-col error: {}",
        err.msg
    );

    let ok_src = r##"
use std -> *
use std::sql -> *
use std::json
use db::queries -> *

fn stay_nights(b: BookingChecked) -> int[n -> n >= 0] {
    b.end_day - b.start_day
}

fn run_good_db() -> Result<String, String> with {} {
    with SqlDb {
        query(sql, _params) -> {
            if sql.contains('INSERT') {
                Ok([SqlRow::from_pairs([
                    Pair::new('id', sql_int(1)),
                    Pair::new('guest', sql_text('mikan')),
                    Pair::new('status', sql_text('confirmed')),
                    Pair::new('start_day', sql_int(10)),
                    Pair::new('end_day', sql_int(14)),
                ])])
            } else {
                Ok([SqlRow::from_pairs([
                    Pair::new('id', sql_int(2)),
                    Pair::new('guest', sql_text('bob')),
                    Pair::new('status', sql_text('pending')),
                    Pair::new('start_day', sql_int(20)),
                    Pair::new('end_day', sql_int(5)),
                ])])
            }
        },
        execute(_sql, _params) -> Ok(SqlExecMeta { changes: 1, last_row_id: 1 }),
        batch(_stmts) -> Ok([]),
    } in {
        let created_opt = insert_booking('mikan', 'confirmed', 10, 14)?
        let nights = match created_opt {
            Some(b) -> stay_nights(b),
            None -> 0,
        }
        let corrupted = match list_bookings() {
            Ok(_) -> 'unexpected_ok',
            Err(_) -> 'corrupted_row_caught',
        }
        Ok(`nights={nights}:{corrupted}`)
    }
}

fn main() {
    match run_good_db() {
        Ok(s) -> put(s),
        Err(e) -> put(`err:{e}`),
    }
    let s = json::schema_str<BookingChecked>()
    put(`sql_enum={s.contains('"enum":["pending","confirmed","cancelled"]')}`)
    put(`sql_inv={s.contains('"x-hibana-refinement":"self.start_day <= self.end_day"')}`)
}
"##;

    let expected = [
        "nights=4:corrupted_row_caught",
        "sql_enum=true",
        "sql_inv=true",
    ]
    .join("\n")
        + "\n";

    assert_all_four_backends("sql_multi_col_parity", ok_src, Some(&dir), &expected);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn verify_proves_struct_refinements_and_finds_counterexample() {
    let dir = make_temp_dir("verify_struct_refine");
    let ok_path = dir.join("ok.spec.hb");
    fs::write(
        &ok_path,
        r##"
use std -> *
use std::json

pub struct Range {
    lo: int[a -> a >= 0],
    hi: int[b -> b <= 1000],
}

impl Eq for Range {
    fn eq(self, other: Range) -> bool with {} {
        self.lo == other.lo && self.hi == other.hi
    }
}

impl Display for Range {
    fn to_string(self) -> String with {} {
        `{self.lo}..{self.hi}`
    }
}

pub type ValidRange = Range[r -> r.lo <= r.hi]

pub fn width(r: ValidRange) -> int[w -> w >= 0 && w <= 1000] with {} {
    r.hi - r.lo
}

verify 'valid_range json roundtrip, untrusted decode, and schema' (r: ValidRange, raw: String) {
    assert(width(r) >= 0)
    assert_eq(json::decode<ValidRange>(json::encode(r)), Ok(r))
    match json::decode<ValidRange>(raw) {
        Ok(decoded) -> assert(decoded.lo <= decoded.hi && decoded.lo >= 0 && decoded.hi <= 1000),
        Err(_) -> (),
    }
    assert(json::schema_str<ValidRange>().contains('"x-hibana-refinement"'))
}
"##,
    )
    .unwrap();

    let rep = check_file(&ok_path).expect("verify ok.spec.hb should succeed");
    assert_eq!(rep.verified_count, 1);

    let bad_path = dir.join("bad.spec.hb");
    fs::write(
        &bad_path,
        r#"
use std -> *

pub struct Range {
    lo: int,
    hi: int,
}
pub type StrictRange = Range[r -> r.lo < r.hi]
pub type LooseRange = Range[r -> r.lo <= r.hi]

verify 'loose range is not strict range' (r: LooseRange) {
    let _s: StrictRange = r
}
"#,
    )
    .unwrap();

    let bad_err = check_file(&bad_path).expect_err("LooseRange -> StrictRange must fail");
    assert!(
        bad_err.msg.contains("反例") || bad_err.msg.contains("証明できません"),
        "unexpected verify counterexample diagnostic: {}",
        bad_err.msg
    );

    let _ = fs::remove_dir_all(&dir);
}
