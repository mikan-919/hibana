//! 外部依存ゼロの純 Rust Language Server (`hibana lsp`, LSP 3.17 / JSON-RPC 2.0)。
//!
//! `.hb`・`.spec.hb`・`.sql`（および `schema.sql` / `migrations/*.sql`）の未保存バッファを横断して
//! リアルタイム型検査・`CHECK` 細分化型証明・`verify` 具体反例表示・物理表現ホバー・`.sql` 定義ジャンプ・
//! 補完・フォーマット・セマンティックトークンを提供する。

pub mod json;
pub mod rpc;
pub mod semantic;
pub mod state;
pub mod uri_pos;

use json::Json;
use rpc::{read_rpc_message, write_rpc_message};
use semantic::{SEMANTIC_TOKEN_MODIFIERS, SEMANTIC_TOKEN_TYPES};
use state::WorkspaceState;
use std::io::{self, BufRead, BufReader, BufWriter, Write};

/// 標準入出力上で LSP サーバーを起動し、終了コード（正常 `shutdown` -> `exit` なら `0`）を返す。
pub fn run_stdio_server() -> i32 {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = BufReader::new(stdin.lock());
    let writer = BufWriter::new(stdout.lock());
    run_server_on_streams(reader, writer)
}

/// 任意の入出力ストリーム上で LSP メッセージループを実行する（統合テストおよび `hibana lsp` 共用）。
pub fn run_server_on_streams<R: BufRead, W: Write>(mut reader: R, mut writer: W) -> i32 {
    let mut ws = WorkspaceState::default();
    let mut shutdown_requested = false;

    while let Ok(Some(msg)) = read_rpc_message(&mut reader) {
        let id_opt = msg.get("id").cloned();
        let method = msg.get("method").and_then(Json::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Json::Null);

        if method == "exit" {
            return if shutdown_requested { 0 } else { 1 };
        }

        if let Some(req_id) = id_opt {
            if shutdown_requested {
                let resp =
                    make_error_response(req_id, -32600, "shutdown 後のリクエストは受け付けません");
                let _ = write_rpc_message(&mut writer, &resp);
                continue;
            }
            let resp = match method {
                "initialize" => make_ok_response(req_id, build_initialize_result()),
                "shutdown" => {
                    shutdown_requested = true;
                    make_ok_response(req_id, Json::Null)
                }
                "textDocument/hover" => {
                    let (uri, line, col) = extract_doc_pos(&params);
                    make_ok_response(req_id, ws.handle_hover(&uri, line, col))
                }
                "textDocument/definition" => {
                    let (uri, line, col) = extract_doc_pos(&params);
                    make_ok_response(req_id, ws.handle_definition(&uri, line, col))
                }
                "textDocument/references" => {
                    let (uri, line, col) = extract_doc_pos(&params);
                    let include_decl = params
                        .get("context")
                        .and_then(|c| c.get("includeDeclaration"))
                        .and_then(Json::as_bool)
                        .unwrap_or(true);
                    make_ok_response(req_id, ws.handle_references(&uri, line, col, include_decl))
                }
                "textDocument/documentSymbol" => {
                    let uri = extract_doc_uri(&params);
                    make_ok_response(req_id, ws.handle_document_symbol(&uri))
                }
                "textDocument/completion" => {
                    let (uri, line, col) = extract_doc_pos(&params);
                    make_ok_response(req_id, ws.handle_completion(&uri, line, col))
                }
                "textDocument/formatting" => {
                    let uri = extract_doc_uri(&params);
                    make_ok_response(req_id, ws.handle_formatting(&uri))
                }
                "textDocument/semanticTokens/full" => {
                    let uri = extract_doc_uri(&params);
                    make_ok_response(req_id, ws.handle_semantic_tokens(&uri))
                }
                _ => make_error_response(
                    req_id,
                    -32601,
                    &format!("未対応の LSP メソッドです: {method}"),
                ),
            };
            if write_rpc_message(&mut writer, &resp).is_err() {
                return 1;
            }
        } else {
            let notifs = match method {
                "textDocument/didOpen" => {
                    if let Some(td) = params.get("textDocument") {
                        let uri = td.get("uri").and_then(Json::as_str).unwrap_or("");
                        let ver = td.get("version").and_then(Json::as_i64).unwrap_or(0);
                        let text = td
                            .get("text")
                            .and_then(Json::as_str)
                            .unwrap_or("")
                            .to_string();
                        ws.on_did_open(uri, ver, text)
                    } else {
                        Vec::new()
                    }
                }
                "textDocument/didChange" => {
                    let uri = extract_doc_uri(&params);
                    let ver = params
                        .get("textDocument")
                        .and_then(|td| td.get("version"))
                        .and_then(Json::as_i64)
                        .unwrap_or(0);
                    let latest_text = params
                        .get("contentChanges")
                        .and_then(Json::as_arr)
                        .and_then(|arr| arr.last())
                        .and_then(|c| c.get("text"))
                        .and_then(Json::as_str)
                        .map(str::to_string);
                    if let Some(text) = latest_text {
                        ws.on_did_change(&uri, ver, text)
                    } else {
                        Vec::new()
                    }
                }
                "textDocument/didSave" => {
                    let uri = extract_doc_uri(&params);
                    let text_opt = params
                        .get("text")
                        .and_then(Json::as_str)
                        .map(str::to_string);
                    ws.on_did_save(&uri, text_opt)
                }
                "textDocument/didClose" => {
                    let uri = extract_doc_uri(&params);
                    ws.on_did_close(&uri)
                }
                _ => Vec::new(),
            };
            for notif in notifs {
                if write_rpc_message(&mut writer, &notif).is_err() {
                    return 1;
                }
            }
        }
    }

    0
}

