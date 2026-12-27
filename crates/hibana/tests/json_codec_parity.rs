//! Hibana v0.6.2 `std::json`（`encode<T>`, `decode<T>`, `to_value<T>`, `from_value<T>`, `parse`, `stringify`）
//! 細分化型一括検証・物理表現アンボクシング・4 バックエンド出力パリティ・`verify` 往復証明統合テスト。

mod common;

use hibana::{emit_wasm_main_runner_mjs, eval_with_dir, to_js_with_dir, to_wasm_with_dir};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hibana_v062_json_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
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

    // 1. Interpreter (Eval)
    let eval_out =
        eval_with_dir(src, base_dir).unwrap_or_else(|e| panic!("[{tag}] eval failed: {e}"));
    assert_eq!(eval_out.stdout, expected_stdout, "[{tag}] eval stdout");

    // 2. JavaScript (ESM on Node.js)
    let js_code =
        to_js_with_dir(src, base_dir).unwrap_or_else(|e| panic!("[{tag}] to_js failed: {e}"));
    let (js_ok, js_stdout, js_stderr) = run_node_script(&dir, "app.mjs", &js_code);
    assert!(js_ok, "[{tag}] node js failed:\n{js_stderr}");
    assert_eq!(js_stdout, expected_stdout, "[{tag}] js stdout");

    // 3. WebAssembly
    let wasm_bytes =
        to_wasm_with_dir(src, base_dir).unwrap_or_else(|e| panic!("[{tag}] to_wasm failed: {e}"));
    fs::write(dir.join("app.wasm"), &wasm_bytes).expect("write app.wasm");
    let wasm_runner = emit_wasm_main_runner_mjs("./app.wasm");
    let (wasm_ok, wasm_stdout, wasm_stderr) = run_node_script(&dir, "run_wasm.mjs", &wasm_runner);
    assert!(wasm_ok, "[{tag}] wasm failed:\n{wasm_stderr}");
    assert_eq!(wasm_stdout, expected_stdout, "[{tag}] wasm stdout");

    // 4. Native (Linux ELF64 + Windows PE32+ cross-build & host native run)
    if let Some((nat_ok, code, nat_stdout, nat_stderr)) =
        common::compile_both_and_run_host_native(&dir, "app", src, base_dir, &[])
    {
        assert!(nat_ok, "[{tag}] native exit={code:?} failed:\n{nat_stderr}");
        assert_eq!(nat_stdout, expected_stdout, "[{tag}] native stdout");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn std_json_refinement_validation_and_unboxing_four_backend_parity() {
    let src = r#"
use std -> *
use std::json
use std::collections -> { Map, Set }

pub type Byte = int[x -> x >= 0 && x <= 255]
pub type Port = int[x -> x >= 1 && x <= 65535]
pub type Ratio = float[x -> x >= 0.0 && x <= 1.0]
pub type Slug = String[s -> len(s) >= 2 && len(s) <= 16]

pub struct UserId(int[x -> x > 0])
pub struct Coord(int, int)

pub type NonEmptyBytes = Vec<Byte>[xs -> len(xs) >= 1 && len(xs) <= 8]

pub enum Mode {
    Fast,
    Safe,
}

pub enum Event {
    Ping,
    Text(msg: Slug),
    Resize(w: Port, h: Port),
}

pub enum ExprNode {
    Lit(n: int),
    Sum(items: Vec<ExprNode>),
}

pub struct ServerConfig {
    owner: UserId,
    host: Slug,
    port: Port,
    ratio: Ratio,
    mode: Mode,
    note: Option<String>,
    bytes: NonEmptyBytes,
    center: Coord,
}

fn eval_tree(node: ExprNode) -> int {
    match node {
        ExprNode::Lit(n) -> n,
        ExprNode::Sum(xs) -> {
            let mut acc = 0
            for x in xs {
                acc = acc + eval_tree(x)
            }
            acc
        },
    }
}

fn show_res<T>(r: Result<T, String>, on_ok: (T) -> String) -> String {
    match r {
        Ok(v) -> 'OK:' + on_ok(v),
        Err(e) -> 'ERR:' + e,
    }
}

fn main() {
    let cfg = ServerConfig {
        owner: UserId(42),
        host: 'hibana',
        port: 8080,
        ratio: 0.75,
        mode: Mode::Safe,
        note: None,
        bytes: [10, 200, 255],
        center: Coord(-3, 9),
    }
    let wire = json::encode(cfg)
    put(wire)

    let round: Result<ServerConfig, String> = json::decode(wire)
    match round {
        Ok(c) -> {
            let UserId(uid) = c.owner
            let Coord(cx, cy) = c.center
            put(`uid={uid} host={c.host} port={c.port} b0={c.bytes[0]} c={cx},{cy}`)
        },
        Err(e) -> put('UNEXPECTED:' + e),
    }

    // note フィールド省略 -> Option::None、float に整数 JSON `1` を許容、重複キーは後勝ち
    let minimal = '{"owner":7,"host":"ab","host":"edge","port":443,"ratio":1,"mode":"Fast","bytes":[0,128],"center":[1,2]}'
    let r_min = json::decode<ServerConfig>(minimal)
    put(show_res(r_min, { c ->
        let n_str = match c.note {
            Some(s) -> s,
            None -> 'none',
        }
        `{c.host}:{c.port}:{n_str}:{c.bytes.len()}`
    }))

    // 細分化型違反（パス付きエラー）
    let bad_port = '{"owner":1,"host":"ok","port":70000,"ratio":0.5,"mode":"Fast","bytes":[1],"center":[0,0]}'
    put(show_res(json::decode<ServerConfig>(bad_port), { _ -> 'ok' }))

    let bad_byte = '{"owner":1,"host":"ok","port":80,"ratio":0.5,"mode":"Fast","bytes":[12,300],"center":[0,0]}'
    put(show_res(json::decode<ServerConfig>(bad_byte), { _ -> 'ok' }))

    let bad_empty_vec = '{"owner":1,"host":"ok","port":80,"ratio":0.5,"mode":"Fast","bytes":[],"center":[0,0]}'
    put(show_res(json::decode<ServerConfig>(bad_empty_vec), { _ -> 'ok' }))

    // タグ付き enum & 再帰 enum
    let evs: Vec<Event> = [Event::Ping, Event::Text('hi'), Event::Resize(1920, 1080)]
    let ev_wire = json::encode(evs)
    put(ev_wire)
    let ev_back = json::decode<Vec<Event>>('["Ping",{"type":"Text","value":"ok"},{"type":"Resize","value":[640,480]}]')
    put(show_res(ev_back, { xs -> `{xs.len()}` }))
    let ev_bad = json::decode<Vec<Event>>('[{"type":"Resize","value":[640,0]}]')
    put(show_res(ev_bad, { _ -> 'ok' }))

    let tree = ExprNode::Sum([ExprNode::Lit(10), ExprNode::Sum([ExprNode::Lit(20), ExprNode::Lit(12)])])
    let tree_wire = json::encode(tree)
    put(show_res(json::decode<ExprNode>(tree_wire), { t -> `{eval_tree(t)}` }))

    // Map<Slug, Port> (JSON object) / Map<Port, Slug> ([[k,v]]) / Set<Port> (重複排除)
    let mut mp: Map<Slug, Port> = Map::empty()
    mp = mp.insert('http', 80).insert('https', 443)
    let mp_wire = json::encode(mp)
    put(mp_wire)
    put(show_res(json::decode<Map<Slug, Port>>(mp_wire), { m -> `{m.len()}:{m.get('https').unwrap_or(0)}` }))
    put(show_res(json::decode<Map<Slug, Port>>('{"x":80}'), { _ -> 'ok' }))

    let mut imp: Map<Port, Slug> = Map::empty()
    imp = imp.insert(80, 'web')
    let imp_wire = json::encode(imp)
    put(imp_wire)
    put(show_res(json::decode<Map<Port, Slug>>(imp_wire), { m -> m.get(80).unwrap_or('?') }))

    let st_res = json::decode<Set<Port>>('[80, 443, 80, 8080, 443]')
    put(show_res(st_res, { s -> `{s.len()}:{s.contains(8080)}` }))

    // Unicode エスケープ & UTF-16 サロゲートペア (\uD83D\uDE80 = 🚀)
    let uni = json::decode<Vec<String>>('["\\u3042\\n\\"\\\\", "\\uD83D\\uDE80"]')
    put(show_res(uni, { xs ->
        if xs.len() == 2 {
            `{xs[0].len()}:{xs[1]}:{code(xs[1])}`
        } else {
            'bad_len'
        }
    }))
}
"#;

    let expected = concat!(
        "{\"owner\":42,\"host\":\"hibana\",\"port\":8080,\"ratio\":0.75,\"mode\":\"Safe\",\"note\":null,\"bytes\":[10,200,255],\"center\":[-3,9]}\n",
        "uid=42 host=hibana port=8080 b0=10 c=-3,9\n",
        "OK:edge:443:none:2\n",
        "ERR:$.port: 細分化型の条件を満たしません (値: 70000)\n",
        "ERR:$.bytes[1]: 細分化型の条件を満たしません (値: 300)\n",
        "ERR:$.bytes: 配列の細分化型条件を満たしません (要素数: 0)\n",
        "[{\"type\":\"Ping\"},{\"type\":\"Text\",\"value\":\"hi\"},{\"type\":\"Resize\",\"value\":[1920,1080]}]\n",
        "OK:3\n",
        "ERR:$[0].value[1]: 細分化型の条件を満たしません (値: 0)\n",
        "OK:42\n",
        "{\"http\":80,\"https\":443}\n",
        "OK:2:443\n",
        "ERR:$.x: 細分化型の条件を満たしません (値: \"x\")\n",
        "[[80,\"web\"]]\n",
        "OK:web\n",
        "OK:3:true\n",
        "OK:4:🚀:128640\n",
    );

    assert_all_four_backends("json_codec_full", src, None, expected);

    // JS 出力で `Vec<Byte>` が `Uint8Array` に物理アンボクシングされていることを検査
    let js_code = to_js_with_dir(src, None).expect("compile js");
    assert!(
        js_code.contains("Uint8Array"),
        "expected Vec<Byte> decoded by std::json to unbox to Uint8Array in JS output"
    );
}

#[test]
fn std_json_decodes_sql_table_structs_with_check_refinements() {
    let dir = make_temp_dir("sql_json");
    fs::write(
        dir.join("schema.sql"),
        r#"-- struct: Product
CREATE TABLE products (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    sku TEXT NOT NULL CHECK (length(sku) >= 3),
    price_yen INTEGER NOT NULL CHECK (price_yen >= 0 AND price_yen <= 1000000),
    tag TEXT
);
"#,
    )
    .expect("write schema.sql");

    let src = r#"
use std -> *
use std::json
use schema -> { Product }

fn main() {
    let ok_raw = '{"id":10,"sku":"HB-01","price_yen":2500}'
    match json::decode<Product>(ok_raw) {
        Ok(p) -> put(`{p.id}:{p.sku}:{p.price_yen}:{p.tag.unwrap_or('none')}`),
        Err(e) -> put('ERR:' + e),
    }

    let bad_sku = '{"id":10,"sku":"X","price_yen":2500}'
    match json::decode<Product>(bad_sku) {
        Ok(_) -> put('UNEXPECTED_OK'),
        Err(e) -> put('SKU_ERR:' + e),
    }

    let bad_price = '{"id":10,"sku":"HB-02","price_yen":-50}'
    match json::decode<Product>(bad_price) {
        Ok(_) -> put('UNEXPECTED_OK'),
        Err(e) -> put('PRICE_ERR:' + e),
    }
}
"#;

    let expected = concat!(
        "10:HB-01:2500:none\n",
        "SKU_ERR:$.sku: 細分化型の条件を満たしません (値: \"X\")\n",
        "PRICE_ERR:$.price_yen: 細分化型の条件を満たしません (値: -50)\n",
    );
    assert_all_four_backends("sql_json_parity", src, Some(&dir), expected);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn std_json_rejects_non_serializable_types_at_compile_time() {
    let ref_src = r#"
use std -> *
use std::json

fn main() {
    let cell = Ref::new(10)
    let _ = json::encode(cell)
}
"#;
    let err1 = hibana::check_source_with_dir(ref_src, None).expect_err("Ref<int> must be rejected");
    assert!(
        err1.to_string().contains("Ref<T>"),
        "unexpected error for Ref: {err1}"
    );

    let fn_src = r#"
use std -> *
use std::json

fn main() {
    let f: (int) -> int = { x -> x + 1 }
    let _ = json::encode(f)
}
"#;
    let err2 = hibana::check_source_with_dir(fn_src, None).expect_err("closure must be rejected");
    assert!(
        err2.to_string().contains("関数型"),
        "unexpected error for Fn: {err2}"
    );
}

#[test]
fn std_json_formal_verification_proves_roundtrip_and_catches_invalid_refinement() {
    let valid_spec = r#"
use std -> *
use std::json

pub type Port = int[x -> x >= 1 && x <= 65535]

pub struct Endpoint {
    host: String[s -> len(s) >= 1],
    port: Port,
}

impl Eq for Endpoint {
    fn eq(self, other: Endpoint) -> bool with {} {
        self.host == other.host && self.port == other.port
    }
}

impl Display for Endpoint {
    fn to_string(self) -> String with {} {
        `{self.host}:{self.port}`
    }
}

verify 'json roundtrip preserves refined Endpoint' (ep: Endpoint) {
    let wire = json::encode(ep)
    let decoded = json::decode<Endpoint>(wire)
    assert_eq(decoded, Ok(ep))
}

verify 'untrusted json decode guarantees Endpoint invariants' (raw: String) {
    match json::decode<Endpoint>(raw) {
        Ok(ep) -> {
            assert(ep.port >= 1 && ep.port <= 65535)
            assert(len(ep.host) >= 1)
        },
        Err(_) -> (),
    }
}
"#;

    let dir = make_temp_dir("json_verify");
    let valid_path = dir.join("valid.spec.hb");
    fs::write(&valid_path, valid_spec).expect("write valid.spec.hb");
    let report = hibana::check_file(&valid_path).expect("roundtrip verify must succeed");
    assert_eq!(report.verified_count, 2);

    let unsound_spec = r#"
use std -> *
use std::json

pub type Port = int[x -> x >= 1 && x <= 65535]
pub struct RawEndpoint {
    port: int,
}
pub struct SafeEndpoint {
    port: Port,
}

verify 'unrefined port cannot always decode as SafeEndpoint' (raw: RawEndpoint) {
    let wire = json::encode(raw)
    match json::decode<SafeEndpoint>(wire) {
        Ok(_) -> (),
        Err(_) -> assert(false),
    }
}
"#;

    let unsound_path = dir.join("unsound.spec.hb");
    fs::write(&unsound_path, unsound_spec).expect("write unsound.spec.hb");
    let err = hibana::check_file(&unsound_path)
        .expect_err("unrefined RawEndpoint -> SafeEndpoint must produce counterexample");
    let _ = fs::remove_dir_all(&dir);
    let msg = err.to_string();
    assert!(
        msg.contains("反例") || msg.contains("raw"),
        "expected counterexample diagnostic, got: {msg}"
    );
}
