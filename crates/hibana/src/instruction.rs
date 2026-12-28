//! AI エージェントおよび開発者向けの段階的開示（Progressive Disclosure）組み込み説明書。
//!
//! `hibana` 単一バイナリだけあれば、事前学習コーパスを持たないどの LLM / エージェントでも
//! CLI 上から `hibana instruction [topic...]` を叩いて文法・証明規則・ビルド手順を学び自走できる。

use crate::instruction_json::TOPIC_JSON;
use crate::instruction_lsp::TOPIC_LSP;
use crate::instruction_sql::TOPIC_SQL;
use hibana_span::{Error, R};

/// トピック定義 `(スラッグ, 一行要約, 本文 Markdown)`。
pub struct InstructionTopic {
    pub slug: &'static str,
    pub summary: &'static str,
    pub body: &'static str,
}

pub const QUICKSTART: &str = r#"# hibana v0.6 エージェント説明書 (Quickstart & Topic Router)

hibana は外部依存ゼロの静的型付け言語です。細分化型（コンパイル時区間・線形算術証明と物理アンボクシング）、`verify` と `.spec.hb` による関数シグネチャ非汚染の全入力形式検証・反例生成、`capability` と `with ... in` による代数的効果・色なし非同期、`Result`/`Option` と `Fail<E>` を統合した `?` / `? { ... }` / `try { ... }`（クロージャ貫通対応）、UFCS（統一関数呼び出し構文）、単相化ジェネリクス、`trait`、衛生構文マクロを持ち、単一ソースから Interpreter / JS (ESM) / WebAssembly / Linux ELF64 / Windows PE32+ `.exe` を出力します。

## 1. AI が最初に守るべき 10 の鉄則（Rust / TypeScript との違い）

1. **文末セミコロン不要 & UFCS 完全対応**: 文は改行で区切ります（`;` も可）。`x.f(a, b)` と `f(x, a, b)` は組込関数・関連関数・`trait` メソッド・可視な自由関数すべてで統一的に呼び出せます（例: `xs.map({ x -> x * 2 }).fold(0, { a, b -> a + b })`、`s.trim().parse_int()?`、`x.put()`）。
2. **`int` と `float` は完全分離**: 暗黙変換はありません。整数は `int`（64bit）、小数は `float`（`f64`）です。
3. **文字列リテラルは `'...'` と `` `...` `` のみ**: 通常の文字列はシングルクォート `'hello'` を使い、式展開テンプレートは `` `val={x}` `` を使います（ダブルクォート `"..."` は廃止されました）。
4. **無名関数はブレースラムダ `{ x -> ... }`**: `{ x -> x + 1 }`、`{ a: int, b: int -> a + b }`、0 引数は `{ -> work() }` と書きます（式の `fn(...)` は廃止）。外側の `let mut` 変数はクロージャ内から再代入できません（共有状態の更新には `Ref::new(v)` / `cell.get()` / `cell.set(v)` / `cell.update({ x -> ... })` を使います）。
5. **`trait` と `capability` は完全分離**:
   - `trait`: データ型のインターフェース（`self` を取り `impl Trait for Type` で実装、`<T: Eq + Ord>` で制約）。
   - `capability`: 代数的効果（`self` なし、`Cap::op(...)` で呼び出し、`with Cap { op(x) -> ... } in { body }` でハンドラ提供、効果多相は `<R: Capability>`）。
6. **`pub fn` / `pub trait` / `pub capability` には `with` 明示が必須**: 要求がない公開関数には必ず `with {}` を書きます（例: `pub fn add(a: int, b: int) -> int with {} { a + b }`）。非公開 `fn` は `with` 省略時に自動推論されます。
7. **`?` / `? { ... }` / `try { ... }` と `Fail<E>` の統合**: `expr?`（およびエラー変換 `res ? { e -> ... }` / `opt ? { -> err }`）は `Fail<E>` を送出するため、`xs.map({ s -> s.parse_int()? })` のように高階関数のクロージャをそのまま貫通します。戻り値型が `Result<T, E>` / `Option<T>` の関数や `try { ... }` ブロックが自動捕捉します。
8. **`async` / `.await` / `Promise` は存在しない（色なし非同期）**: 非同期処理は `with Async`（`Async::sleep_ms`, `Async::yield_now`, `all`, `std::join`, 非同期 `extern`）を通常の同期コードと同じ見た目で呼びます。
9. **ゼロ除算と配列添字はコンパイル時証明が必須**: `a / b` には `b != 0`、`v[i]` には `0 <= i && i < v.len()` の証明が要ります（安全取り出しには `v.get(i)` / `v.first()` / `v.last()` -> `Option<T>` も使えます）。
10. **標準出力は `put(値)` / `println(文字列)`、標準エラー出力は `eput(値)` / `eprintln(文字列)`**: `Console::println` と `Stderr::eprintln` に解決され、`main` と `test` では自動提供されます（`with Console` / `with Stderr` で捕捉・差し替え可）。

## 2. 最小完動コードとエージェント自己検証ループ