fn build_initialize_result() -> Json {
    let tok_types: Vec<Json> = SEMANTIC_TOKEN_TYPES
        .iter()
        .map(|s| Json::Str((*s).to_string()))
        .collect();
    let tok_mods: Vec<Json> = SEMANTIC_TOKEN_MODIFIERS
        .iter()
        .map(|s| Json::Str((*s).to_string()))
        .collect();

    Json::obj(vec![
        (
            "capabilities",
            Json::obj(vec![
                ("positionEncoding", Json::Str("utf-16".into())),
                (
                    "textDocumentSync",
                    Json::obj(vec![
                        ("openClose", Json::Bool(true)),
                        ("change", Json::Int(1)),
                        ("save", Json::obj(vec![("includeText", Json::Bool(true))])),
                    ]),
                ),
                ("hoverProvider", Json::Bool(true)),
                ("definitionProvider", Json::Bool(true)),
                ("referencesProvider", Json::Bool(true)),
                ("documentSymbolProvider", Json::Bool(true)),
                ("documentFormattingProvider", Json::Bool(true)),
                (
                    "completionProvider",
                    Json::obj(vec![(
                        "triggerCharacters",
                        Json::Arr(vec![Json::Str(".".into()), Json::Str(":".into())]),
                    )]),
                ),
                (
                    "semanticTokensProvider",
                    Json::obj(vec![
                        (
                            "legend",
                            Json::obj(vec![
                                ("tokenTypes", Json::Arr(tok_types)),
                                ("tokenModifiers", Json::Arr(tok_mods)),
                            ]),
                        ),
                        ("full", Json::Bool(true)),
                    ]),
                ),
            ]),
        ),
        (
            "serverInfo",
            Json::obj(vec![
                ("name", Json::Str("hibana-lsp".into())),
                ("version", Json::Str(env!("CARGO_PKG_VERSION").into())),
            ]),
        ),
    ])
}

fn extract_doc_uri(params: &Json) -> String {
    params
        .get("textDocument")
        .and_then(|td| td.get("uri"))
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string()
}

fn extract_doc_pos(params: &Json) -> (String, u32, u32) {
    let uri = extract_doc_uri(params);
    let pos = params.get("position");
    let line = pos
        .and_then(|p| p.get("line"))
        .and_then(Json::as_u32)
        .unwrap_or(0);
    let col = pos
        .and_then(|p| p.get("character"))
        .and_then(Json::as_u32)
        .unwrap_or(0);
    (uri, line, col)
}

fn make_ok_response(id: Json, result: Json) -> Json {
    Json::obj(vec![
        ("jsonrpc", Json::Str("2.0".into())),
        ("id", id),
        ("result", result),
    ])
}

fn make_error_response(id: Json, code: i64, message: &str) -> Json {
    Json::obj(vec![
        ("jsonrpc", Json::Str("2.0".into())),
        ("id", id),
        (
            "error",
            Json::obj(vec![
                ("code", Json::Int(code)),
                ("message", Json::Str(message.to_string())),
            ]),
        ),
    ])
}
