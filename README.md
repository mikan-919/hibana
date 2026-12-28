# hibana

hibana（v0.6）は外部クレート依存ゼロの純 Rust（Rust 2024）で実装した静的型付けプログラミング言語です。細分化型（プリミティブ・`String`・`Vec<T>`・`Set<K>`・`Map<K, V>`・`struct`・レコードバリアント付き `enum` のバリアント/フィールド不変条件と帰納的ループ長・添字境界を純 Rust の無限精度区間・線形整数算術・厳密有理数・文字列長ソルバと McCormick 包絡でコンパイル時に証明し、物理表現アンボクシングおよび WASM/Native 境界検査除去を行います）、`verify` と `.spec.hb` によるゼロコスト形式検証と具体反例生成、細分化型バリデータ内蔵・JSON Schema (Draft 2020-12) コンパイル時自動導出付きの `std::json`（`encode<T>` / `decode<T>` / `schema<T>` / `schema_str<T>`）および `.sql` 直接インポート（単一列・複数列テーブル `CHECK` 細分化型変換と `std::sql::SqlDb`）、UFCS、`trait` と分離された単相化ジェネリック `capability`（`with ... in` と色なし非同期）、クロージャを貫通する `?` / `try` エラー処理、単相化ジェネリクス、衛生構文マクロ、および `.hb` / `.spec.hb` / `.sql` を横断する内蔵 Language Server（`hibana lsp`）を備えます。

単一の型付き中間表現（`Typed Core IR`）から、インタプリタ・JavaScript（ESM）・WebAssembly・x86-64 ネイティブ実行ファイル（外部リンカ不要の Linux 静的 ELF64 および Windows PE32+ `.exe`）の 4 系統すべてへ同一の意味論で出力します。

```
use std -> *

pub type Byte = int[x -> 0 <= x && x <= 255]

// 添字 v[i] は 0 <= i && i < v.len() の証明が要る
// Byte 区間証明により JS では Uint8Array、Native/WASM では即値アンボクシングされる
fn sum_bytes(v: Vec<Byte>) -> int {
    let mut s = 0
    for i in 0..v.len() {
        s = s + v[i]
    }
    s
}

fn parse_bytes(items: Vec<String>) -> Result<Vec<Byte>, String> {
    // `?` は Fail<String> として map のブレースラムダを貫通し Result へ自動捕捉される
    Ok(items.map({ raw -> refine<Byte>(raw.trim().parse_int()?)? }))
}

fn main() {
    let v = ['3', ' 1 ', '4'].parse_bytes()?
    v.sum_bytes().put()
}
```

## インストール

### ワンライナー（Linux / macOS: `x86_64`・`arm64`）

GitHub Releases からホスト環境向けのプリビルドバイナリと `SHA256SUMS.txt` を取得し、SHA-256 照合を行った上で `${HIBANA_INSTALL_DIR:-$HOME/.local/bin}/hibana` に配置します。

```sh
curl -fsSL https://raw.githubusercontent.com/mikan-919/hibana/main/install.sh | sh

# バージョンまたは配置先を指定する場合
curl -fsSL https://raw.githubusercontent.com/mikan-919/hibana/main/install.sh | HIBANA_VERSION=v0.6.4 HIBANA_INSTALL_DIR="$HOME/.local/bin" sh
```

### GitHub Releases（Windows `.exe` / Linux / macOS）

