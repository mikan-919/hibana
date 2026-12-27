# AGENTS.md

hibana（v0.6）は外部サードパーティ依存ゼロの純 Rust（Rust 2024）で実装した静的型付け言語です。純 Rust 区間/LIA/McCormick 証明器による細分化型と物理表現アンボクシング、`verify` と `.spec.hb` による全入力形式検証、コード生成ゼロの `.sql` 直接インポート（`CHECK` 細分化型変換と `std::sql::SqlDb`）、UFCS、`trait` と分離された単相化ジェネリック `capability`（`with ... in` 代数的効果と色なし非同期）、クロージャを貫通する `?` / `try` エラー処理、単相化ジェネリクス、衛生構文マクロ、および内蔵 `hibana lsp` を持ち、単一の `Typed Core IR` からインタプリタ・JavaScript・WebAssembly・x86-64 ネイティブ（Linux ELF64 / Windows PE32+ `.exe`）の 4 系統へ出力します。

言語仕様は `docs/spec.md`、パイプラインと `Typed Core IR` の設計不変条件は `docs/architecture.md` にあります。

## 開発環境と品質ゲート

Nix の flake（Rust ツールチェーン、Node.js）を使用します。

```sh
nix develop -c cargo fmt --check
nix develop -c cargo clippy --workspace --all-targets -- -D warnings
nix develop -c sh -c 'RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps'
nix develop -c cargo test --workspace
```

CLI コマンド:

```sh
nix develop -c cargo run -q -p hibana -- <ファイル.hb>
nix develop -c cargo run -q -p hibana -- check <ファイル.hb...>
nix develop -c cargo run -q -p hibana -- build <ファイル.hb> [-t <js|wasm|native|linux-x64|windows-x64>] [-o <出力先|->]
nix develop -c cargo run -q -p hibana -- test <ファイル.hb...>
nix develop -c cargo run -q -p hibana -- fmt <ファイル.hb...>
nix develop -c cargo run -q -p hibana -- verify <パス...> [--strict]
nix develop -c cargo run -q -p hibana -- lsp
```

## アーキテクチャ不変条件

1. **外部依存ゼロ**: `Cargo.lock` にはワークスペース内の `hibana*` クレート以外を一切追加しません（C/C++ FFI や外部コード生成クレートも禁止）。
2. **完全一方通行パイプラインと物理分離**: `hibana-eval`、`hibana-js`、`hibana-wasm`、`hibana-native` は `hibana-core` と `hibana-span` のみに依存します。フロントエンド（`hibana-syntax`, `hibana-hir`）や型検査器（`hibana-check`）への依存追加および AST のミュータブル書き換えは禁止です。
3. **ファイル粒度**: 各 `.rs` ファイルは概ね 900 行以下に分割して責務を明確に保ちます。
4. **4 実行方式の出力・停止パリティ**: `Typed Core IR` を通るプログラムは、インタプリタ・JavaScript・WebAssembly・ネイティブで標準出力および 64bit オーバーフロー／ゼロ除算トラップ挙動が一致することをテスト（`crates/hibana/tests/phase*_parity.rs`）で検証します。
5. **正本と記述規約**: `examples/` は利用者が管理する正本であり、指示なしに変更しません。コメント・エラーメッセージ・ドキュメントは簡潔で修飾表現のない日本語で記述し、コミットメッセージは英語で 1 行目に変更内容を書きます。
