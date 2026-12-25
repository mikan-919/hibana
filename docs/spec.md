# hibana v0.3 言語仕様書

本書は `hibana v0.3` の言語仕様を定める。`hibana v0.3` は外部サードパーティ依存ゼロの純 Rust 一方通行パイプライン `Source -> Surface AST (衛生マクロ展開) -> HIR -> Check/純Rust制約ソルバ/単相化 -> Typed Core IR (1-Walk Quick 最適化 + IR 自己検算) -> Backends (Eval / JS 色なし非同期 / WASM / Native x86-64 ELF64 & PE32+)` を正本とする静的型付き言語である。

## 1. 字句と基本構文

- **コメント**: 行コメント `// ...` およびネスト可能なブロックコメント `/* ... */`。
- **文区切り**: 改行または `;`。ブロック `{ s1; s2; expr }` の末尾式（`;` なし）がそのブロックの値になる。
- **リテラル**:
  - `unit`: `()`
  - `bool`: `true`, `false`
  - `int`: 64bit 符号付き整数（`-9223372036854775808` 〜 `9223372036854775807`）
  - `float`: IEEE 754 倍精度浮動小数点数（`1.5`, `1e-3` 等。非有限値および `0.0` 除算は実行時エラー）
  - `String`: シングルクォート `'...'`（`\n`, `\r`, `\t`, `\\`, `\'`, `\0` エスケープ）、および式埋め込みテンプレート文字列 `` `hello {expr}` ``（ダブルクォート `"..."` は廃止）
  - `Vec<T>`: `[e1, e2, ...]`（値意味論の不変配列）
- **UFCS（Uniform Function Call Syntax）**:
  - `x.f(a, b)` と `f(x, a, b)` は組込関数（`len`, `push`, `set_at`, `split`, `slice`, `starts_with`, `chars`, `code`, `parse_int`, `sqrt`, `floor`, `to_string`, `put`, `println`, `Ref` の `get`/`set`）、型関連関数 `Owner::f(x, ...)`、`trait` メソッド、および呼び出し元モジュールで可視な自由関数にわたって統一的に解決される。
- **演算子優先順位（強い順）**:
  1. 後置 `.field`, `.0`, `.method(...)`, `[index]`, `(...)`, `?`, `? { ... }`
  2. 右結合べき乗 `**`（単項 `-` より強く結合するため `-2 ** 2 == -(2 ** 2) == -4`、`2 ** 3 ** 2 == 512`）
  3. 単項 `-`, `!`
  4. `*`, `/`, `%`
  5. `+`, `-`（`String + String` は文字列連結）
  6. `==`, `!=`, `<`, `<=`, `>`, `>=`
  7. 短絡論理積 `&&`（左辺の真偽条件は右辺の細分化型証明の仮定に伝播する）
  8. 短絡論理和 `||`

## 2. 数値型分離・細分化型（純 Rust 静的証明）と物理アンボクシング

- **`int` と `float` の分離**: `int` と `float` は暗黙変換や部分型関係を持たない独立したプリミティブ型である。
- **細分化型**: `T[x -> P(x)]`（対象: `int`, `float`, `bool`, `String`, `Vec<T>`）。述語内でも `xs.len()` が使用できる。
  - 例: `type Byte = int[x -> 0 <= x && x <= 255]`、`type NonZero = int[x -> x != 0]`、`type Positive = float[x -> x > 0.0]`、`type NonEmpty<T> = Vec<T>[v -> v.len() > 0]`。
  - 純 Rust の無限精度整数（区間伝播・差分論理・GCD 切り詰め整数 Fourier-Motzkin）および厳密有理数ソルバにより、部分型代入、ゼロ除算不在（`d != 0`）、配列添字境界（`0 <= i && i < v.len()`）をコンパイル時証明する。
