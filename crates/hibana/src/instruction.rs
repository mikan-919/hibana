//! AI エージェントおよび開発者向けの段階的開示（Progressive Disclosure）組み込み説明書。
//!
//! `hibana` 単一バイナリだけあれば、事前学習コーパスを持たないどの LLM / エージェントでも
//! CLI 上から `hibana instruction [topic...]` を叩いて文法・証明規則・ビルド手順を学び自走できる。

use hibana_span::{Error, R};

/// トピック定義 `(スラッグ, 一行要約, 本文 Markdown)`。
pub struct InstructionTopic {
    pub slug: &'static str,
    pub summary: &'static str,
    pub body: &'static str,
}

pub const QUICKSTART: &str = r#"# hibana エージェント説明書 (Quickstart & Topic Router)

hibana は外部依存ゼロの静的型付け言語です。細分化型（コンパイル時区間・線形算術証明と物理アンボクシング）、`with` による代数的効果と色なし非同期、単相化ジェネリクス、トレイト、衛生構文マクロを持ち、単一ソースから Interpreter / JS (ESM) / WebAssembly / Linux ELF64 / Windows PE32+ `.exe` を出力します。

## 1. AI が最初に守るべき 10 の鉄則（Rust / TypeScript との違い）

1. **文末セミコロン不要**: 文は改行で区切ります（`;` も可）。ブロック `{ ... }` の最後の式が戻り値です。
2. **`int` と `float` は完全分離**: 暗黙変換はありません（旧 `number` 型は存在しません）。整数は `int`（64bit）、小数は `float`（`f64`）です。
3. **ゼロ除算と配列添字はコンパイル時証明が必須**: `a / b` には `b != 0`、`v[i]` には `0 <= i && i < len(v)` の証明が要ります。`if b != 0 { a / b }` や `for i in 0..len(v) { v[i] }`、または細分化型引数 `b: int[x -> x != 0]` で事実を与えてください。
4. **`pub fn` と `pub trait` メソッドには `with` 明示が必須**: 要求がない公開関数には必ず `with {}` を書きます（例: `pub fn add(a: int, b: int) -> int with {} { a + b }`）。非公開 `fn` は `with` を省略すると自動推論されます。
5. **`async` / `.await` / `Promise` は存在しない（色なし非同期）**: 非同期処理は `with Async`（`sleep_ms`, `all`, `std::join`, 非同期 `extern`）を通常の同期コードと同じ見た目で呼びます。JS 出力時のみ到達経路が自動で `async`/`await` 化されます。
6. **文字列リテラルと式展開**: `'...'` と `"..."` は通常の文字列、バッククォート `` `val={x}` `` が式埋め込みテンプレート文字列です。文字列連結は `a + b` です。
7. **`Vec<T>` は値意味論の不変配列**: 追加・更新は `v = push(v, x)`、`v = set_at(v, i, x)` のように戻り値を受け取ります。共有ミュータブル状態には `new_ref(init)` / `read(r)` / `write(r, v)` を使います。
8. **型定義は `struct` / `enum` / `type` を使い分ける**: `type Pos = int[x -> x > 0]` は細分化型や別名です。構造体や直和型に `type A = { ... }` や `type A = X | Y` は使わず、`struct` と `enum` を使います。ユーザ定義型は大文字で始めます。
9. **モジュール参照は `::` と `->`**: `use foo::bar` は `bar::fn_name()` で呼び、`use std -> *` や `use std -> { map, fold }` は修飾なしで呼びます（`use std -> *` と書いたファイルでは `std::map` ではなく `map` と書きます）。
10. **標準出力は `put(値)` または `println(文字列)`**: どちらも `Console` ケイパビリティの操作であり、`main` と `test` では自動提供されます。

## 2. 最小完動コードとエージェント自己検証ループ

