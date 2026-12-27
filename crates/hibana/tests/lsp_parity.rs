//! Hibana v0.6.1 `hibana lsp` E2E 統合検証スイート:
//! 1. 実サブプロセス `hibana lsp` 上での JSON-RPC 2.0 `Content-Length` 通信とライフサイクル (`initialize` -> `shutdown` -> `exit` = 0)
//! 2. `.hb` + `.spec.hb` + `.sql` (`schema.sql` / `queries.sql`) 横断の未保存 `didChange` リアルタイム細分化型証明と反例生成
//! 3. 日本語 CJK + サロゲートペア絵文字行での UTF-16 座標変換、`hover`（細分化述語・`with SqlDb`・物理表現 `uint8`）、`.sql` `-- name:` 行への `definition` ジャンプ
//! 4. 入力途中の構文エラー状態（`p.` 直後）を含む `completion`、`documentSymbol`、`formatting`、`semanticTokens/full`

use hibana::lsp::json::Json;
use hibana::lsp::rpc::{read_rpc_message, write_rpc_message};
use hibana::lsp::uri_pos::path_to_file_uri;
use std::collections::HashMap;
use std::fs;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hibana_v061_lsp_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct LspTestClient {
    child: Child,
    writer: BufWriter<ChildStdin>,
    reader: BufReader<ChildStdout>,
    next_id: i64,
    latest_diags: HashMap<String, Vec<Json>>,
}

impl LspTestClient {
    fn spawn() -> Self {
        let bin = PathBuf::from(env!("CARGO_BIN_EXE_hibana"));
        let mut child = Command::new(bin)
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn hibana lsp");
        let stdin = child.stdin.take().expect("child stdin");
        let stdout = child.stdout.take().expect("child stdout");
        Self {
            child,
            writer: BufWriter::new(stdin),
            reader: BufReader::new(stdout),
            next_id: 1,
            latest_diags: HashMap::new(),
        }
    }

    fn request(&mut self, method: &str, params: Json) -> Json {
        let id = self.next_id;
        self.next_id += 1;
        let req = Json::obj(vec![
            ("jsonrpc", Json::Str("2.0".into())),
            ("id", Json::Int(id)),
            ("method", Json::Str(method.into())),
            ("params", params),
        ]);
        write_rpc_message(&mut self.writer, &req).expect("write request");
        loop {
            let msg = read_rpc_message(&mut self.reader)
                .expect("read message")
                .expect("unexpected EOF waiting for response");
            if let Some(resp_id) = msg.get("id").and_then(Json::as_i64) {
                assert_eq!(resp_id, id, "mismatched response id");
                if let Some(err) = msg.get("error") {
                    panic!(
                        "unexpected JSON-RPC error for {method}: {}",
                        err.to_json_string()
                    );
                }
                return msg.get("result").cloned().unwrap_or(Json::Null);
            }
            self.record_notification(&msg);
        }
    }

    fn notify(&mut self, method: &str, params: Json) {
        let notif = Json::obj(vec![
            ("jsonrpc", Json::Str("2.0".into())),
            ("method", Json::Str(method.into())),
            ("params", params),
        ]);
        write_rpc_message(&mut self.writer, &notif).expect("write notification");
    }

    fn sync_diagnostics(&mut self, probe_uri: &str) {
        let _ = self.request(
            "textDocument/documentSymbol",
            Json::obj(vec![(
                "textDocument",
                Json::obj(vec![("uri", Json::Str(probe_uri.into()))]),
            )]),
        );
    }

    fn record_notification(&mut self, msg: &Json) {
        if msg.get("method").and_then(Json::as_str) == Some("textDocument/publishDiagnostics")
            && let Some(params) = msg.get("params")
            && let Some(uri) = params.get("uri").and_then(Json::as_str)
            && let Some(diags) = params.get("diagnostics").and_then(Json::as_arr)
        {
            self.latest_diags.insert(uri.to_string(), diags.to_vec());
        }
    }

    fn diags_for(&self, uri: &str) -> &[Json] {
        self.latest_diags.get(uri).map(Vec::as_slice).unwrap_or(&[])
    }

    fn did_open(&mut self, uri: &str, lang: &str, version: i64, text: &str) {
        self.notify(
            "textDocument/didOpen",
            Json::obj(vec![(
                "textDocument",
                Json::obj(vec![
                    ("uri", Json::Str(uri.into())),
                    ("languageId", Json::Str(lang.into())),
                    ("version", Json::Int(version)),
                    ("text", Json::Str(text.into())),
                ]),
            )]),
        );
    }