```hibana
use std -> *

pub type Byte = int[x -> 0 <= x && x <= 255]
pub type NonZero = int[x -> x != 0]

pub fn mean_byte(xs: Vec<Byte>, scale: NonZero) -> int with {} {
    let mut total = 0
    for i in 0..xs.len() {
        total = total + xs[i]
    }
    total / scale
}

fn main() {
    let data: Vec<Byte> = [10, 20, 30]
    `result = {data.mean_byte(3)}`.put()
}
```

コードを編集したら、必ず以下の高速 CLI ループ（数十ミリ秒）で検証してください:

```sh
hibana verify app.hb --strict              # 1. 全入力シンボリック形式検証（.spec.hb 自動連動・反例生成）
hibana check app.hb                        # 2. 構文・マクロ・型・細分化型・verify の高速検査
hibana fmt app.hb                          # 3. 標準フォーマット整形（.spec.hb / verify 完全対応）
hibana test app.hb                         # 4. ファイル内 test / describe / it の実行
hibana app.hb                              # 5. インタプリタで main を即時実行
hibana build app.hb                        # 6. ホスト OS 向け単一ネイティブバイナリ出力
hibana build app.hb -t windows-x64         #    (-t: linux-x64 | windows-x64 | wasm | js)
```

## 3. 詳細トピック（必要な章だけ `hibana instruction <topic...>` で参照）

- `hibana instruction syntax`  — 基本構文、UFCS、`{ x -> ... }` ラムダ、`struct`/`enum`/`match`、`?` / `try`、`use`/`pub`
- `hibana instruction refine`  — 細分化型 `T[x -> P(x)]`（`struct`/`enum`/`Vec`/`Set`/`Map`・`.tag()`/`.is()`・帰納的ループ長証明）、アンボクシング、`refine<T>(x)`
- `hibana instruction verify`  — `verify` 全入力形式検証、`.spec.hb` 自動連動・仕様先行ワークフロー、反例生成、補題証明
- `hibana instruction effects` — `trait` と `capability` の分離、`with ... in` ハンドラ、`exit` 脱出、色なし非同期
- `hibana instruction macros`  — `syntax` と `macro` による衛生構文拡張、`quote`、`.do()` 雛形マクロ
- `hibana instruction stdlib`  — 組込関数・`std` / `std::math` / `std::env` / `std::fs` / `std::build` API 一覧と `test`
- `hibana instruction json`    — 生成物ゼロの `std::json`（レコード `enum` フラットタグ・`schema<T>()` 到達不能バリアント枝刈り・`verify` 往復証明）
- `hibana instruction sql`     — 生成物ゼロの `.sql` 直接 `use`、`CHECK` 細分化型変換、`std::sql::SqlDb` (D1 / SQLite / モック)
- `hibana instruction targets` — Linux ELF64 / Windows `.exe` / WASM (`--exports`) / JS `extern` FFI とビルドスクリプト
- `hibana instruction all`     — 全トピックを一括表示
- `hibana instruction --skill-md` — エージェント用 `SKILL.md`（YAML frontmatter 付き）形式で出力
"#;

pub const TOPIC_SYNTAX: &str = r#"# [syntax] 基本構文・UFCS・ラムダ・データ型・エラー伝播・モジュール

## 関数・UFCS・ブレースラムダ・`Ref<T>`

- 不変束縛は `let x = 1`、再代入可能変数は `let mut x = 1`（更新は `x = x + 1` または複合代入 `x += 1`, `-=`, `*=`, `/=`, `%=`）。`float` は指数表記（`1e-3`, `2.5e+4`）に対応します。
- **UFCS（統一関数呼び出し構文）**: `x.f(a, b)`（および型引数付き `x.f<T>(a)` / `x.f::<T>(a)`、構造体の関数型フィールド `s.cb(a)`）は型の関連関数・`trait` メソッド・現在モジュールで可視な自由関数 `f(x, a, b)`・組込プリミティブへ統一解決されます。
- **ブレースラムダ**: `{ x -> x + 1 }`、`{ a: int, b: int -> a + b }`、0 引数 `{ -> 42 }`。ローカル束縛 `let f = { s -> s.trim() }` の引数型も同一ブロック内の後続呼び出し・高階関数渡しから自動推論されます。
- 外側のローカル変数は値キャプチャされ、外側の `let mut` へのクロージャ内再代入はコンパイルエラーになります。共有状態は `let c = Ref::new(0)` を作り `c.get()` / `c.set(1)` / `c.update({ n -> n + 1 })` で更新します。

## `struct` / `enum` / `match` / `?`・`? { ... }`・`try { ... }`

- `match` は網羅性検査を行います。
- `Result<T, E>` と `Option<T>` に対する `?` は `Fail<E>`（`Option?` は `Fail<unit>`）を送出します。
  - そのまま伝播: `expr?`
  - その場でエラー型変換: `res ? { e -> `parse error: {e}` }`、`opt ? { -> 'missing item' }`
  - クロージャ貫通 + 局所捕捉: `let parsed = try { lines.map({ s -> s.trim().parse_int()? }) }`
  - 戻り値型が `Result<T, E>` の関数は `Fail<E>` を、`Option<T>` の関数は `Fail<unit>` を自動捕捉します。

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