- **物理表現 `PhysicalRep` と `OverflowMode`**:
  - 1 パス区間導出により整数式・配列要素は `UInt8` (`0..=255`)、`Int32`、`Int53` (`SafeInt`)、`Int64` に分類され、JS (`Number`/`Uint8Array`/`Int32Array`/`BigInt`)・WASM (`i32`/`i64`/1B ストライド)・x86-64 Native (レジスタ即値/1B 配列) へ直接アンボクシングされる。
  - 64bit 範囲内と静的に証明された演算は `OverflowMode::ProvenInBounds`、未証明の演算は `OverflowMode::Checked64`（溢れた瞬間に `オーバーフロー` で停止）となり、全 4 バックエンドで挙動が一致する。
- **実行時細分化検査**: `refine<T>(expr)` は実行時に述語を検査し `Result<T, String>` を返す。

## 3. データ型・ジェネリクス単相化・パターンマッチ

- **構造体 `struct`**: 名前付きフィールド `struct Point<T> { x: T, y: T }` およびタプル構造体 `struct UserId(int[x -> x > 0])`。
- **列挙型 `enum`**: `enum Option<A> { None, Some(value: A) }`、`enum Result<A, E> { Ok(value: A), Err(error: E) }`。
- **単相化（Monomorphization）**: すべてのジェネリック型・関数・トレイト実装は具体型および具体 `PhysicalRep` ごとに単相化される。
- **`match` と網羅性検査**: リテラル、変数束縛、ワイルドカード `_`、入れ子の構造体・バリアント分解をサポートし、非網羅パターンをコンパイル時に拒否する。

## 4. 制御構文・ブレースラムダ・可変参照 `Ref<T>`

- **分岐とループ**: `if cond { ... } else { ... }`、`while cond { ... }`、`for i in a..b { ... }`、`for x in xs { ... }`、`break`、`continue`、`return`。
- **ブレースラムダ**: `{ x -> x + 1 }`、`{ a: int, b: int -> a + b }`、0 引数 `{ -> expr }`（式の `fn(...)` は廃止）。外側のローカル変数はクロージャ生成時点の**不変値キャプチャ**であり、外側の `let mut` 変数に対するクロージャ内からの再代入はコンパイル時に拒否される。
- **可変参照 `Ref<T>`**: `Ref::new(v)`、`r.get()`（または `Ref::get(r)`）、`r.set(v)`（または `Ref::set(r, v)`）、`r.update({ x -> ... })`、`r1 == r2`（セル同一性比較）。細分化型の健全性を保つため、`Ref<T>` は型引数 `T` に関して**厳密に不変（invariant）**である。

## 5. `trait` と `capability` の分離・`Fail<E>` 統合エラー処理・色なし非同期

- **`trait` / `impl`（データ型インターフェース）**:
  - `self` 第 1 引数メソッド、既定実装、親トレイト制約（`trait Ord: Eq`）、条件付き実装（`impl<A: Eq> Eq for Vec<A>`）、ジェネリック型境界（`<T: Eq + Ord>`）を提供する。`with` 節や `with ... in` ハンドラには使用できない。
- **`capability` と `with ... in { ... }`（代数的効果）**:
  - `[pub] capability Name[<T...>] { fn op(p: T, ...) [-> Ret] [with ...] ... }` によって `self` を持たない効果操作群を宣言する（`impl` や `<T: Bound>` には使用できない）。
  - 呼び出しは常に `Cap::op(args...)` と書く（組込 `put(v)` / `v.put()` / `println(s)` / `s.println()` のみプレリュード糖衣として `Console::println` に降下する）。
  - 関数は `fn f() -> int with Logger, Fail<String>`（要求多相は `<R: Capability>`）で要求を宣言する。非公開関数は `with` 省略時に自動推論され、`pub fn` / `pub trait` / `pub capability` は `with`（要求なしは `with {}`）の明示を必須とする。
  - ハンドラ提供は `with Cap1 { op1(a) -> expr, op2(b) -> { ... } }, Cap2 { op() -> val } in { body }` と書き、全操作の網羅が静的に検査される。操作アーム内の `exit expr` は `with ... in` 式全体から値 `expr` で即座に脱出する。