    fn did_change(&mut self, uri: &str, version: i64, text: &str) {
        self.notify(
            "textDocument/didChange",
            Json::obj(vec![
                (
                    "textDocument",
                    Json::obj(vec![
                        ("uri", Json::Str(uri.into())),
                        ("version", Json::Int(version)),
                    ]),
                ),
                (
                    "contentChanges",
                    Json::Arr(vec![Json::obj(vec![("text", Json::Str(text.into()))])]),
                ),
            ]),
        );
    }

    fn shutdown_and_exit(mut self) {
        let res = self.request("shutdown", Json::Null);
        assert!(res.is_null());
        self.notify("exit", Json::Null);
        let status = self.child.wait().expect("wait lsp exit");
        assert!(
            status.success(),
            "expected exit code 0 after shutdown->exit, got {status:?}"
        );
    }

    fn pos_params(uri: &str, line: i64, col: i64) -> Json {
        Json::obj(vec![
            (
                "textDocument",
                Json::obj(vec![("uri", Json::Str(uri.into()))]),
            ),
            (
                "position",
                Json::obj(vec![
                    ("line", Json::Int(line)),
                    ("character", Json::Int(col)),
                ]),
            ),
        ])
    }

    fn hover_raw(&mut self, uri: &str, line: i64, col: i64) -> Json {
        self.request("textDocument/hover", Self::pos_params(uri, line, col))
    }

    fn hover_md(&mut self, uri: &str, line: i64, col: i64) -> String {
        let resp = self.hover_raw(uri, line, col);
        resp.get("contents")
            .and_then(|c| c.get("value"))
            .and_then(Json::as_str)
            .unwrap_or_else(|| panic!("expected hover at {line}:{col}, got {resp:?}"))
            .to_string()
    }

    fn def_line(&mut self, uri: &str, line: i64, col: i64) -> Option<i64> {
        let resp = self.request("textDocument/definition", Self::pos_params(uri, line, col));
        resp.get("range")
            .and_then(|r| r.get("start"))
            .and_then(|s| s.get("line"))
            .and_then(Json::as_i64)
    }
}

fn write_sql_workspace(dir: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let db_dir = dir.join("db");
    fs::create_dir_all(&db_dir).unwrap();

    let schema_path = db_dir.join("schema.sql");
    fs::write(
        &schema_path,
        "-- struct: Product\n\
         CREATE TABLE products (\n\
             id INTEGER PRIMARY KEY,\n\
             title TEXT NOT NULL CHECK (length(title) >= 2),\n\
             price INTEGER NOT NULL CHECK (price >= 0)\n\
         );\n",
    )
    .unwrap();

    let queries_path = db_dir.join("queries.sql");
    fs::write(
        &queries_path,
        "-- SQL クエリ集\n\
         -- name: insert_product :one\n\
         INSERT INTO products (title, price)\n\
         VALUES (:title, :price)\n\
         RETURNING *;\n\
         \n\
         -- name: list_products :many\n\
         SELECT id, title, price FROM products ORDER BY id ASC;\n",
    )
    .unwrap();

    let spec_path = db_dir.join("queries.spec.hb");
    fs::write(
        &spec_path,
        "use std -> { assert }\n\
         \n\
         verify 'product price CHECK refinement holds' (p: Product) {\n\
             assert(p.price >= 0)\n\
         }\n",
    )
    .unwrap();

    let app_path = dir.join("app.hb");
    fs::write(
        &app_path,
        "use std -> *\n\
         use std::sql -> *\n\
         use db::queries -> *\n\
         \n\
         pub fn add_tea() -> Result<int, String> with SqlDb {\n\
             let tag: Byte = 7\n\
             /* 日本語 🚀 */ let created = insert_product('matcha', 200)?\n\
             match created {\n\
                 Some(p) -> Ok(p.price + tag),\n\
                 None -> Ok(0),\n\
             }\n\
         }\n",
    )
    .unwrap();

    (schema_path, queries_path, spec_path, app_path)
}