fn parse_all_doubled(items: Vec<String>) -> Result<Vec<int>, String> {
    let nums = items.map({ raw -> raw.trim().parse_int()? * 2 })
    Ok(nums)
}

fn first_positive(items: Vec<int>) -> Result<int, String> {
    let v = items.find({ x -> x > 0 }) ? { -> 'no positive item' }
    Ok(v)
}

fn main() {
    let uid = UserId(7)
    let c = Shape::Circle(Point { x: 0.0, y: 0.0 }, 2.0)
    put(`uid={uid.0} area={c.area_approx()}`)
    put([' 10 ', '21'].parse_all_doubled())
    put([-3, 8].first_positive())
}
```

## マルチファイル `use` と可視性 `pub`

- `use util` → 同じディレクトリの `util.hb` を読み込み、`util::helper()` のように `::` で参照します。
- `use foo::bar -> { Item, run }` → 指定した公開名前だけを未修飾（および UFCS メソッド候補）として取り込みます。
- `use foo::bar -> *` → 全公開シンボルを取り込みます。
- 他モジュールに公開する宣言には `pub` を付け、`pub fn`・`pub trait` メソッド・`pub capability` 操作には必ず `with` 節（要求なしは `with {}`）を明記します。
"#;

pub const TOPIC_REFINE: &str = r#"# [refine] 細分化型・コンパイル時証明の定石・物理アンボクシング

## 細分化型の構文と対象

`基底型[変数 -> 条件式]` で条件を満たす値だけを許す部分型を作ります（対象: `int`, `float`, `bool`, `String`, `Vec<T>`, `struct`）。条件式内では `v.len() > 0`（または `len(v) > 0`）に加え、`Range[r -> r.lo <= r.hi]` や `Span[s -> len(s.label) <= s.max_len]` のような構造体フィールド横断の不変条件もそのまま記述できます。
コンパイル時に純 Rust の無限精度区間・差分論理・線形整数算術（LIA）・厳密有理数ソルバが証明し、実行時の述語チェックオーバーヘッドはゼロです。

## 証明を通す定石（コンパイルエラーが出たときの対処）

1. **ループ添字変数**: `for i in 0..v.len()` を使うか、`let mut i: int[k -> k >= 0] = 0` のように不変条件を型注釈に書いて `while i < v.len()` で回してください。
2. **分岐による絞り込み**:
   - `if d != 0 { a / d }`、`if 0 <= idx && idx < xs.len() { xs[idx] }`
   - `match d { 0 -> 0, -1 -> 0, _ -> a / d }`（先行アームのリテラル否定が後続アームに自動伝播します）
3. **外部入力・実行時昇格**: 静的に範囲が分からない整数 `n: int` を細分化型 `T` に昇格させるには `refine<T>(n)`（戻り値 `Result<T, String>`）を使います。
4. **`Ref<T>` の不変性**: `Ref<Pos>` を `Ref<int>` として渡すことはできません（型引数不変）。

## 物理表現アンボクシング（`Byte` / `SafeInt` / `Int64`）

| 区間 | 代表的な型エイリアス | JS 出力 | Native / WASM 出力 |
|---|---|---|---|
| `0 <= x <= 255` | `type Byte = int[x -> 0 <= x && x <= 255]` | `Number` / `Vec<Byte>` は `Uint8Array` | 1 byte 即値・1 byte 配列 |
| `-2^31 ..= 2^31-1` | 32bit 範囲 | `Number` / `Int32Array` | `i32` 即値 |
| `-(2^53-1) ..= 2^53-1` | `type SafeInt = int[x -> -9007199254740991 <= x && x <= 9007199254740991]` | `Number`（`BigInt` 回避） | `i64` レジスタ即値 |
| 一般の `int` | `int` | `BigInt` + 64bit 境界検査 | `i64` + `jo` オーバーフロートラップ |

```hibana
use std -> *

pub type Byte = int[x -> 0 <= x && x <= 255]
pub type Small = int[x -> -1000 <= x && x <= 1000]
pub type SafeInt = int[x -> -9007199254740991 <= x && x <= 9007199254740991]
pub type NonEmptyBytes = Vec<Byte>[xs -> xs.len() > 0]

pub fn dot2(a: Small, b: Small, c: Small, d: Small) -> SafeInt with {} {
    a * b + c * d
}

pub fn head_byte(xs: NonEmptyBytes) -> Byte with {} {
    xs[0]
}