```hibana
use std -> *

pub type Byte = int[x -> 0 <= x && x <= 255]
pub type NonZero = int[x -> x != 0]

pub fn mean_byte(xs: Vec<Byte>, scale: NonZero) -> int with {} {
    let mut total = 0
    for i in 0..len(xs) {
        total = total + xs[i]
    }
    total / scale
}

fn main() {
    let data: Vec<Byte> = [10, 20, 30]
    put(`result = {mean_byte(data, 3)}`)
}
```

コードを編集したら、必ず以下の高速 CLI ループ（数十ミリ秒）で検証してください:

```sh
hibana check app.hb                        # 1. 構文・マクロ・型・細分化型証明の高速検査
hibana fmt app.hb                          # 2. 標準フォーマット整形
hibana test app.hb                         # 3. ファイル内 test / describe / it の実行
hibana app.hb                              # 4. インタプリタで main を即時実行
hibana build app.hb                        # 5. ホスト OS 向け単一ネイティブバイナリ出力
hibana build app.hb -t windows-x64         #    (-t: linux-x64 | windows-x64 | wasm | js)
```

## 3. 詳細トピック（必要な章だけ `hibana instruction <topic...>` で参照）

- `hibana instruction syntax`  — 基本構文、`struct`/`enum`/`match`、`?` 伝播、ジェネリクス、`use`/`pub` モジュール規則
- `hibana instruction refine`  — 細分化型 `T[x -> P(x)]`、証明を通す定石、`Byte`/`SafeInt` アンボクシング、`refine<T>(x)`
- `hibana instruction effects` — `trait`/`impl`、`with` ハンドラ注入、`exit` 早期脱出、色なし非同期（`Async`/`all`/`join`）
- `hibana instruction macros`  — `syntax` と `macro` による衛生構文拡張、`quote`、`.do()` 雛形マクロ
- `hibana instruction stdlib`  — 組込関数・`std` / `std::math` / `std::env` / `std::fs` / `std::build` API 一覧と `test` の書き方
- `hibana instruction targets` — Linux ELF64 / Windows `.exe` / WASM (`--exports`) / JS `extern` FFI とビルドスクリプト
- `hibana instruction all`     — 全トピックを一括表示
- `hibana instruction --skill-md` — エージェント用 `SKILL.md`（YAML frontmatter 付き）形式で出力
"#;

pub const TOPIC_SYNTAX: &str = r#"# [syntax] 基本構文・データ型・パターンマッチ・モジュール

## 関数・変数・制御フロー

- 不変束縛は `let x = 1`、再代入可能変数は `let mut x = 1`（更新は `x = x + 1`、`+=` 演算子はありません）。
- ジェネリック関数は `fn pair_swap<A, B>(a: A, b: B) -> Pair<B, A> { ... }` のように宣言し、呼び出し側の型引数は推論されます（明示は `id<int>(3)`）。
- ループは `while cond { ... }`、`for i in lo..hi { ... }`（半開区間 `[lo, hi)`）、`for item in vec { ... }`、`break`、`continue`、`return`。
- 無名関数は `fn(x: int) -> int { x + 1 }`。外側のローカル変数はクロージャ作成時点の**値キャプチャ**です。可変状態を共有する場合は `Ref<T>`（`new_ref` / `read` / `write`）を使います。

## `struct` / `enum` / `match` / `?` 伝播

- `match` は網羅性検査を行います。不足ケースがあるとコンパイルエラーになります。
- `Option<A>`（`Some(v)` / `None`）と `Result<A, E>`（`Ok(v)` / `Err(e)`）は `expr?` で早期リターン伝播できます。

```hibana
use std -> *

pub struct UserId(int[x -> x > 0])

pub struct Point<T> {
    x: T,
    y: T,
}

pub enum Shape {
    Circle(center: Point<float>, radius: float[r -> r > 0.0]),
    Empty,
}

fn area_approx(s: Shape) -> float {
    match s {
        Shape::Circle(Point { x: _, y: _ }, r) -> 3.14159 * r * r,
        Shape::Empty -> 0.0,
    }
}

fn parse_double(raw: String) -> Result<int, String> {
    let n = parse_int(raw)?
    Ok(n * 2)
}

fn main() {
    let uid = UserId(7)
    let c = Shape::Circle(Point { x: 0.0, y: 0.0 }, 2.0)
    put(`uid={uid.0} area={area_approx(c)}`)
    put(parse_double('21'))
}
```