#[test]
fn lsp_cross_file_unsaved_sql_check_and_spec_counterexample_live() {
    let dir = make_temp_dir("cross_file_live");
    let (schema_path, _queries_path, spec_path, app_path) = write_sql_workspace(&dir);

    let schema_uri = path_to_file_uri(&schema_path);
    let spec_uri = path_to_file_uri(&spec_path);
    let app_uri = path_to_file_uri(&app_path);

    let mut client = LspTestClient::spawn();
    let init = client.request(
        "initialize",
        Json::obj(vec![("capabilities", Json::obj(vec![]))]),
    );
    assert!(
        init.get("capabilities")
            .and_then(|c| c.get("hoverProvider"))
            .and_then(Json::as_bool)
            == Some(true)
    );
    client.notify("initialized", Json::obj(vec![]));

    let orig_app = fs::read_to_string(&app_path).unwrap();
    let orig_schema = fs::read_to_string(&schema_path).unwrap();
    let orig_spec = fs::read_to_string(&spec_path).unwrap();

    client.did_open(&app_uri, "hibana", 1, &orig_app);
    client.did_open(&schema_uri, "sql", 1, &orig_schema);
    client.did_open(&spec_uri, "hibana", 1, &orig_spec);
    client.sync_diagnostics(&app_uri);
    assert!(
        client.diags_for(&app_uri).is_empty(),
        "clean app.hb had diagnostics: {:?}",
        client.diags_for(&app_uri)
    );
    assert!(
        client.diags_for(&spec_uri).is_empty(),
        "clean queries.spec.hb had diagnostics: {:?}",
        client.diags_for(&spec_uri)
    );

    // 1. `app.hb` を未保存編集して負の価格 `-5` を渡すと細分化型エラーが即座に出る
    let bad_app = orig_app.replace("200", "-5");
    client.did_change(&app_uri, 2, &bad_app);
    client.sync_diagnostics(&app_uri);
    assert!(
        !client.diags_for(&app_uri).is_empty(),
        "expected refinement diagnostic for -5"
    );

    // 2. `app.hb` を `200` に戻すと診断が `[]` にクリアされる
    client.did_change(&app_uri, 3, &orig_app);
    client.sync_diagnostics(&app_uri);
    assert!(client.diags_for(&app_uri).is_empty());

    // 3. ディスク上の `schema.sql` は一切書き換えず、`didChange` だけで `CHECK (price >= 500)` に引き上げると
    //    依存元の `app.hb` (`200` を渡している) が自動再検証されて細分化エラーになる
    let stricter_schema = orig_schema.replace("price >= 0", "price >= 500");
    client.did_change(&schema_uri, 2, &stricter_schema);
    client.sync_diagnostics(&app_uri);
    let app_diags = client.diags_for(&app_uri);
    assert!(
        !app_diags.is_empty(),
        "expected app.hb to fail CHECK (price >= 500) when passing 200 on unsaved schema.sql edit"
    );

    // 4. `queries.spec.hb` に誤った定理 `p.price >= 1000` を未保存入力すると具体反例（例: 500）が返る
    let false_spec = "use std -> { assert }\nverify 'too strict' (p: Product) {\n    assert(p.price >= 1000)\n}\n";
    client.did_change(&spec_uri, 2, false_spec);
    client.sync_diagnostics(&spec_uri);
    let spec_diags = client.diags_for(&spec_uri);
    assert!(
        !spec_diags.is_empty(),
        "expected verify counterexample diagnostic"
    );
    let spec_msg = spec_diags[0]
        .get("message")
        .and_then(Json::as_str)
        .unwrap_or("");
    assert!(
        spec_msg.contains("反例") || spec_msg.contains("証明"),
        "unexpected verify diagnostic message: {spec_msg}"
    );

    client.shutdown_and_exit();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn lsp_utf16_cjk_emoji_hover_and_jump_into_sql_line() {
    let dir = make_temp_dir("utf16_nav");
    let (_schema_path, queries_path, _spec_path, app_path) = write_sql_workspace(&dir);
    let queries_uri = path_to_file_uri(&queries_path);
    let app_uri = path_to_file_uri(&app_path);

    let mut client = LspTestClient::spawn();
    let _ = client.request(
        "initialize",
        Json::obj(vec![("capabilities", Json::obj(vec![]))]),
    );
    client.notify("initialized", Json::obj(vec![]));

    let app_text = fs::read_to_string(&app_path).unwrap();
    client.did_open(&app_uri, "hibana", 1, &app_text);
    client.sync_diagnostics(&app_uri);
    assert!(client.diags_for(&app_uri).is_empty());

    // 6 行目 (0-based): `    /* 日本語 🚀 */ let created = insert_product('matcha', 200)?`
    // `🚀` は UTF-16 で 2 コード単位（サロゲートペア）なので、その右側の `insert_product` の UTF-16 列を計算してクエリする
    let line6 = app_text.lines().nth(6).unwrap();
    let byte_idx = line6.find("insert_product").unwrap();
    let utf16_col: u32 = line6[..byte_idx]
        .chars()
        .map(|c| c.len_utf16() as u32)
        .sum();

    let hover = client.request(
        "textDocument/hover",
        Json::obj(vec![
            (
                "textDocument",
                Json::obj(vec![("uri", Json::Str(app_uri.clone()))]),
            ),
            (
                "position",
                Json::obj(vec![
                    ("line", Json::Int(6)),
                    ("character", Json::Int((utf16_col + 3) as i64)),
                ]),
            ),
        ]),
    );
    let hover_val = hover
        .get("contents")
        .and_then(|c| c.get("value"))
        .and_then(Json::as_str)
        .expect("hover markdown string");
    assert!(hover_val.contains("insert_product"), "hover={hover_val}");
    assert!(hover_val.contains("price >= 0"), "hover={hover_val}");
    assert!(hover_val.contains("SqlDb"), "hover={hover_val}");

    // `definition` で `app.hb` から `db/queries.sql` の `-- name: insert_product :one` (0-based line 1) へ飛ぶ
    let def_loc = client.request(
        "textDocument/definition",
        Json::obj(vec![
            (
                "textDocument",
                Json::obj(vec![("uri", Json::Str(app_uri.clone()))]),
            ),
            (
                "position",
                Json::obj(vec![
                    ("line", Json::Int(6)),
                    ("character", Json::Int((utf16_col + 3) as i64)),
                ]),
            ),
        ]),
    );
    let def_uri = def_loc.get("uri").and_then(Json::as_str).expect("def uri");
    assert_eq!(def_uri, queries_uri);
    let def_line = def_loc
        .get("range")
        .and_then(|r| r.get("start"))
        .and_then(|s| s.get("line"))
        .and_then(Json::as_i64);
    assert_eq!(def_line, Some(1), "expected 0-based line 1 in queries.sql");

    // 5 行目 (0-based): `let tag: Byte = 7` の `tag` および `Byte` のホバーに物理表現 `uint8` が含まれ、`:` 直後の空白では親関数へ誤フォールバックしない
    let line5 = app_text.lines().nth(5).unwrap();
    let tag_col = line5.find("tag").unwrap() as i64;
    let byte_ty_col = line5.find("Byte").unwrap() as i64;
    let space_col = line5.find(": Byte").unwrap() as i64 + 1;
    for col in [tag_col, byte_ty_col] {
        let byte_hover = client.request(
            "textDocument/hover",
            Json::obj(vec![
                (
                    "textDocument",
                    Json::obj(vec![("uri", Json::Str(app_uri.clone()))]),
                ),
                (
                    "position",
                    Json::obj(vec![("line", Json::Int(5)), ("character", Json::Int(col))]),
                ),
            ]),
        );
        let bh_val = byte_hover
            .get("contents")
            .and_then(|c| c.get("value"))
            .and_then(Json::as_str)
            .expect("Byte hover");
        assert!(
            bh_val.contains("uint8"),
            "expected uint8 physical rep in hover at col {col}: {bh_val}"
        );
    }
    let ws_hover = client.request(
        "textDocument/hover",
        Json::obj(vec![
            (
                "textDocument",
                Json::obj(vec![("uri", Json::Str(app_uri.clone()))]),
            ),
            (
                "position",
                Json::obj(vec![
                    ("line", Json::Int(5)),
                    ("character", Json::Int(space_col)),
                ]),
            ),
        ]),
    );
    assert!(
        ws_hover.is_null(),
        "whitespace inside function body must not fall back to enclosing fn hover: {ws_hover:?}"
    );

    client.shutdown_and_exit();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn lsp_completion_formatting_semantic_tokens_and_clean_shutdown() {
    let dir = make_temp_dir("features");
    let (_schema_path, queries_path, _spec_path, app_path) = write_sql_workspace(&dir);
    let queries_uri = path_to_file_uri(&queries_path);
    let app_uri = path_to_file_uri(&app_path);

    let mut client = LspTestClient::spawn();
    let _ = client.request(
        "initialize",
        Json::obj(vec![("capabilities", Json::obj(vec![]))]),
    );
    client.notify("initialized", Json::obj(vec![]));

    let app_text = fs::read_to_string(&app_path).unwrap();
    let queries_text = fs::read_to_string(&queries_path).unwrap();
    client.did_open(&app_uri, "hibana", 1, &app_text);
    client.did_open(&queries_uri, "sql", 1, &queries_text);
    client.sync_diagnostics(&app_uri);

    // 1. スコープ & SQL インポート補完 (`insert_product`, `list_products`, `Product`, `tag`)
    let comps = client.request(
        "textDocument/completion",
        Json::obj(vec![
            (
                "textDocument",
                Json::obj(vec![("uri", Json::Str(app_uri.clone()))]),
            ),
            (
                "position",
                Json::obj(vec![("line", Json::Int(7)), ("character", Json::Int(4))]),
            ),
        ]),
    );
    let labels: Vec<&str> = comps
        .as_arr()
        .unwrap()
        .iter()
        .filter_map(|c| c.get("label").and_then(Json::as_str))
        .collect();
    assert!(labels.contains(&"insert_product"), "labels={labels:?}");
    assert!(labels.contains(&"list_products"), "labels={labels:?}");
    assert!(labels.contains(&"Product"), "labels={labels:?}");
    assert!(labels.contains(&"tag"), "labels={labels:?}");

    // 2. 入力途中の構文エラー状態 (`p.` 直後でまだフィールド名未入力) でも直前キャッシュから `.` 補完が返る
    let mid_typing = app_text.replace("p.price + tag", "p.");
    client.did_change(&app_uri, 2, &mid_typing);
    let dot_line = mid_typing.lines().nth(8).unwrap();
    let dot_col = dot_line.find("p.").unwrap() + 2;
    let dot_comps = client.request(
        "textDocument/completion",
        Json::obj(vec![
            (
                "textDocument",
                Json::obj(vec![("uri", Json::Str(app_uri.clone()))]),
            ),
            (
                "position",
                Json::obj(vec![
                    ("line", Json::Int(8)),
                    ("character", Json::Int(dot_col as i64)),
                ]),
            ),
        ]),
    );
    let dot_labels: Vec<&str> = dot_comps
        .as_arr()
        .unwrap()
        .iter()
        .filter_map(|c| c.get("label").and_then(Json::as_str))
        .collect();
    assert!(dot_labels.contains(&"price"), "dot_labels={dot_labels:?}");
    assert!(dot_labels.contains(&"title"), "dot_labels={dot_labels:?}");

    // 3. `.hb` と `.sql` 両方の `semanticTokens/full` (5 の倍数要素かつ非空)
    client.did_change(&app_uri, 3, &app_text);
    for uri in [&app_uri, &queries_uri] {
        let sem = client.request(
            "textDocument/semanticTokens/full",
            Json::obj(vec![(
                "textDocument",
                Json::obj(vec![("uri", Json::Str(uri.clone()))]),
            )]),
        );
        let data = sem
            .get("data")
            .and_then(Json::as_arr)
            .expect("semantic data");
        assert!(!data.is_empty(), "empty semantic tokens for {uri}");
        assert_eq!(data.len() % 5, 0);
    }

    // 4. `formatting` が崩れたインデントの `.hb` を `hibana fmt` と同一テキストに整形する
    let messy_path = dir.join("messy.hb");
    let messy_uri = path_to_file_uri(&messy_path);
    let messy_src = "fn   add(a:int,b:int)->int{\na+b\n}\n";
    client.did_open(&messy_uri, "hibana", 1, messy_src);
    let edits = client.request(
        "textDocument/formatting",
        Json::obj(vec![
            (
                "textDocument",
                Json::obj(vec![("uri", Json::Str(messy_uri))]),
            ),
            ("options", Json::obj(vec![("tabSize", Json::Int(4))])),
        ]),
    );
    let edit_arr = edits.as_arr().expect("edits array");
    assert_eq!(edit_arr.len(), 1);
    let new_text = edit_arr[0].get("newText").and_then(Json::as_str).unwrap();
    assert_eq!(new_text, hibana::format_source(messy_src).unwrap());

    client.shutdown_and_exit();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn lsp_custom_macro_quote_branch_docstrings_and_no_parent_scope_leak() {
    let dir = make_temp_dir("macro_quote_doc");
    let main_path = dir.join("macro_demo.hb");
    let main_uri = path_to_file_uri(&main_path);
    let src = "\
use std -> *

/// 注釈タグの構文規則
syntax Annotation = '@' ~ ident:Ident ~ '(' name:String ')'

/// タグ種別に応じてブロックを装飾展開するマクロ
macro TaggedBlock(ann:Annotation block:Block) {
    if str_of(ann.ident) == 'section' {
        quote {
            /// セクション分岐: 見出し `${ann.name}` の開始・終了ログを出力します
            put('[section] ' + ${ann.name})
            $block
        }
    } else {
        quote {
            /// 汎用タグ分岐: `@${ann.ident}` (${ann.name}) としてそのまま実行します
            $block
        }
    }
}

/// 2つの整数を加算して返す関数
pub fn add_pair(a: int, b: int) -> int with {} {
    a + b
}

fn main() {
    let v = add_pair(10, 20)
    @section('math test') {
        put(v.to_string())
    }
    @memo('draft note') {
        put('done')
    }
}
";
    fs::write(&main_path, src).unwrap();

    let mut client = LspTestClient::spawn();
    let _ = client.request(
        "initialize",
        Json::obj(vec![("capabilities", Json::obj(vec![]))]),
    );
    client.notify("initialized", Json::obj(vec![]));
    client.did_open(&main_uri, "hibana", 1, src);
    client.sync_diagnostics(&main_uri);
    assert!(
        client.diags_for(&main_uri).is_empty(),
        "unexpected diags: {:?}",
        client.diags_for(&main_uri)
    );

    let find_line_col = |needle: &str| -> (i64, i64) {
        for (idx, line) in src.lines().enumerate() {
            if let Some(byte_pos) = line.find(needle) {
                let col: u32 = line[..byte_pos].chars().map(|c| c.len_utf16() as u32).sum();
                return (idx as i64, col as i64);
            }
        }
        panic!("needle not found: {needle}");
    };

    // 1. `@section` にホバーすると `fn main()` に誤フォールバックせず、
    //    `macro TaggedBlock` のシグネチャ・外側 `///`・`section` 側の `quote { /// ... }` 分岐展開テキストが返る
    let (sec_line, sec_col) = find_line_col("@section");
    let sec_md = client.hover_md(&main_uri, sec_line, sec_col + 3);
    assert!(
        !sec_md.contains("fn main"),
        "must not leak enclosing fn main: {sec_md}"
    );
    assert!(sec_md.contains("macro TaggedBlock"), "sec_md={sec_md}");
    assert!(
        sec_md.contains("タグ種別に応じてブロックを装飾展開するマクロ"),
        "missing outer macro docstring: {sec_md}"
    );
    assert!(
        sec_md.contains("セクション分岐: 見出し `math test` の開始・終了ログを出力します"),
        "missing interpolated quote branch docstring: {sec_md}"
    );
    assert!(
        !sec_md.contains("汎用タグ分岐"),
        "must not include unselected quote branch docstring: {sec_md}"
    );

    // `@section` で定義ジャンプすると `macro TaggedBlock` の宣言行へ飛ぶ
    let (macro_decl_line, _) = find_line_col("macro TaggedBlock");
    assert_eq!(
        client.def_line(&main_uri, sec_line, sec_col + 3),
        Some(macro_decl_line)
    );

    // 2. `@memo` にホバーすると else 側の `quote { /// ... }` 分岐展開テキスト（`@memo` / `draft note`）に切り替わる
    let (memo_line, memo_col) = find_line_col("@memo");
    let memo_md = client.hover_md(&main_uri, memo_line, memo_col + 2);
    assert!(
        memo_md.contains("タグ種別に応じてブロックを装飾展開するマクロ"),
        "memo_md={memo_md}"
    );
    assert!(
        memo_md.contains("汎用タグ分岐: `@memo` (draft note) としてそのまま実行します"),
        "memo_md={memo_md}"
    );
    assert!(!memo_md.contains("セクション分岐"), "memo_md={memo_md}");

    // 3. マクロブロック内部の `v` や通常の `add_pair` 呼び出しではそれぞれの型・関数の `///` docstring が出る
    let (call_line, call_col) = find_line_col("add_pair(10");
    let fn_md = client.hover_md(&main_uri, call_line, call_col + 2);
    assert!(
        fn_md.contains("2つの整数を加算して返す関数"),
        "fn_md={fn_md}"
    );

    // 数値リテラル `10` 上では `add_pair` や `let v` や `fn main` に誤爆せず Null を返す
    let (_, lit_col) = find_line_col("10, 20");
    let lit_hover = client.hover_raw(&main_uri, call_line, lit_col + 1);
    assert!(
        lit_hover.is_null(),
        "numeric literal inside call must not trigger callee/fn hover: {lit_hover:?}"
    );

    client.shutdown_and_exit();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn lsp_for_loop_binder_hover_displays_literal_candidates_and_def_jump() {
    let dir = make_temp_dir("for_loop_candidates");
    let main_path = dir.join("main.hb");
    let main_uri = path_to_file_uri(&main_path);

    let src = "pub type Digit = int[d -> 0 <= d && d < 10]\n\
pub fn parse_digit(s: String) -> Result<Digit, String> with {} {\n\
    let n = s.parse_int()?\n\
    if 0 <= n && n < 10 { Ok(n) } else { Err('not a digit') }\n\
}\n\
fn main() {\n\
    let digits: Vec<Digit> = [1, 3, 5, 7]\n\
    for v in digits {\n\
        put(v.to_string())\n\
    }\n\
    for sample in ['7', '42'] {\n\
        match parse_digit(sample) {\n\
            Ok(digit) -> put(digit.to_string()),\n\
            Err(e) -> put(e),\n\
        }\n\
    }\n\
    for idx in 0..4 {\n\
        put(idx.to_string())\n\
    }\n\
}\n";
    fs::write(&main_path, src).unwrap();

    let mut client = LspTestClient::spawn();
    let _ = client.request(
        "initialize",
        Json::obj(vec![("capabilities", Json::obj(vec![]))]),
    );
    client.notify("initialized", Json::obj(vec![]));
    client.did_open(&main_uri, "hibana", 1, src);
    client.sync_diagnostics(&main_uri);
    assert!(
        client.diags_for(&main_uri).is_empty(),
        "unexpected diags: {:?}",
        client.diags_for(&main_uri)
    );

    let find_pos = |needle: &str, char_offset: i64| -> (i64, i64) {
        for (idx, line) in src.lines().enumerate() {
            if let Some(byte_pos) = line.find(needle) {
                let col: u32 = line[..byte_pos].chars().map(|c| c.len_utf16() as u32).sum();
                return (idx as i64, col as i64 + char_offset);
            }
        }
        panic!("needle not found: {needle}");
    };

    // 1. `for sample in ['7', '42']` の束縛子と本体内 `parse_digit(sample)` の両方で `'7', '42'` を表示
    let (for_sample_line, for_sample_col) = find_pos("for sample in", 5);
    let sample_bind_md = client.hover_md(&main_uri, for_sample_line, for_sample_col);
    assert!(
        sample_bind_md.contains("let sample: String") && sample_bind_md.contains("'7', '42'"),
        "sample_bind_md={sample_bind_md}"
    );
    let (use_sample_line, use_sample_col) = find_pos("parse_digit(sample)", 13);
    let sample_use_md = client.hover_md(&main_uri, use_sample_line, use_sample_col);
    assert!(
        sample_use_md.contains("let sample: String") && sample_use_md.contains("'7', '42'"),
        "sample_use_md={sample_use_md}"
    );
    assert_eq!(
        client.def_line(&main_uri, use_sample_line, use_sample_col),
        Some(for_sample_line)
    );

    // 2. 不変ローカル配列 `digits` 経由の `for v in digits` でも `1, 3, 5, 7` と `uint8` を表示
    let (for_v_line, for_v_col) = find_pos("for v in digits", 4);
    let v_md = client.hover_md(&main_uri, for_v_line, for_v_col);
    assert!(
        v_md.contains("let v: Digit") && v_md.contains("1, 3, 5, 7") && v_md.contains("uint8"),
        "v_md={v_md}"
    );

    // 3. `for idx in 0..4` でも `$for_start` を漏らさず `0, 1, 2, 3` と `uint8` を表示
    let (for_idx_line, for_idx_col) = find_pos("for idx in 0..4", 5);
    let idx_md = client.hover_md(&main_uri, for_idx_line, for_idx_col);
    assert!(
        idx_md.contains("idx >= 0 && idx < 4")
            && idx_md.contains("0, 1, 2, 3")
            && idx_md.contains("uint8")
            && !idx_md.contains("$for_"),
        "idx_md={idx_md}"
    );

    client.shutdown_and_exit();
    let _ = fs::remove_dir_all(&dir);
}