- **`Result` / `Option` と `Fail<E>` の統合（`?` / `? { ... }` / `try { ... }`）**:
  - `res?` は `Ok(v)` を取り出し、`Err(e)` のとき `Fail<E>::fail(e)` を送出する。`res ? { e -> mapped }` はエラー値を変換して送出する。
  - `opt?` は `Some(v)` を取り出し、`None` のとき `Fail<unit>::fail(())` を送出する。`opt ? { -> mapped }` は `None` を任意のエラー値に変換して `Fail<E>::fail(mapped)` を送出する。
  - `?` がレキシカルな `return` ではなく `Fail<E>` ケイパビリティで動作するため、`xs.map({ s -> s.parse_int()? })` のように `<R: Capability>` を持つ高階関数のクロージャを自然に貫通する。
  - 戻り値型が `Result<T, E>` の関数・メソッド・ラムダは `Fail<E>` を自動捕捉して `Err(e)` に包み、`Option<T>` の場合は `Fail<unit>` を自動捕捉して `None` に包む。`try { body }` はブロック内の `Fail<E>` を捕捉して `Result<BodyTy, E>` を返す。`main` / `test` で未捕捉の `Fail<E>` はルートハンドラでエラー文字列として実行時停止する。
- **色なし非同期（Colorless Async）と `extern`**:
  - `Async::sleep_ms(ms)`、`Async::yield_now()`、`all(jobs)`、`std::join(left, right)`、および `with Async` を持つ `extern '<module>' { ... }` を `async` / `.await` なしで合成できる。JS 出力では到達経路のみが自動で `async`/`await` 化され、純粋同期関数は通常の `function` のまま出力される。

## 6. モジュール・衛生構文拡張マクロ（`syntax` / `macro`）

- `use foo::bar`、`use foo::bar -> { A, B }`、`use foo::bar -> *`。`pub` 宣言のみ他モジュールから参照可能。
- `syntax Name = Pattern` および `macro Name(Pattern) [-> Expr | Stmt | Decl] { quote { ... } | .do() }` により、フロントエンドで衛生的に構文拡張を展開する。

## 7. 標準ライブラリ・組込テスト・CLI

- **`std`**: `Option<A>`, `Result<A, E>`, `Pair<A, B>`, `Eq`, `Ord`, `Display`, `Option::unwrap`, `Result::unwrap`, `unwrap_or`, `Ref::update`, `parse_int`, `max`, `min`, `contains`, `assert`, `assert_eq`, `map`, `filter`, `fold`, `find`, `some`, `every`, `range`, `sum`, `concat`, `reverse`, `get`, `first`, `last`, `trim`, `join`。
- **`std::math`**: `sqrt(x: float) -> float`, `floor(x: float) -> int`。
- **`std::env` / `std::fs`**:
  - `pub capability Env { fn args() -> Vec<String> with {} }`
  - `pub capability Fs { fn read_text(path: String) -> Result<String, String> with {}; fn write_text(path: String, text: String) -> Result<unit, String> with {}; fn write_bytes(path: String, bytes: Vec<int>) -> Result<unit, String> with {} }`
- **`std::build`**:
  - `Byte`, `pub capability Build { fn compile(path: String, target: String) -> Vec<Byte> with {}; fn compile_wasm(path: String, exports: Vec<String>) -> Pair<Vec<Byte>, String> with {}; fn write_executable(path: String, bytes: Vec<int>) with {} }`
- **CLI**: `hibana <file.hb> [args...]`, `hibana check <files...>`, `hibana build <file.hb> [-t <js|wasm|native|linux-x64|windows-x64>] [--exports <fns>] [-o <out|->]`, `hibana test <files...>`, `hibana fmt <files...>`, `hibana instruction [topic...]`.