fn main() {
    let raw = 42
    match refine<Byte>(raw) {
        Ok(b) -> put(b + dot2(10, 20, 3, 4)),
        Err(msg) -> put(msg),
    }
    let bytes: NonEmptyBytes = [9, 10]
    put(bytes.head_byte())
}
```
"#;

pub const TOPIC_EFFECTS: &str = r#"# [effects] `trait` と `capability` の分離・`with ... in`・色なし非同期

## `trait`（データ型のインターフェース）

- `trait Describe { fn describe(self) -> String }` のように `self` を受け取り、`impl Describe for Point { ... }` で型に実装します。
- ジェネリック型境界 `<T: Eq + Ord>` に指定でき、`x.describe()` で呼び出します（`with` 節には置けません）。

## `capability`（代数的効果と依存注入）

- `capability Audit { fn record(msg: String) with Console }` のように `self` を持たない操作集合を宣言します。
- **呼び出し**: 常に `Audit::record('msg')` のように `Cap::op(...)` で明示呼び出しします（`put` / `println` のみプレリュード糖衣として未修飾・UFCS 可）。
- **要求宣言**: `fn work() with Audit, Async`、高階関数の効果多相は `fn apply<A, B, R: Capability>(x: A, f: (A) -> B with R) -> B with R`。
- **ハンドラ提供**: `with Cap1 { op1(a) -> expr, op2(b) -> { ... } }, Cap2 { op() -> val } in { body }`（複数操作を持つ `capability` も直接提供でき、網羅性が静的に検査されます）。
- **早期脱出 `exit`**: ハンドラ操作アーム内で `exit 値` を実行すると、`with ... in` 式全体の値として即座に巻き戻ります。

## 色なし非同期（Colorless Async）

`async` や `.await` は書きません。`Async::sleep_ms(ms)`、`Async::yield_now()`、`all(thunks)`、`std::join(f, g)`、または `with Async` を持つ `extern` 関数を普通の式として呼ぶだけです。

```hibana
use std -> *

pub capability Audit {
    fn record(msg: String) with Console
}

fn fetch_step(id: int[x -> x >= 0]) -> int with Audit, Async, Console {
    Async::sleep_ms(1)
    Audit::record(`done #{id}`)
    id * 10
}

fn risky(n: int) -> int with Fail<String> {
    if n < 0 {
        Fail::fail('negative input')
    }
    n + 1
}

fn main() {
    let tag = '[JOB] '
    with Audit { record(msg) -> Console::println(tag + msg) } in {
        // 現在の with 文脈を保ったまま並行実行（JS では Promise.all に自動降下）
        let results = all([
            { -> fetch_step(1) },
            { -> fetch_step(2) },
        ])
        put(results)
    }

    // try { ... } による Fail<String> -> Result<int, String> 捕捉
    put(try { risky(10) })
    put(try { risky(-1) })
}
```
"#;

pub const TOPIC_MACROS: &str = r#"# [macros] 衛生構文拡張マクロ (`syntax` / `macro`)

hibana のマクロはフロントエンドで衛生的に展開され、**展開後のコードに対しても細分化型の証明と `with` 効果検査が 100% 適用されます**。

## 1. `quote { ... }` を使う構文マクロ

- `syntax Name = Pattern` で再利用可能な文法規則を定義できます。
  - 空白なし隣接は `'@' ~ ident:Ident` のように `~` で繋ぎます。
  - 繰り返しは `item*`、`item+`、`item?`、区切り付き繰り返しは `(item:Expr) % ','`。
  - 主な構文カテゴリ: `Ident`, `Int`, `Float`, `String`, `Template`, `Atom`, `Expr`, `Block`, `Stmt`, `Type`, `Text`。
  - **`Atom` と `Expr` の使い分け**: `Atom` は二項演算子（`<`, `+` 等）を後続から消費しない 1 個の一次・後置式（式マクロ呼び出し `<h1 ...>...</h1>`・`<input ... />`・`<>...</>`、`{ expr }` ブロック式、リテラル、関数・UFCS チェーン等）にマッチし、`syn<Atom>` としてそのまま `$x` に展開できます。JSX の子要素や属性値のように空白・改行区切りで要素を並べる DSL には `Atom`（例: `children:Atom*`、`val:Atom`）を使うのが定石です。
- `macro Name(Pattern) { quote { ... } }` の中で `$x`、`$x.field`、`${文字列や計算式}`、`$( ... )*` を使って構文木を組み立てます。
- **LSP ホバー連携 (`///` + `quote { /// ... }`)**: `macro` 宣言直前の `///`（全体の説明）に加え、分岐ごとの `quote { ... }` 先頭に `/// 分岐説明（${x.field} 補間可）` を書くと、`hibana lsp` が呼び出し箇所ごとに実際に選ばれた分岐の説明をホバー表示します（実行時コストはゼロ）。
- マクロ内で束縛した変数名は自動的に衛生マーク（`SyntaxContext`）で分離され、呼び出し側の同名変数を汚染・捕捉しません。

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

## 3. `Atom` と再帰 `enum` による本物の JSX / フラグメント記法の定石

`Atom` カテゴリを使うと、React / JSX と同じく `[]` もカンマも余計な外側 `{}` もなしで `<tag attr='...' dyn={expr}>...</tag>`・`<input ... />`・`<>...</>` をユーザーランド衛生マクロだけで完結定義できます（閉じタグ不一致は `error(...)` でコンパイル時エラーにできます）。

