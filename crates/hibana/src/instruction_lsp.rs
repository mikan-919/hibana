//! `hibana instruction lsp` トピック（ゼロ依存 `hibana lsp` と Zed 連携）。

pub const TOPIC_LSP: &str = r#"# [lsp] ゼロ依存 Language Server (`hibana lsp`) と Zed / エディタ連携

## 1. `hibana lsp` が提供する機能（`.hb` / `.spec.hb` / `.sql` 横断）

`hibana lsp` は外部クレートゼロで本体バイナリに内蔵された JSON-RPC 2.0 / LSP 3.17 サーバーです。

- **未保存バッファ横断の即時証明 (`publishDiagnostics`)**:
  - `db/schema.sql` の `CHECK (price >= 0)` や `db/queries.sql` をディスク未保存のまま編集した瞬間、それを `use` している `.hb` とペアの `.spec.hb` の細分化型証明・具体反例生成が 128-bit Early Cutoff キャッシュ付きで即座に再実行されます。
- **型・細分化条件・物理アンボクシング表示 (`hover`)**:
  - 関数・変数・フィールドにカーソルを当てると、推論された `with` ケイパビリティ、細分化述語（`int[price -> price >= 0]`）、および確定した物理表現（`uint8` / `int53` / `int64` / `Uint8Array` 等）を表示します。
- **`.sql` 直通の定義ジャンプ (`definition` / `references` / `documentSymbol`)**:
  - `.hb` / `.spec.hb` 内の SQL クエリ関数や行構造体から、元になった `.sql` ファイルの `-- name:` 行や `CREATE TABLE` 行へ直接ジャンプします。
- **補完・自動整形・セマンティックハイライト (`completion` / `formatting` / `semanticTokens/full`)**:
  - `.` による構造体フィールド＋UFCS メソッド補完、`::` による `std::*`・列挙バリアント・ケイパビリティ操作補完、`hibana fmt` と完全一致する保存時フォーマット、および `.hb` / `.spec.hb` / `.sql` のコンパイラ直結セマンティックトークンを提供します。

## 2. 起動コマンドと Zed 開発拡張 (`editors/zed-hibana`)

```sh
# 単体起動（エディタから stdio で呼び出される）
hibana lsp
```

Zed で使う場合はリポジトリ同梱の `editors/zed-hibana` を `zed: install dev extension` で読み込みます（Windows Zed から WSL2 へリモート接続している環境でも、`PATH` または `~/.local/bin/hibana` 上の `hibana lsp` を自動検出します）。
"#;
