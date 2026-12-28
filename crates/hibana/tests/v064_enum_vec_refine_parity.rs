//! Hibana v0.6.4 列挙型細分化型・レコードバリアント・網羅性枝刈り・フロー細分化フィールド投影・
//! コレクション長さ細分化型（Vec / Set / Map）・帰納的ループ長推論・境界検査除去の統合パリティテスト。

mod common;

use hibana::{
    check_source_with_dir, compile_to_core, emit_wasm_main_runner_mjs, eval_with_dir,
    format_source, to_js_with_dir, to_wasm_with_dir,
};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("hibana_v064_{tag}_{}_{}", std::process::id(), seq));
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

fn assert_all_four_backends_and_fmt(tag: &str, src: &str, expected_stdout: &str) {
    let dir = make_temp_dir(tag);

    let eval_out = eval_with_dir(src, None).unwrap_or_else(|e| panic!("[{tag}] eval failed: {e}"));
    assert_eq!(eval_out.stdout, expected_stdout, "[{tag}] eval stdout");

    let js_code = to_js_with_dir(src, None).unwrap_or_else(|e| panic!("[{tag}] to_js failed: {e}"));
    let (js_ok, js_stdout, js_stderr) = run_node_script(&dir, "app.mjs", &js_code);
    assert!(js_ok, "[{tag}] node js failed:\n{js_stderr}");
    assert_eq!(js_stdout, expected_stdout, "[{tag}] js stdout");

    let wasm_bytes =
        to_wasm_with_dir(src, None).unwrap_or_else(|e| panic!("[{tag}] to_wasm failed: {e}"));
    fs::write(dir.join("app.wasm"), &wasm_bytes).expect("write app.wasm");
    let wasm_runner = emit_wasm_main_runner_mjs("./app.wasm");
    let (wasm_ok, wasm_stdout, wasm_stderr) = run_node_script(&dir, "run_wasm.mjs", &wasm_runner);
    assert!(wasm_ok, "[{tag}] wasm failed:\n{wasm_stderr}");
    assert_eq!(wasm_stdout, expected_stdout, "[{tag}] wasm stdout");

    if let Some((nat_ok, code, nat_stdout, nat_stderr)) =
        common::compile_both_and_run_host_native(&dir, "app", src, None, &[])
    {
        assert!(nat_ok, "[{tag}] native exit={code:?} failed:\n{nat_stderr}");
        assert_eq!(nat_stdout, expected_stdout, "[{tag}] native stdout");
    }

    let fmt1 = format_source(src).unwrap_or_else(|e| panic!("[{tag}] fmt1 failed: {e}"));
    let fmt2 = format_source(&fmt1).unwrap_or_else(|e| panic!("[{tag}] fmt2 failed: {e}"));
    assert_eq!(fmt1, fmt2, "[{tag}] fmt idempotency");

    let _ = fs::remove_dir_all(&dir);
}