## マルチファイル `use` と可視性 `pub`

- `use util` → 同じディレクトリの `util.hb` を読み込み、`util::helper()` のように `::` で参照します（`util.helper()` は不可）。
- `use foo::bar -> { Item, run }` → `foo/bar.hb` から指定した公開名前だけを未修飾で取り込みます。
- `use foo::bar -> *` → 全公開シンボルを未修飾で取り込みます。複数モジュールから同名を取り込んで未修飾参照すると曖昧エラーになります。
- 他モジュールに公開する `pub fn`・`pub struct`・`pub enum`・`pub type`・`pub trait` には `pub` を付け、`pub fn` と `pub trait` のメソッドには必ず `with` 節（要求なしは `with {}`）を明記します。
"#;

pub const TOPIC_REFINE: &str = r#"# [refine] 細分化型・コンパイル時証明の定石・物理アンボクシング

## 細分化型の構文と対象

`基底型[変数 -> 条件式]` で条件を満たす値だけを許す部分型を作ります（対象: `int`, `float`, `bool`, `String`, `Vec<T>`）。
コンパイル時に純 Rust の無限精度区間・差分論理・線形整数算術（LIA）・厳密有理数ソルバが証明し、実行時の述語チェックオーバーヘッドはゼロです。

- 依存引数: 前の引数を後ろの引数の条件式で参照できます（例: `fn slice_between(lo: int, hi: int[h -> h >= lo])`）。
- 構造体・バリアント保持: `struct` や `enum` のフィールドに細分化型を持たせると、フィールド取り出しや `match` 分解時にその条件が自動で証明文脈に復活します。

## 証明を通す定石（コンパイルエラーが出たときの対処）

1. **ループ添字変数**: `let mut i = 0` を書き換えると `i == 0` の事実は無効化されます。`for i in 0..len(v)` を使うか、`let mut i: int[k -> k >= 0] = 0` のように再代入後も保つ不変条件を型注釈に書いて `while i < len(v)` で回してください。
2. **分岐による絞り込み**:
   - `if d != 0 { a / d }`、`if 0 <= idx && idx < len(xs) { xs[idx] }`
   - `match d { 0 -> 0, -1 -> 0, _ -> a / d }`（先行アームで除外したリテラル否定 `d != 0 && d != -1` が後続アームに自動伝播します）
3. **外部入力・実行時昇格**: 静的に範囲が分からない整数 `n: int` を細分化型 `T` に昇格させるには `refine<T>(n)`（戻り値 `Result<T, String>`）を使います。
4. **`Ref<T>` の不変性**: `Ref<Pos>` を `Ref<int>` として渡すことはできません（`0` を書き込まれるのを防ぐため型引数不変）。

## 物理表現アンボクシング（`Byte` / `SafeInt` / `Int64`）

細分化型の区間証明はそのままバックエンドの物理表現最適化になります:

| 区間 | 代表的な型エイリアス | JS 出力 | Native / WASM 出力 |
|---|---|---|---|
| `0 <= x <= 255` | `type Byte = int[x -> 0 <= x && x <= 255]` | `Number` / `Vec<Byte>` は `Uint8Array` | 1 byte 即値・1 byte 配列 |
| `-2^31 ..= 2^31-1` | 32bit 範囲 | `Number` / `Int32Array` | `i32` 即値 |
| `-(2^53-1) ..= 2^53-1` | `type SafeInt = int[x -> -9007199254740991 <= x && x <= 9007199254740991]` | `Number`（`BigInt` 回避） | `i64` レジスタ即値 |
| 一般の `int` | `int` | `BigInt` + 64bit 境界検査 | `i64` + `jo` オーバーフロートラップ |

