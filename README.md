# hibana

hibana（v0.3）は外部クレート依存ゼロの純 Rust（Rust 2024）で実装した静的型付けプログラミング言語です。細分化型（純 Rust の無限精度区間・線形整数算術・厳密有理数ソルバでコンパイル時に証明し、物理表現へアンボクシングします）、UFCS（統一関数呼び出し構文）、`trait` と分離された `capability`（`with ... in` による代数的効果と色なし非同期）、クロージャを貫通する `?` / `? { ... }` / `try { ... }` エラー処理、単相化ジェネリクス、衛生構文拡張マクロ（`syntax` / `macro`）を備えます。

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

## CLI と実行方法

Nix の flake で開発環境（Rust ツールチェーンと検証用 Node.js のみ。外部 C/C++ ライブラリ不要）を用意します。

```sh
nix develop -c cargo build --release

# 実行・検査・テスト・整形・AI向け説明書
hibana instruction                       # AI エージェント向け Quickstart & トピック目次
hibana instruction refine effects        # 必要なトピックだけ段階表示（all / --skill-md 対応）
hibana examples/first.hb
hibana check examples/first.hb
hibana test tests/programs/stdlib/stdlib.hb
hibana fmt examples/first.hb

# マルチターゲットビルド（外部リンカ不要）
hibana build examples/first.hb                           # ホスト OS ネイティブ実行ファイル
hibana build examples/first.hb -t linux-x64 -o dist/app  # Linux x86-64 静的 ELF64
hibana build examples/first.hb -t windows-x64 -o dist/app.exe # Windows x86-64 PE32+ .exe
hibana build examples/first.hb -t js -o dist/app.mjs     # JavaScript (ESM)
hibana build examples/first.hb -t wasm -o dist/app.wasm  # WebAssembly (+ --exports で .mjs/.d.mts/.abi.json 同梱)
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
| `hibana` | CLI（`run` / `check` / `build` / `test` / `fmt`）およびパイプライン統合 API |

## ドキュメント

- [言語仕様](docs/spec.md)
- [アーキテクチャ設計と Typed Core IR 定義](docs/architecture.md)