fn run_cli(subcmd: &[&str], src: &str) -> (bool, String, String) {
    let dir = make_temp_dir("cli");
    let hb_path = dir.join("case.hb");
    fs::write(&hb_path, src).expect("write case.hb");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hibana"));
    for s in subcmd {
        cmd.arg(s);
    }
    cmd.arg(&hb_path);
    let out = cmd.output().expect("run hibana cli");
    let _ = fs::remove_dir_all(&dir);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn track1_enum_refinements_record_variants_exhaustiveness_and_json_four_backends() {
    let src = r#"use std -> *
use std::json

type PositiveCents = int[n -> n >= 100 && n <= 1000000]

enum Billing {
    Free,
    Card { amount: PositiveCents, note: Option<String> },
    Invoice { amount: PositiveCents, company: String },
}

type PaidBilling = Billing[b -> b.tag() != 'Free' && b.amount >= 500]
type CardOver1000 = Billing[b -> b.is('Card') && b.amount >= 1000]

enum Role {
    Guest,
    Member,
    Admin,
}

type StaffRole = Role[r -> r.tag() != 'Guest']
type OnlyAdmin = Role[r -> r.is('Admin')]
type PresentPort = Option<int[p -> 1 <= p && p <= 65535]>[o -> o.is_some()]

enum MixedShape {
    Empty,
    Boxed { w: int, h: int },
    Pair(int, int),
}

fn settled_amount(b: PaidBilling) -> int {
    let direct = b.amount
    let extra = match b {
        Card { amount, .. } -> amount,
        Invoice { amount, company } -> amount + len(company),
    }
    direct + extra
}

fn nested_paid(opt: Option<PaidBilling>) -> int {
    match opt {
        None -> 0,
        Some(Card { amount, .. }) -> amount,
        Some(Invoice { amount, .. }) -> amount + 1,
    }
}

fn inspect_raw(b: Billing) -> String {
    if b.is('Invoice') {
        b.company
    } else {
        b.tag()
    }
}

fn main() {
    let c1: PaidBilling = Billing::Card { amount: 1200, note: None }
    let c2: CardOver1000 = Card { amount: 1500, note: Some('vip') }
    put(settled_amount(c1))
    put(nested_paid(Some(c2)))
    put(inspect_raw(Billing::Free))
    put(inspect_raw(Billing::Invoice { amount: 800, company: 'Hibana' }))

    put(refine<PaidBilling>(Billing::Free).is_err())
    put(refine<PaidBilling>(Billing::Card { amount: 200, note: None }).is_err())
    put(refine<PaidBilling>(Billing::Invoice { amount: 900, company: 'Lab' }).is_ok())

    let enc_card = json::encode(c1)
    put(str_contains(enc_card, '"type":"Card"'))
    put(str_contains(enc_card, '"amount":1200'))
    let dec_omitted = json::decode<PaidBilling>('{"type":"Card","amount":900}')
    put(dec_omitted.is_ok())
    put(json::decode<PaidBilling>('{"type":"Free"}').is_err())
    put(json::decode<PaidBilling>('{"type":"Card","amount":200}').is_err())

    let tup_enc = json::encode(MixedShape::Pair(3, 4))
    put(str_contains(tup_enc, '"value":[3,4]'))
    let rec_enc = json::encode(MixedShape::Boxed { w: 5, h: 6 })
    put(str_contains(rec_enc, '"w":5'))

    let paid_schema = json::schema_str<PaidBilling>()
    put(!str_contains(paid_schema, '"Free"'))
    put(str_contains(paid_schema, '"x-hibana-refinement"'))
    let staff_schema = json::schema_str<StaffRole>()
    put(!str_contains(staff_schema, '"Guest"'))
    put(str_contains(staff_schema, '"Member"'))
    let admin_schema = json::schema_str<OnlyAdmin>()
    put(str_contains(admin_schema, '"const":"Admin"'))
    let port_schema = json::schema_str<PresentPort>()
    put(!str_contains(port_schema, '"null"'))
    put(str_contains(port_schema, '"minimum":1'))
}
"#;

    assert_all_four_backends_and_fmt(
        "track1_enum_refine_json",
        src,
        concat!(
            "2400\n", "1500\n", "Free\n", "Hibana\n", "true\n", "true\n", "true\n", "true\n",
            "true\n", "true\n", "true\n", "true\n", "true\n", "true\n", "true\n", "true\n",
            "true\n", "true\n", "true\n", "true\n", "true\n",
        ),
    );
}

#[test]
fn track2_vec_set_map_refinements_inductive_loops_and_bounds_elision_four_backends() {
    let src = r#"use std -> *
use std::json
use std::collections -> { Map, Set }

type NonEmptyTags = Set<String>[s -> len(s) >= 1 && len(s) <= 5]
type BoundedEnv = Map<String, int>[m -> len(m) >= 1 && len(m) <= 8]

fn sum_unannotated(xs: Vec<int>) -> int {
    let mut acc = 0
    let mut i = 0
    while i < len(xs) {
        acc = acc + xs[i]
        i = i + 1
    }
    acc
}

fn double_while(xs: Vec<int>) -> Vec<int>[r -> len(r) == len(xs)] {
    let mut out: Vec<int> = []
    let mut i = 0
    while i < len(xs) {
        out = out.push(xs[i] * 2)
        i = i + 1
    }
    out
}

fn inc_for(xs: Vec<int>) -> Vec<int>[r -> len(r) == len(xs)] {
    let mut out: Vec<int> = []
    for x in xs {
        out = out.push(x + 1)
    }
    out
}

fn keep_positive(xs: Vec<int>) -> Vec<int>[r -> len(r) <= len(xs)] {
    let mut out: Vec<int> = []
    for x in xs {
        if x > 0 {
            out = out.push(x)
        }
    }
    out
}

fn head_or_zero(xs: Vec<int>) -> int {
    if !xs.is_empty() {
        xs[0]
    } else {
        0
    }
}

fn main() {
    let base = [10, 20, 30]
    put(sum_unannotated(base))
    let d = double_while(base)
    put(d[2])
    let f = inc_for(base)
    put(f[0])
    let p = keep_positive([-5, 7, 0, 9])
    put(len(p))
    put(head_or_zero([]))
    put(head_or_zero([77]))

    let mapped = [1, 2, 3, 4].map({ x -> x * 10 })
    put(mapped[3])
    let cat = concat([1, 2], [3, 4, 5])
    put(cat[4])
    let rev = reverse([5, 6, 7])
    put(rev[0])
    let rng = range(10, 14)
    put(rng[3])
    let fst = [42, 99].first()
    put(fst.value)

    let es: Set<String> = Set::empty()
    let tags: NonEmptyTags = es.insert('hibana')
    put(len(tags))
    let em: Map<String, int> = Map::empty()
    let env_map: BoundedEnv = em.insert('port', 8080)
    put(len(env_map))

    let set_schema = json::schema_str<NonEmptyTags>()
    put(str_contains(set_schema, '"minItems":1'))
    put(str_contains(set_schema, '"maxItems":5'))
    let map_schema = json::schema_str<BoundedEnv>()
    put(str_contains(map_schema, '"minProperties":1'))
    put(str_contains(map_schema, '"maxProperties":8'))
}
"#;

    let core_prog = compile_to_core(src).expect("compile_to_core for proven_in_bounds audit");
    let mut proven_gets = 0usize;
    let mut unproven_gets = 0usize;
    for func in &core_prog.functions {
        if func.name.contains("sum_unannotated") || func.name.contains("head_or_zero") {
            let dbg = format!("{func:?}");
            proven_gets += dbg.matches("proven_in_bounds: true").count();
            unproven_gets += dbg.matches("proven_in_bounds: false").count();
        }
    }
    assert!(
        proven_gets >= 2 && unproven_gets == 0,
        "expected all VecGet in sum_unannotated/head_or_zero to be proven_in_bounds (proven={proven_gets}, unproven={unproven_gets})"
    );

    assert_all_four_backends_and_fmt(
        "track2_vec_set_map_loops",
        src,
        concat!(
            "60\n", "60\n", "11\n", "2\n", "0\n", "77\n", "40\n", "5\n", "7\n", "13\n", "42\n",
            "1\n", "1\n", "true\n", "true\n", "true\n", "true\n",
        ),
    );
}

#[test]
fn compile_time_rejections_verify_proofs_counterexamples_and_lsp() {
    let bad_cases = [
        (
            "unknown_variant_in_is",
            "enum E { A, B }\nfn main() { let e = E::A\n let _ = e.is('C') }\n",
        ),
        (
            "unknown_field_in_enum_refine",
            "enum E { A, B { x: int } }\ntype T = E[e -> e.missing > 0]\nfn main() {}\n",
        ),
        (
            "uneliminated_variant_field_access",
            "enum E { A, B { x: int } }\nfn f(e: E) -> int { e.x }\nfn main() {}\n",
        ),
        (
            "non_exhaustive_refined_match",
            "enum E { Free, Card { n: int }, Inv { n: int } }\ntype Paid = E[e -> e.tag() != 'Free']\nfn f(p: Paid) -> int { match p { Card { n } -> n } }\nfn main() {}\n",
        ),
        (
            "reserved_type_field_in_json_record_variant",
            "use std::json\nenum Bad { Rec { type: String, n: int } }\nfn main() { let _ = json::encode(Bad::Rec { type: 'x', n: 1 }) }\n",
        ),
    ];
    for (name, code) in bad_cases {
        assert!(
            check_source_with_dir(code, None).is_err(),
            "{name} should be rejected at compile time"
        );
    }

    let verify_ok_src = r#"use std -> *
use std::json

type Cents = int[n -> n >= 100 && n <= 100000]
enum Pay {
    Free,
    Card { amount: Cents },
}
type ActivePay = Pay[p -> p.is('Card') && p.amount >= 500]

fn clone_double(xs: Vec<int>) -> Vec<int>[r -> len(r) == len(xs)] {
    let mut out: Vec<int> = []
    let mut i = 0
    while i < len(xs) {
        out = out.push(xs[i] * 2)
        i = i + 1
    }
    out
}

verify 'roundtrip_active_pay' (p: ActivePay) {
    let expected: Result<ActivePay, String> = Ok(p)
    assert(json::decode<ActivePay>(json::encode(p)) == expected)
}

verify 'symbolic_inductive_loop_len' (xs: Vec<int>) {
    assume(len(xs) >= 20)
    let ys = clone_double(xs)
    assert(len(ys) >= 20 && len(ys) == len(xs))
}

fn main() {}
"#;
    let (v_ok, _, v_err) = run_cli(&["verify", "--strict"], verify_ok_src);
    assert!(v_ok, "verify_ok_src failed: {v_err}");

    let verify_ce_src = r#"use std -> *

enum Pay {
    Free,
    Card { amount: int },
}
type ActivePay = Pay[p -> p.is('Card') && p.amount >= 500]

verify 'false_claim' (p: ActivePay) {
    assert(p.amount > 500)
}

fn main() {}
"#;
    let (ce_ok, ce_out, ce_err) = run_cli(&["verify"], verify_ce_src);
    assert!(!ce_ok, "false_claim should fail verify");
    let combined = format!("{ce_out}\n{ce_err}");
    assert!(
        combined.contains("Card { amount: 500 }"),
        "expected record variant counterexample 'Card {{ amount: 500 }}', got:\n{combined}"
    );

    let lsp_doc = "enum Pay {\n    Free,\n    Card { amount: int },\n}\nfn f(p: Pay) -> String {\n    p.tag()\n}\n";
    let mut child = Command::new(env!("CARGO_BIN_EXE_hibana"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn hibana lsp");
    let send_msg = |stdin: &mut std::process::ChildStdin, body: &str| {
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    };
    {
        let stdin = child.stdin.as_mut().unwrap();
        send_msg(
            stdin,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#,
        );
        send_msg(
            stdin,
            r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        );
        let escaped = lsp_doc.replace('\n', "\\n");
        let did_open = format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"file:///tmp/lsp_v064.hb","languageId":"hibana","version":1,"text":"{escaped}"}}}}}}"#
        );
        send_msg(stdin, &did_open);
        send_msg(
            stdin,
            r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///tmp/lsp_v064.hb"},"position":{"line":0,"character":6}}}"#,
        );
        send_msg(
            stdin,
            r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///tmp/lsp_v064.hb"},"position":{"line":5,"character":6}}}"#,
        );
        send_msg(
            stdin,
            r#"{"jsonrpc":"2.0","id":4,"method":"shutdown","params":null}"#,
        );
        send_msg(stdin, r#"{"jsonrpc":"2.0","method":"exit","params":null}"#);
    }
    let lsp_out = child.wait_with_output().expect("wait hibana lsp");
    assert!(lsp_out.status.success(), "lsp clean exit");
    let lsp_stdout = String::from_utf8_lossy(&lsp_out.stdout);
    assert!(
        lsp_stdout.contains("Card { amount: int }"),
        "LSP hover missing record variant formatting: {lsp_stdout}"
    );
    assert!(
        lsp_stdout.contains("\"label\":\"tag\"") && lsp_stdout.contains("\"label\":\"is\""),
        "LSP dot completion missing tag/is: {lsp_stdout}"
    );
}