[GitHub Releases](https://github.com/mikan-919/hibana/releases) から各環境向けのアーカイブ（および `SHA256SUMS.txt`）を直接取得できます。

- Linux (`x86_64` / `aarch64`): `hibana-x86_64-unknown-linux-gnu.tar.gz`, `hibana-aarch64-unknown-linux-gnu.tar.gz`
- macOS (`x86_64` / Apple Silicon `aarch64`): `hibana-x86_64-apple-darwin.tar.gz`, `hibana-aarch64-apple-darwin.tar.gz`
- Windows (`x86_64`): `hibana-x86_64-pc-windows-msvc.zip`（展開した `hibana.exe` を `PATH` の通ったディレクトリに配置）

### Nix Flake

```sh
nix run github:mikan-919/hibana -- --version
nix profile install github:mikan-919/hibana
```

### ソースからのビルド

外部 C/C++ ライブラリや外部 Rust クレートへの依存はないため、Rust 2024 対応ツールチェーンのみでビルドできます。

```sh
cargo install --git https://github.com/mikan-919/hibana --locked hibana
# または Nix 開発シェルを使用
nix develop -c cargo build --release --locked
```

## CLI と実行方法

```sh
# 実行・検査・テスト・整形・AI向け説明書
hibana instruction                       # AI エージェント向け Quickstart & トピック目次
hibana instruction refine effects        # 必要なトピックだけ段階表示（all / --skill-md 対応）
hibana examples/first.hb
hibana check examples/first.hb
hibana verify examples/first.hb
hibana test tests/programs/stdlib/stdlib.hb
hibana fmt examples/first.hb
hibana lsp                              # .hb / .spec.hb / .sql 横断の内蔵 LSP サーバー (editors/zed-hibana 同梱)

# マルチターゲットビルド（外部リンカ不要）
hibana build examples/first.hb                                # ホスト OS ネイティブ実行ファイル
hibana build examples/first.hb -t linux-x64 -o dist/app       # Linux x86-64 静的 ELF64
hibana build examples/first.hb -t windows-x64 -o dist/app.exe # Windows x86-64 PE32+ .exe
hibana build examples/first.hb -t js -o dist/app.mjs          # JavaScript (ESM)
hibana build examples/first.hb -t wasm -o dist/app.wasm       # WebAssembly (+ --exports で .mjs/.d.mts/.abi.json 同梱)
```

## ワークスペース構成（`crates/`）

`Cargo.lock` はワークスペース内の以下 10 クレートのみで構成され、外部サードパーティクレートへの依存は 0 です。すべてのバックエンドは `hibana-core` と `hibana-span` のみに依存し、フロントエンドや型検査器の内部状態を参照しません。

| クレート | 役割 |
|---|---|
| `hibana-span` | ソース位置（`Span`）と共通エラー表現 |
| `hibana-syntax` | 字句・構文解析、衛生 `syntax` / `macro` 展開、決定論的フォーマッタ（`fmt`） |
| `hibana-hir` | マルチファイル `use` モジュール解決、名前解決、糖衣除去、組込 `std` ローダ |
| `hibana-check` | 型推論、純 Rust 無限精度区間/LIA/有理数ソルバ、単相化、`match` 網羅性検査、`with` 効果解決、関数単位証明キャッシュ |
| `hibana-core` | 唯一の意味論の正本 `Typed Core IR`（`PhysicalRep` / `OverflowMode`）、1-Walk Quick 最適化パス、IR 自己検算器 |
| `hibana-eval` | `Typed Core IR` 直接評価器 |
| `hibana-js` | `Typed Core IR` からの JavaScript (ESM) 生成器（色なし非同期の自動 `async`/`await` 降下、`Number`/`Uint8Array`/`BigInt` 出力分け） |
| `hibana-wasm` | 純 Rust WebAssembly バイナリエンコーダおよび JS/TS 境界グルー生成器 |
| `hibana-native` | Linear Scan レジスタ割り当て＋自己検算器を備えた純 Rust x86-64 機械語生成器（Linux 静的 ELF64 / Windows PE32+ `.exe` 直接出力） |
| `hibana` | CLI（`run` / `check` / `verify` / `build` / `test` / `fmt` / `lsp`）、ゼロ依存 HTTPS・LSP サーバー、およびパイプライン統合 API |

## ドキュメント

- [言語仕様](docs/spec.md)
- [アーキテクチャ設計と Typed Core IR 定義](docs/architecture.md)