```hibana
use std -> *

pub struct Attr {
    name: String,
    val: String,
}

pub enum VNode {
    Elem(tag: String, attrs: Vec<Attr>, children: Vec<VNode>),
    Frag(children: Vec<VNode>),
    Text(s: String),
}

fn txt(s: String) -> VNode { Text(s) }
fn frag(cs: Vec<VNode>) -> VNode { Frag(cs) }

syntax JsxAttr = key:Ident '=' val:Atom

macro JsxElem('<' ~ open:Ident attrs:JsxAttr* '>' children:Atom* '</' ~ close:Ident ~ '>') {
    if str_of(open) != str_of(close) {
        error('JSX closing tag mismatch: <' + str_of(open) + '> vs </' + str_of(close) + '>')
    }
    quote {
        Elem(
            ${str_of(open)},
            [$( Attr { name: ${str_of(attrs.key)}, val: $attrs.val } ),*],
            [$( $children ),*],
        )
    }
}

macro JsxVoid('<' ~ tag:Ident attrs:JsxAttr* '/>') {
    quote {
        Elem(
            ${str_of(tag)},
            [$( Attr { name: ${str_of(attrs.key)}, val: $attrs.val } ),*],
            [],
        )
    }
}

macro JsxFrag('<' ~ '>' children:Atom* '</' ~ '>') {
    quote {
        Frag([$( $children ),*])
    }
}

fn render(node: VNode) -> String {
    match node {
        Text(s) -> s,
        Frag(cs) -> cs.map(render).join_str(''),
        Elem(tag, attrs, cs) -> {
            let a = attrs.map({ x -> ' ' + x.name + '="' + x.val + '"' }).join_str('')
            let body = cs.map(render).join_str('')
            if cs.len() == 0 && tag == 'input' {
                '<' + tag + a + ' />'
            } else {
                '<' + tag + a + '>' + body + '</' + tag + '>'
            }
        },
    }
}

fn main() {
    let theme = 'dark'
    let title = 'Hanabi'
    let tasks = ['routing', 'ssr']
    let card = <section class='card' data_theme={theme}>
        <h1>{txt(title)}</h1>
        <>
            <ul class='features'>
                {tasks.map({ t -> <li class='item'>{txt(t)}</li> }).frag()}
            </ul>
            <input name='title' placeholder='New task...' />
        </>
    </section>
    put(card.render())
}
```
"#;

pub const TOPIC_STDLIB: &str = r#"# [stdlib] 組込関数・標準ライブラリ一覧・`test` 構文

## 常時使えるプレリュード・組込操作（`use` 不要、UFCS 対応）

- **出力・停止**: `put(any)` / `println(str)` (`Console::println`), `eput(any)` / `eprintln(str)` (`Stderr::eprintln`), `panic(msg) -> never`, `Fail::fail(err) -> never`
- **数値・変換・細分化昇格**: `to_float(n)` (`int -> float`), `parse_int(s)`, `parse_float(s)`, `abs(n) -> int[r -> r >= 0]`, `refine<T>(val) -> Result<T, String>`
- **配列 (`Vec<T>`)**: `v.len()`、`v.push(elem)`（Tail-Claim による償却 $O(1)$ 永続追記）、`v.set_at(idx, elem)`（`0 <= idx < v.len()` 証明必須）、`v.contains(elem)`
- **文字列・UTF-8 (`String`)**: `s.len()`、`s.split(sep)`、`s.slice(start, end)`、`s.starts_with(prefix)`、`s.ends_with(suffix)`、`s.contains(needle)` / `str_contains(s, needle)`、`s.index_of(needle) -> Option<int[i -> i >= 0]>`、`s.replace(from, to)`、`xs.join_str(sep)`、`s.chars()`、`ch.code()`、`char_from_code(cp) -> Result<String, String>`、`s.to_utf8_bytes() -> Vec<Byte>`、`from_utf8_bytes(bytes) -> Result<String, String>`、`val.to_string()`
- **可変参照 (`Ref<T>`)**: `Ref::new(init) -> Ref<T>`、`r.get() -> T`、`r.set(val)`、`r.update({ x -> ... })`（`use std` 時）
- **非同期・並行 (`with Async`)**: `Async::sleep_ms(ms)`、`Async::yield_now()`、`all(vec_of_thunks) -> Vec<T>`

## 標準モジュール

- **`use std`**（または `use std -> *`）:
  - 型・トレイト: `Option<A> { None, Some(A) }`, `Result<A, E> { Ok(A), Err(E) }`, `Pair<A, B> { first: A, second: B }`, `Map<K, V>`, `Set<K>`, `Eq`, `Ord`（`int`/`float`/`String`/`bool` 実装済み）, `Display`
  - 関数（すべて UFCS `x.fn(...)` 可）: `Option::{is_some, is_none, unwrap, unwrap_or}`, `Result::{is_ok, is_err, unwrap, unwrap_or}`, `Map::{empty, len, is_empty, get, contains_key, insert, remove, keys, values, entries, from_entries}`, `Set::{empty, len, is_empty, contains, insert, remove, values, to_vec, from_vec}`, `Ref::update`, `max`, `min`, `contains`, `assert`, `assert_eq`, `map`, `filter`, `fold`, `find`, `some`, `every`, `range`, `sum`, `concat`, `reverse`, `get`, `first`, `last`, `trim`, `replace`, `join_str`, `join`