64bit 範囲内と静的に証明された算術演算はオーバーフロー検査命令すら省略（`ProvenInBounds`）されます。

```hibana
use std -> *

pub type Byte = int[x -> 0 <= x && x <= 255]
pub type Small = int[x -> -1000 <= x && x <= 1000]
pub type SafeInt = int[x -> -9007199254740991 <= x && x <= 9007199254740991]

// Z3 不要の純 Rust ソルバが区間 [-2000000, 2000000] を導出し、無検査 Number/レジスタ演算に落とす
pub fn dot2(a: Small, b: Small, c: Small, d: Small) -> SafeInt with {} {
    a * b + c * d
}

pub fn safe_ratio(a: int, d: int) -> int with {} {
    match d {
        0 -> 0,
        _ -> a / d,
    }
}

fn main() {
    let raw = 42
    match refine<Byte>(raw) {
        Ok(b) -> put(b + dot2(10, 20, 3, 4)),
        Err(msg) -> put(msg),
    }
    put(safe_ratio(100, 5))
}
```
"#;

pub const TOPIC_EFFECTS: &str = r#"# [effects] トレイト・代数的効果 (`with`)・色なし非同期

## `trait` / `impl` と `with` ケイパビリティ注入

`trait` は通常の型クラスメソッドにも、`with` で動的に提供するケイパビリティ（依存注入・例外脱出・I/O）にも使えます。

- **要求側**:
  - `fn work() with Logger` — 1 メソッド等の操作 `log(...)` を未修飾関数として直接呼べます。
  - `fn work() with Logger(logger)` — 名前付き束縛 `logger.log(...)` として呼べます。
  - `fn apply<A, B, R: Effect>(x: A, f: (A) -> B with R) -> B with R` — 高階関数の効果多相。
- **提供側**:
  - 構造体インスタンスで提供: `with Logger(PrefixLogger { prefix: '[INFO] ' }) { ... }`
  - 1 メソッドトレイトを無名関数で提供: `with Logger(fn(msg) { put(msg) }) { ... }`
  - **早期脱出 `exit`**: 無名関数ハンドラ内で `exit 値` を実行すると、呼び出し元へ戻らず対応する `with` ブロック全体の評価値として即座に脱出します（`std::try` と `Fail<E>` はこれで実装されています）。
  - **標準出力の差し替え**: `put` / `println` は組込 `Console` トレイト（`Console::println`）なので、`with Console(fn(line) { ... }) { ... }` でテスト中に標準出力をフックできます。

## 色なし非同期（Colorless Async）

`async` や `.await` は書きません。`sleep_ms(ms)`、`yield_now()`、`all(thunks)`、`std::join(f, g)`、または `with Async` を持つ `extern` 関数を普通の式として呼ぶだけです。

```hibana
use std -> *

pub trait Audit {
    fn record(self, msg: String) with Console
}

struct TagAudit {
    tag: String,
}

impl Audit for TagAudit {
    fn record(self, msg: String) with Console {
        Console::println(self.tag + msg)
    }
}

fn fetch_step(id: int[x -> x >= 0]) -> int with Audit(audit), Async, Console {
    sleep_ms(1)
    audit.record(`done #{id}`)
    id * 10
}

fn risky(n: int) -> int with Fail<String> {
    if n < 0 {
        fail('negative input')
    }
    n + 1
}

