# zed-hibana（Hibana Language Support for Zed）

`hibana lsp`（外部依存ゼロで `hibana` 本体に内蔵された LSP サーバー）を Zed に接続するための開発拡張です。

## セットアップ手順

1. `hibana`（v0.6.1 以降）が `PATH` または `~/.local/bin/hibana` に入っていることを確認します。
2. Rust の `wasm32-wasip2` ターゲットを有効化します（Zed が Dev Extension をビルドする際に使用します）。
   ```sh
   rustup target add wasm32-wasip2
   ```
3. Zed のコマンドパレット（`Ctrl+Shift+P` / `Cmd+Shift+P`）から **`zed: install dev extension`** を実行し、このディレクトリ（`editors/zed-hibana`）を選択します。
   - **Windows 版 Zed + WSL2 リモート環境での注意**: Windows 側の `cargo` が `\\wsl.localhost\...` UNC パス上でファイルロックエラー（`os error 1`）を出す場合は、`editors/zed-hibana` フォルダを一度 Windows ローカル NTFS 側（例: `$env:USERPROFILE\.zed-dev\zed-hibana`）へコピーしてそちらを選択してください（`hibana lsp` 自体は WSL2 側の `~/.local/bin/hibana` が自動起動されます）。
4. Zed の `settings.json` に以下を追加すると、`hibana lsp` のコンパイラ直結セマンティックハイライトと保存時 `hibana fmt`、および `.sql` ファイルでの静的スキーマ検査を有効化できます。

```json
{
  "languages": {
    "Hibana": {
      "semantic_tokens": "full",
      "format_on_save": "on"
    },
    "SQL": {
      "language_servers": ["hibana-lsp", "..."]
    }
  }
}
```