- **`use std::collections`**: `Map<K, V>`, `Set<K>`（`std` からも直接利用可能）
- **`use std::math`**: `math::abs_float(x)`, `math::sqrt(x)`, `math::floor(x)`, `math::ceil(x)`, `math::round(x)`
- **`use std::env -> { Env }` / `use std::fs -> { Fs }`**（CLI / ファイル I/O ケイパビリティ。`with Env { ... } in` / `with Fs { ... } in` でモック差し替え可）:
  - `Env::args() -> Vec<String>`, `Env::var(name: String) -> Option<String>`, `Env::exit(code: int) -> never`
  - `Fs::exists(path: String) -> bool`
  - `Fs::read_text(path: String) -> Result<String, String>`（`path == '-'` で標準入力全文読取）
  - `Fs::read_bytes(path: String) -> Result<Vec<Byte>, String>`（`path == '-'` で標準入力バイナリ読取）
  - `Fs::write_text(path: String, text: String) -> Result<unit, String>`
  - `Fs::write_bytes(path: String, bytes: Vec<int>) -> Result<unit, String>`
- **`use std::crypto`**（4 バックエンド共通の純粋暗号・符号化プリミティブ）:
  - 符号化: `hex_encode(bytes)`, `hex_decode(s)`, `base64_encode(bytes)`, `base64_decode(s)`, `base64url_encode(bytes)`, `base64url_decode(s)`
  - ハッシュ・MAC・KDF: `sha256(bytes)`, `sha256_hex(str)`, `sha384(bytes)`, `sha512(bytes)`, `hmac_sha256(key, data)`, `hmac_sha256_hex(key, msg)`, `hkdf_sha256(ikm, salt, info, len)`
  - 定数時間比較・ビット演算 (`std`): `constant_time_eq`, `constant_time_eq_str`, `bit_and`, `bit_or`, `bit_xor`, `bit_not`, `bit_shl`, `bit_shr`, `bit_sar`, `wrapping_add`, `wrapping_sub`, `wrapping_mul`, `u8_mask`
- **`use std::url`**（RFC 3986 URL 解析・相対解決・クエリ/パーセント符号化）:
  - `Url::parse(raw) -> Result<Url, String>`, `u.format()`, `u.effective_port()`, `u.origin()`, `u.host_header_value()`, `u.request_target()`, `u.resolve(rel)`, `u.with_query_params(pairs)`
  - `encode_component`, `decode_component`, `encode_form_component`, `decode_form_component`, `parse_query`, `build_query`, `query_get`
- **`use std::http -> { Http, Request, Response, Header, Method, send, get, get_text, post_json }`**（HTTPS / HTTP クライアントケイパビリティ。既定で OS ルート CA + SAN 厳格検証、`with Http { send(req) -> ... } in` で WASM 含む全ターゲットでモック可）:
  - ビルダ: `Request::{get, head, post, put, patch, delete}(url)`, `.header(k, v)`, `.bearer_auth(tok)`, `.basic_auth(u, p)`, `.json_body(s)`, `.form_body(pairs)`, `.text_body(s)`, `.bytes_body(bs)`, `.timeout(ms)`, `.no_redirects()`, `.max_redirects(n)`, `.with_insecure_skip_verify(true)`
  - レスポンス: `resp.status`, `resp.is_success()`, `resp.header_get(name)`, `resp.text()`, `resp.ensure_success()`
- **`use std::build -> { Build, Byte }`**（ビルドスクリプト・テスト専用ケイパビリティ）:
  - `Build::compile(path, target) -> Vec<Byte>`, `Build::compile_wasm(path, exports) -> Pair<Vec<Byte>, String>`, `Build::write_executable(path, bytes)`

## 組込テスト（`hibana test <files...>`）

```hibana
use std -> *
use std::math

test 'コレクション UFCS と数学関数' {
    let xs = [1, 2, 3].map({ x -> x * 10 })
    assert_eq(xs.sum(), 60)
    assert_eq(math::sqrt(10.0).floor(), 3)
}

test 'ケース独立セットアップ' {
    let counter = Ref::new(10)
    describe 'Ref 更新' {
        it '加算' {
            counter.update({ n -> n + 5 })
            assert_eq(counter.get(), 15)
        }
        it '別ケースは初期値 10 から開始' {
            assert_eq(counter.get(), 10)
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
use std::build -> { Build }
use std::fs -> { Fs }

fn main() {
    let src = 'first.hb'
    Fs::write_bytes('dist/first.mjs', Build::compile(src, 'js'))?
    Fs::write_bytes('dist/first.wasm', Build::compile(src, 'wasm'))?
    Build::write_executable('dist/first', Build::compile(src, 'linux-x64'))
    Fs::write_bytes('dist/first.exe', Build::compile(src, 'windows-x64'))?
}
```
"#;

pub const TOPIC_VERIFY: &str = r#"# [verify] `verify` 全入力形式検証・`.spec.hb` 仕様先行ワークフロー・補題証明

## 1. なぜ関数シグネチャではなく `verify` と `.spec.hb` に仕様を分離するのか

関数シグネチャの細分化型は「ゼロ除算防止」「配列境界」「`Byte` 等の物理アンボクシング」には強力ですが、複数関数にまたがる代数的法則（往復一致 `decode(encode(x)) == x`、べき等性 `clamp(clamp(x)) == clamp(x)`、合計保存則など）をすべて戻り値型に押し込むとシグネチャが肥大化します。