fn main() {
    with Audit(TagAudit { tag: '[JOB] ' }) {
        // 現在の with 文脈を保ったまま並行実行（JS では Promise.all に自動降下）
        let results = all([
            fn() { fetch_step(1) },
            fn() { fetch_step(2) },
        ])
        put(results)
    }

    // Fail エフェクト + exit による Result 変換（std::try）
    put(try(fn() { risky(10) }))
    put(try(fn() { risky(-1) }))
}
```
"#;

pub const TOPIC_MACROS: &str = r#"# [macros] 衛生構文拡張マクロ (`syntax` / `macro`)

hibana のマクロはフロントエンドで衛生的に展開され、**展開後のコードに対しても細分化型の証明と `with` 効果検査が 100% 適用されます**。

## 1. `quote { ... }` を使う構文マクロ

- `syntax Name = Pattern` で再利用可能な文法規則を定義できます。
  - 空白なし隣接は `'@' ~ ident:Ident` のように `~` で繋ぎます。
  - 繰り返しは `item*`、`item+`、`item?`、区切り付き繰り返しは `(item:Expr) % ','`。
  - 主な構文カテゴリ: `Ident`, `Int`, `Float`, `String`, `Template`, `Expr`, `Block`, `Stmt`, `Type`, `Text`。
- `macro Name(Pattern) { quote { ... } }` の中で `$x`、`$x.field`、`${文字列や計算式}`、`$( ... )*` を使って構文木を組み立てます。
- マクロ内で `let tmp = ...` のように束縛した変数名は自動的に衛生マーク（`SyntaxContext`）で分離され、呼び出し側の同名変数を汚染・捕捉しません。

## 2. `.do()` を使う雛形（テンプレート）マクロ

`quote` を使わずマクロ本体の制御構文を呼び出し位置にインライン展開する書き方です。`expr.do()` / `block.do()` で引数を展開し、`return` はマクロ式の値になります。

```hibana
use std -> *

// quote マクロ
macro Unless('unless' cond:Expr body:Block) {
    quote {
        if !($cond) $body
    }
}

// カスタム文法規則 + quote マクロ
syntax Tag = '@' ~ kind:Ident ~ '(' label:String ')'

macro Traced(t:Tag body:Block) {
    quote {
        let header = '[' + '${t.kind}' + '] ' + ${t.label}
        put(header)
        $body
    }
}

fn main() {
    let header = 'caller-var-not-captured'
    @step('init') {
        unless false {
            put(header)
        }
    }
}
```
"#;

pub const TOPIC_STDLIB: &str = r#"# [stdlib] 組込関数・標準ライブラリ一覧・`test` 構文

## 常時使える組込関数（`use` 不要、`Result`/`Ok`/`Err`/`parse_int` もプレリュード対応）

- **出力・停止**: `put(any)`、`println(str)`、`panic(msg) -> never`
- **細分化型昇格**: `refine<T>(val) -> Result<T, String>`（例: `refine<int[x -> x > 0]>(n)`）
- **配列 (`Vec<T>`)**: `len(v) -> int[x -> x >= 0]`、`push(v, elem) -> Vec<T>`、`set_at(v, idx, elem) -> Vec<T>`（`0 <= idx < len(v)` 証明必須）
- **文字列 (`String`)**: `len(s)`（文字数）、`split(s, sep) -> Vec<String>`、`slice(s, start, end) -> String`、`starts_with(s, prefix) -> bool`、`chars(s) -> Vec<String>`、`code(ch) -> int`、`val.to_string()`
- **可変参照 (`Ref<T>`)**: `new_ref(init) -> Ref<T>`（または `ref(init)`）、`read(r) -> T`、`write(r, val)`
- **非同期・並行 (`with Async`)**: `sleep_ms(ms)`、`yield_now()`、`all(vec_of_thunks) -> Vec<T>`

## 標準モジュール

- **`use std`**（または `use std -> *`）:
  - 型・トレイト: `Option<A> { None, Some(A) }`, `Result<A, E> { Ok(A), Err(E) }`, `Pair<A, B> { first: A, second: B }`, `Eq`, `Ord`, `Display`, `Fail<E>`
  - 関数: `try(thunk) -> Result<A, E>`, `parse_int(s) -> Result<int, String>`, `Option::unwrap(o)`, `unwrap_or(o, default)`, `max(a, b)`, `min(a, b)`, `contains(xs, x)`, `assert(cond)`, `assert_eq(got, want)`, `map(xs, f)`, `filter(xs, f)`, `fold(xs, init, f)`, `find(xs, f)`, `some(xs, f)`, `every(xs, f)`, `range(a, b)`, `sum(xs)`, `concat(a, b)`, `reverse(xs)`, `last(xs)`, `join(left_thunk, right_thunk)`
- **`use std::math`**: `math::sqrt(x: float) -> float`, `math::floor(x: float) -> int`
- **`use std::env` / `use std::fs`**（スタンドアロン CLI / ファイル I/O ケイパビリティ。`Eval`・`JS`・`Native` の `main` / `test` で標準利用可能、`with Env(...)` / `with Fs(...)` でモック差し替え可）:
  - `env::args() -> Vec<String>`（先頭プログラム名を除いたコマンドライン引数列）
  - `fs::read_text(path: String) -> String`（`path == '-'` のときは標準入力全体を UTF-8 として読む）
  - `fs::write_text(path: String, text: String)`
  - `fs::write_bytes(path: String, bytes: Vec<int>)`
- **`use std::build`**（ビルドスクリプト・テスト専用ケイパビリティ）:
  - `build::Byte`, `build::compile(path, target) -> Vec<Byte>`, `build::compile_wasm(path, exports) -> Pair<Vec<Byte>, String>`, `build::write_executable(path, bytes)`

## 組込テスト（`hibana test <files...>`）

`main` が無いライブラリファイルでもそのままテストを実行できます。`describe` の外側に書いたセットアップ（`let cell = new_ref(0)` など）は各 `it` ケースごとに独立して再実行されます。

```hibana
use std -> *
use std::math