`verify` と `.spec.hb` は、**実装側の関数シグネチャを簡潔に保ったまま、全入力空間に対する契約と不変条件を純 Rust シンボリックエンジンで静的に証明**し、証明完了後は **0 バイト / 0 命令に完全消去**します。

## 2. `verify` 構文・`assume` / `assert`・空虚な証明の拒否

- トップレベルに `verify '仕様名' (引数...) { ... }` を記述します（引数リスト `()` 空も可）。
- 引数型には細分化型および先行引数を参照する依存細分化型（例: `hi: int[h -> lo <= h]`）をそのまま書けます。
- 本体では前提条件を追加する `assume(条件)` と、証明目標を宣言する `assert(条件)` を使います。
- **空虚な証明（Vacuous Proof）の機械的拒否**: 引数の細分化条件と `assume(...)` が矛盾して到達可能パスが 0 本になった場合、`前提条件が矛盾しているため空虚な仕様です` としてコンパイルエラーになります（矛盾した前提を足して不正に証明を通すことはできません）。
- **純粋性制約**: `verify` 本体および `.spec.hb` 内の補助関数は純粋計算（`with {}`）のみ許可され、`Console` / `Fs` / `Http` 等の副作用、`extern`、`main`、`Ref` はコンパイル時に拒否されます。
- **反例（Counterexample）自動復元**: `assert` が成り立たない入力が存在する場合、`反例 x = 10, lo = 5, hi = 5 のとき行 14 の assert(...) が偽になります` のように具体的な反例値が出力されます。

```hibana
pub fn clamp(x: int, lo: int, hi: int) -> int with {} {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

pub struct AccountPair {
    a: int,
    b: int,
}

pub fn transfer(p: AccountPair, amount: int) -> AccountPair with {} {
    if amount <= 0 || p.a < amount {
        p
    } else {
        AccountPair { a: p.a - amount, b: p.b + amount }
    }
}

verify 'clamp stays within bounds and is idempotent' (x: int, lo: int, hi: int[h -> lo <= h]) {
    let y = clamp(x, lo, hi)
    assert(lo <= y && y <= hi)
    assert(clamp(y, lo, hi) == y)
}

verify 'transfer conserves total balance' (p: AccountPair, amount: int) {
    assume(p.a >= 0 && p.b >= 0)
    let next = transfer(p, amount)
    assert(next.a >= 0 && next.b >= 0)
    assert(next.a + next.b == p.a + p.b)
}

fn main() {
    println(clamp(42, 0, 10).to_string())
}
```

## 3. `.spec.hb` 自動ペアリングと 3 ステップ仕様先行ワークフロー

`<dir>/<stem>.hb` を読み込む際（エントリモジュールおよび `use` で解決される全ローカルモジュール）、同ディレクトリに **`<dir>/<stem>.spec.hb`** が存在すればコンパイラが自動的に仕様モジュールとしてペアリングします。

- `<stem>.spec.hb` からは `<stem>.hb` 内の型・構造体・列挙型・純粋関数（非公開定義を含む）を直接参照できます。
- 逆に本番の `.hb` から `.spec.hb` を `use` することは禁止されます。
- 人間が `foo.spec.hb` を読み取り専用で配置すれば、エージェントが `foo.hb` だけを編集して `hibana check foo.hb` や `hibana build main.hb` を実行しても、`foo.spec.hb` の証明を通過しない限りビルドは絶対に通りません。

### エージェントの仕様先行開発 3 ステップ（必須プラクティス）

1. **`.spec.hb` に仕様を書く**: 実装を書く前に `<stem>.spec.hb` に不変条件・境界条件・往復法則を `verify` ブロックとして記述する。
2. **`.spec.hb` を弱めずに `.hb` を実装する**: `hibana verify <パス> --strict`（ディレクトリ再帰走査・`verify` 0 件時は非ゼロ終了）を実行し、仕様を緩めたり矛盾する `assume` を足したりせずに証明を通す。
3. **実装を意図的に壊して `hibana verify` が反例で拒否することを確認する**: 境界の不等号や符号を 1 箇所だけ意図的に壊し、`hibana verify` が具体的な反例を出して拒否することを確認してから正しい実装に戻す（仕様が自明な恒真になっていないことの裏付け）。

## 4. 補題関数（Lemma）と再帰の停止測度・帰納証明

再帰関数をまたぐ性質を証明するときは、純粋補題関数 `fn lemma_*(...)`（または `.spec.hb` 内の補助関数）を定義して帰納法のステップを記述できます。補題関数どうしの循環依存は DAG 検査で拒否され、再帰関数には非負整数の厳密減少または列挙型/構造体の部分要素への構造的縮小が要求されます。

```hibana
use std -> { assert }

fn sum_to(n: int) -> int {
    if n <= 0 {
        0
    } else {
        n + sum_to(n - 1)
    }
}

fn lemma_sum_nonneg(n: int[k -> k >= 0]) {
    if n == 0 {
        assert(sum_to(0) == 0)
    } else {
        lemma_sum_nonneg(n - 1)
    }
    assert(sum_to(n) >= 0)
}

verify 'sum_to is always non-negative' (n: int[k -> k >= 0]) {
    lemma_sum_nonneg(n)
    assert(sum_to(n) >= 0)
}

fn main() {
    println(sum_to(5).to_string())
}
```
"#;

pub const INSTRUCTION_TOPICS: &[InstructionTopic] = &[
    InstructionTopic {
        slug: "syntax",
        summary: "基本構文、UFCS、{ x -> ... } ラムダ、struct/enum/match、? / try、use/pub",
        body: TOPIC_SYNTAX,
    },
    InstructionTopic {
        slug: "refine",
        summary: "細分化型 T[x -> P(x)]、証明を通す定石、Byte/SafeInt アンボクシング、refine<T>",
        body: TOPIC_REFINE,
    },
    InstructionTopic {
        slug: "verify",
        summary: "verify 全入力形式検証、.spec.hb 自動連動と仕様先行ワークフロー、反例生成、補題証明",
        body: TOPIC_VERIFY,
    },
    InstructionTopic {
        slug: "effects",
        summary: "trait と capability の分離、with ... in ハンドラ、exit 脱出、色なし非同期",
        body: TOPIC_EFFECTS,
    },
    InstructionTopic {
        slug: "macros",
        summary: "syntax と macro による衛生構文拡張、quote、.do() 雛形マクロ",
        body: TOPIC_MACROS,
    },
    InstructionTopic {
        slug: "stdlib",
        summary: "組込関数・std / std::math / std::env / std::fs / std::build API 一覧と test",
        body: TOPIC_STDLIB,
    },
    InstructionTopic {
        slug: "json",
        summary: "生成物ゼロの std::json (encode<T> / decode<T> 細分化型一括検証・物理アンボクシング・verify 往復証明)",
        body: TOPIC_JSON,
    },
    InstructionTopic {
        slug: "sql",
        summary: "生成物ゼロの .sql 直接 use、CHECK 細分化型変換、std::sql::SqlDb (D1 / SQLite / モック)",
        body: TOPIC_SQL,
    },
    InstructionTopic {
        slug: "targets",
        summary: "Linux ELF64 / Windows .exe / WASM (--exports) / JS extern FFI とビルドスクリプト",
        body: TOPIC_TARGETS,
    },
    InstructionTopic {
        slug: "lsp",
        summary: "ゼロ依存 hibana lsp (.hb / .spec.hb / .sql 横断の即時証明・定義ジャンプ) と Zed 連携",
        body: TOPIC_LSP,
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
                    "spec" | "proof" | "contracts" => "verify",
                    "effect" | "with" | "async" | "trait" | "traits" | "capability" => "effects",
                    "macro" => "macros",
                    "std" | "lib" | "test" | "testing" => "stdlib",
                    "json" | "serde" | "codec" => "json",
                    "sql" | "db" | "sqlite" | "d1" => "sql",
                    "target" | "build" | "wasm" | "native" | "js" | "ffi" | "extern" => "targets",
                    "lsp" | "ide" | "editor" | "zed" => "lsp",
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
description: Write, formally verify (`verify` & `.spec.hb`), test, and cross-compile programs in the hibana v0.6 programming language (UFCS, refinement types with compile-time interval/LIA proofs, zero-cost `.spec.hb` symbolic verification with counterexamples, separated `trait` and monomorphized generic `capability` with `with ... in`, `?` / `try` unifying Result/Option and Fail<E> across closures, colorless async, hygienic syntax macros, and zero-linker Linux ELF / Windows PE .exe / WASM / JS builds).\n\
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
            // `Build::compile('first.hb', ...)` のビルドスクリプト例以外はそのまま実行または `hibana test` も通す
            if code.contains("\ntest '") || code.starts_with("test '") {
                let summary = crate::run_tests(code)
                    .unwrap_or_else(|e| panic!("instruction test block #{idx} failed: {e}"));
                assert_eq!(
                    summary.passed, summary.total,
                    "block #{idx} had failing tests"
                );
            } else if code.contains("fn main()") && !code.contains("Build::compile(") {
                crate::eval(code)
                    .unwrap_or_else(|e| panic!("instruction main block #{idx} failed eval: {e}"));
            }
        }
    }

    #[test]
    fn topic_routing_aliases_and_skill_md_work() {
        let quick = render_instructions(&[]).unwrap();
        assert!(quick.contains("hibana instruction syntax"));

        let verify_doc =
            render_instructions(&["spec".into(), "proof".into(), "contracts".into()]).unwrap();
        assert!(verify_doc.contains("[verify]"));
        assert!(verify_doc.contains(".spec.hb"));

        for alias in ["sql", "db", "sqlite", "d1"] {
            let sql_doc = render_instructions(&[alias.into()]).unwrap();
            assert!(sql_doc.contains("[sql]"), "alias {alias} missing [sql]");
            assert!(sql_doc.contains("SqlDb"), "alias {alias} missing SqlDb");
        }

        let skill = render_instructions(&["--skill-md".into()]).unwrap();
        assert!(skill.starts_with("---\nname: hibana\n"));

        assert!(render_instructions(&["unknown_xyz".into()]).is_err());
    }
}