test 'コレクションと数学関数' {
    let xs = map([1, 2, 3], fn(x: int) -> int { x * 10 })
    assert_eq(sum(xs), 60)
    assert_eq(math::floor(math::sqrt(10.0)), 3)
}

test 'ケース独立セットアップ' {
    let counter = new_ref(10)
    describe 'Ref 更新' {
        it '加算' {
            write(counter, read(counter) + 5)
            assert_eq(read(counter), 15)
        }
        it '別ケースは初期値 10 から開始' {
            assert_eq(read(counter), 10)
        }
    }
}
```
"#;

pub const TOPIC_TARGETS: &str = r#"# [targets] マルチターゲットビルド・WASM ライブラリ境界・JS `extern`

## 1. CLI `hibana build` の全ターゲット

外部リンカ（`gcc` / `ld` / `link.exe`）は一切不要です。Linux 上から直接 Windows `.exe` も出力できます。

```sh
# 1. ホスト OS ネイティブ単一実行ファイル（Linux x86-64 では静的 ELF64）
hibana build src/app.hb -o dist/app

# 2. Linux x86-64 静的 ELF64（libc 依存ゼロ） / Windows x86-64 スタンドアロン PE32+ (.exe)
hibana build src/app.hb -t linux-x64 -o dist/app
hibana build src/app.hb -t windows-x64 -o dist/app.exe

# 3. JavaScript (ESM) 出力（-o - で標準出力へ直接出力可能）
hibana build src/app.hb -t js -o dist/app.mjs

# 4. WebAssembly 実行用（main） / ライブラリ公開用（--exports）
hibana build src/app.hb -t wasm -o dist/app.wasm
hibana build src/lib.hb -t wasm --exports add,greet -o dist/lib.wasm
# ↑ --exports 指定時は dist/lib.{wasm, mjs, d.mts, abi.json} の 4 ファイルが自動生成されます
```

## 2. WASM ライブラリ公開境界の型ルール

- `--exports` で公開する関数の**引数**には細分化型を直接置けません（外部 JS 呼び出し側は無証明のため）。引数は `int` / `float` / `String` / `bool` / `Vec<T>` / 名前付き `struct` で受け取り、関数内部で `refine<Pos>(x)` や分岐を使って検査してください。
- **戻り値**には細分化型および `Result<T, E>`（JS 側では `{ ok: true, value }` / `{ ok: false, error }` に変換）をそのまま使えます。

## 3. JavaScript / TypeScript `extern` 連携

JS ターゲット向けに npm パッケージ・Node 組込モジュール・相対 JS/TS モジュール・`globalThis`（空文字列 `''`）を型付きで呼べます。

```text
// 非同期 Promise を返す JS 関数には `with Async` を付ける（呼び出し側に await は不要）
extern 'node:fs/promises' {
    fn readFile(path: String, enc: String) -> String with Async
}

// 戻り値に細分化型を書くと、JS -> hibana 境界で自動的に実行時述語チェックが入る
extern './math_host.mjs' {
    pub fn random_byte() -> int[x -> 0 <= x && x <= 255] with {}
}
```

## 4. `hibana` 自身で書くビルドスクリプト

```hibana
use std::build
use std::fs

fn main() {
    let src = 'first.hb'
    fs::write_bytes('dist/first.mjs', build::compile(src, 'js'))
    fs::write_bytes('dist/first.wasm', build::compile(src, 'wasm'))
    build::write_executable('dist/first', build::compile(src, 'linux-x64'))
    fs::write_bytes('dist/first.exe', build::compile(src, 'windows-x64'))
}
```
"#;

pub const INSTRUCTION_TOPICS: &[InstructionTopic] = &[
    InstructionTopic {
        slug: "syntax",
        summary: "基本構文、struct/enum/match、? 伝播、ジェネリクス、use/pub モジュール規則",
        body: TOPIC_SYNTAX,
    },
    InstructionTopic {
        slug: "refine",
        summary: "細分化型 T[x -> P(x)]、証明を通す定石、Byte/SafeInt アンボクシング、refine<T>",
        body: TOPIC_REFINE,
    },
    InstructionTopic {
        slug: "effects",
        summary: "trait/impl、with ハンドラ注入、exit 早期脱出、色なし非同期 (Async/all/join)",
        body: TOPIC_EFFECTS,
    },
    InstructionTopic {
        slug: "macros",
        summary: "syntax と macro による衛生構文拡張、quote、.do() 雛形マクロ",
        body: TOPIC_MACROS,
    },
    InstructionTopic {
        slug: "stdlib",
        summary: "組込関数・std / std::math / std::env / std::fs / std::build API 一覧と test の書き方",
        body: TOPIC_STDLIB,
    },
    InstructionTopic {
        slug: "targets",
        summary: "Linux ELF64 / Windows .exe / WASM (--exports) / JS extern FFI とビルドスクリプト",
        body: TOPIC_TARGETS,
    },
];

/// 指定されたトピック引数リストから説明書テキストを組み立てる。
/// 引数が空の場合は `QUICKSTART` を返し、`all` が含まれる場合は全章を連結する。
pub fn render_instructions(args: &[String]) -> R<String> {
    if args.is_empty() {
        return Ok(QUICKSTART.to_string());
    }
    if args.len() == 1 && matches!(args[0].as_str(), "--list" | "list") {
        let mut out = String::from("利用可能な hibana instruction トピック:\n");
        out.push_str("  (引数なし)   Quickstart & 10 の鉄則 + トピック目次\n");
        for t in INSTRUCTION_TOPICS {
            out.push_str(&format!("  {:<12} {}\n", t.slug, t.summary));
        }
        out.push_str("  all          全トピックを一括出力\n");
        out.push_str("  --skill-md   AI エージェント用 SKILL.md 形式で出力\n");
        return Ok(out);
    }
    if args.len() == 1 && args[0] == "--skill-md" {
        return Ok(render_skill_markdown());
    }

    let mut sections: Vec<&str> = Vec::new();
    for raw in args {
        let key = raw.trim().to_ascii_lowercase();
        match key.as_str() {
            "quickstart" | "overview" | "index" => sections.push(QUICKSTART),
            "all" | "--all" => {
                sections.push(QUICKSTART);
                for t in INSTRUCTION_TOPICS {
                    sections.push(t.body);
                }
            }
            _ => {
                let normalized = match key.as_str() {
                    "type" | "types" | "refinement" | "prove" => "refine",
                    "effect" | "with" | "async" | "trait" | "traits" => "effects",
                    "macro" => "macros",
                    "std" | "lib" | "test" | "testing" => "stdlib",
                    "target" | "build" | "wasm" | "native" | "js" | "ffi" | "extern" => "targets",
                    other => other,
                };
                let Some(topic) = INSTRUCTION_TOPICS.iter().find(|t| t.slug == normalized) else {
                    let valid: Vec<&str> = INSTRUCTION_TOPICS.iter().map(|t| t.slug).collect();
                    return Err(Error::new(format!(
                        "不明な instruction トピック `{raw}` です。指定可能: {}, all, --list, --skill-md",
                        valid.join(", ")
                    )));
                };
                if !sections.contains(&topic.body) {
                    sections.push(topic.body);
                }
            }
        }
    }

    Ok(sections.join("\n---\n\n"))
}

/// Claude Code / Codex / Gemini CLI 等にそのまま配置できる `SKILL.md` を生成する。
pub fn render_skill_markdown() -> String {
    let mut out = String::from(
        "---\n\
name: hibana\n\
description: Write, verify, test, and cross-compile programs in the hibana programming language (refinement types with compile-time interval/LIA proofs, algebraic effects `with`, colorless async, hygienic syntax macros, and zero-linker Linux ELF / Windows PE .exe / WASM / JS builds).\n\
---\n\n",
    );
    out.push_str(QUICKSTART);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 説明書内のすべての ```hibana コードブロックを自動抽出し、実際にコンパイル（およびテスト/評価）が通ることを保証する。
    /// これにより言語仕様変更時に説明書が腐敗して AI に誤った構文を教えることを防ぐ。
    #[test]
    fn all_embedded_hibana_examples_compile_and_run() {
        let all_docs = render_instructions(&["all".to_string()]).unwrap();
        let mut blocks = Vec::new();
        let mut rest = all_docs.as_str();
        while let Some(start) = rest.find("```hibana\n") {
            let after_fence = &rest[start + "```hibana\n".len()..];
            let end = after_fence
                .find("\n```")
                .expect("unclosed ```hibana code fence in instruction docs");
            blocks.push(&after_fence[..end]);
            rest = &after_fence[end + 4..];
        }
        assert!(
            blocks.len() >= 6,
            "expected at least 6 embedded hibana blocks, found {}",
            blocks.len()
        );

        for (idx, code) in blocks.iter().enumerate() {
            crate::check_source_with_dir(code, None).unwrap_or_else(|e| {
                panic!("instruction block #{idx} failed `hibana check`: {e}\n{code}")
            });
            // `build::compile('first.hb', ...)` のビルドスクリプト例以外はそのまま実行または `hibana test` も通す
            if code.contains("\ntest '") || code.starts_with("test '") {
                let summary = crate::run_tests(code)
                    .unwrap_or_else(|e| panic!("instruction test block #{idx} failed: {e}"));
                assert_eq!(
                    summary.passed, summary.total,
                    "block #{idx} had failing tests"
                );
            } else if code.contains("fn main()") && !code.contains("build::compile(") {
                crate::eval(code)
                    .unwrap_or_else(|e| panic!("instruction main block #{idx} failed eval: {e}"));
            }
        }
    }

    #[test]
    fn topic_routing_aliases_and_skill_md_work() {
        let quick = render_instructions(&[]).unwrap();
        assert!(quick.contains("hibana instruction syntax"));

        let multi = render_instructions(&["refine".into(), "with".into()]).unwrap();
        assert!(multi.contains("[refine]"));
        assert!(multi.contains("[effects]"));

        let skill = render_instructions(&["--skill-md".into()]).unwrap();
        assert!(skill.starts_with("---\nname: hibana\n"));

        assert!(render_instructions(&["unknown_xyz".into()]).is_err());
    }
}
