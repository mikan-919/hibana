# hibana v0.4 言語仕様書

本書は `hibana v0.4` の言語仕様を定める。`hibana v0.4` は外部サードパーティ依存ゼロの純 Rust 一方通行パイプライン `Source -> Surface AST (衛生マクロ展開) -> HIR -> Check/純Rust制約ソルバ/単相化 -> Typed Core IR (1-Walk Quick 最適化 + IR 自己検算) -> Backends (Eval / JS 色なし非同期 / WASM / Native x86-64 ELF64 & PE32+)` を正本とする静的型付き言語である。

## 1. 字句と基本構文

- **コメント**: 行コメント `// ...` およびネスト可能なブロックコメント `/* ... */`。
- **文区切り**: 改行または `;`。ブロック `{ s1; s2; expr }` の末尾式（`;` なし）がそのブロックの値になる。
- **リテラル**:
  - `unit`: `()`
  - `bool`: `true`, `false`
  - `int`: 64bit 符号付き整数（`-9223372036854775808` 〜 `9223372036854775807`）
  - `float`: IEEE 754 倍精度浮動小数点数（`1.5`, `1e-3`, `2.5e+4`, `1_000e-2` 等。非有限値および `0.0` 除算は実行時エラー）
  - `String`: シングルクォート `'...'`（`\n`, `\r`, `\t`, `\\`, `\'`, `\0` エスケープ）、および式埋め込みテンプレート文字列 `` `hello {expr}` ``（ダブルクォート `"..."` は廃止）
  - `Vec<T>`: `[e1, e2, ...]`（値意味論の不変配列。Tail-Claim 容量管理により単一進行の `xs = xs.push(x)` は全バックエンドで償却 $O(1)$）
- **代入と複合代入**: `let mut` 局所変数に対して `=` および `+=`, `-=`, `*=`, `/=`, `%=`（`x = x op (expr)` への脱糖、細分化型の無効化・再証明と連動）を使用できる。
- **UFCS（Uniform Function Call Syntax）**:
  - `x.f(a, b)`（および型引数付き `x.f<T>(a)` / `x.f::<T>(a)`）と `f(x, a, b)` は組込関数（`len`, `push`, `set_at`, `split`, `slice`, `starts_with`, `ends_with`, `contains` / `str_contains`, `index_of`, `chars`, `code`, `char_from_code`, `to_utf8_bytes`, `from_utf8_bytes`, `to_float`, `parse_int`, `parse_float`, `abs_float`, `sqrt`, `floor`, `ceil`, `round`, `to_string`, `put`, `println`, `eput`, `eprintln`, `Ref` の `get`/`set`）、型関連関数 `Owner::f(x, ...)`、`trait` メソッド、呼び出し元モジュールで可視な自由関数、および構造体の関数型フィールド `s.cb(a)` にわたって統一的に解決される。
- **演算子優先順位（強い順）**:
  1. 後置 `.field`, `.0`, `.method(...)`, `.method<T>(...)`, `[index]`, `(...)`, `?`, `? { ... }`（`.` と同様に改行先頭の `?` チェーン継続も可）
  2. 右結合べき乗 `**`（単項 `-` より強く結合するため `-2 ** 2 == -(2 ** 2) == -4`、`2 ** 3 ** 2 == 512`）
  3. 単項 `-`, `!`
  4. `*`, `/`, `%`
  5. `+`, `-`（`String + String` は文字列連結）
  6. `==`, `!=`, `<`（ただし空白なし `</` は閉じタグ開始として除外）, `<=`, `>`, `>=`
  7. 短絡論理積 `&&`（左辺の真偽条件は右辺の細分化型証明の仮定に伝播する）
  8. 短絡論理和 `||`

## 2. 数値型分離・細分化型（純 Rust 静的証明）と物理アンボクシング

- **`int` と `float` の分離**: `int` と `float` は暗黙変換や部分型関係を持たない独立したプリミティブ型である。
- **細分化型**: `T[x -> P(x)]`（対象: `int`, `float`, `bool`, `String`, `Vec<T>`, `Set<K>`, `Map<K, V>`, `struct`, `enum`）。述語内では `len(xs)` / `xs.len()`、構造体・列挙型フィールド参照、およびバリアント判定 `e.tag()` / `e.is('Variant')`（`is_some` / `is_none` / `is_ok` / `is_err` / `is_empty` を含む）が使用でき、`while` / `for` ループの単調添字・帰納的 `Vec` 長さ不変条件も自動推論される。
  - 例: `type Byte = int[x -> 0 <= x && x <= 255]`、`type NonZero = int[x -> x != 0]`、`type Positive = float[x -> x > 0.0]`、`type NonEmpty<T> = Vec<T>[v -> v.len() > 0]`、`type ValidRange = Range[r -> r.lo <= r.hi]`。
  - 純 Rust の無限精度整数（区間伝播・差分論理・GCD 切り詰め整数 Fourier-Motzkin）および厳密有理数ソルバにより、部分型代入、ゼロ除算不在（`d != 0`）、配列添字境界（`0 <= i && i < v.len()`）をコンパイル時証明する。
- **物理表現 `PhysicalRep` と `OverflowMode`**:
  - 1 パス区間導出により整数式・配列要素は `UInt8` (`0..=255`)、`Int32`、`Int53` (`SafeInt`)、`Int64` に分類され、JS (`Number`/`Uint8Array`/`Int32Array`/`BigInt`)・WASM (`i32`/`i64`/1B ストライド)・x86-64 Native (レジスタ即値/1B 配列) へ直接アンボクシングされる。
  - 64bit 範囲内と静的に証明された演算は `OverflowMode::ProvenInBounds`、未証明の演算は `OverflowMode::Checked64`（溢れた瞬間に `オーバーフロー` で停止）となり、全 4 バックエンドで挙動が一致する。
- **実行時細分化検査**: `refine<T>(expr)` は実行時に述語を検査し `Result<T, String>` を返す。

## 3. データ型・ジェネリクス単相化・パターンマッチ

- **構造体 `struct`**: 名前付きフィールド `struct Point<T> { x: T, y: T }` およびタプル構造体 `struct UserId(int[x -> x > 0])`。
- **列挙型 `enum`**: ユニット・タプルバリアント（`Some(value: A)`）に加え、名前付きレコードバリアント `Variant { field: T, ... }`（構築 `E::Variant { field: v }`・パターン `Variant { field, .. }`）および `e.tag()` / `e.is('Variant')` をサポートする。対象フィールドを持たない全バリアントが静的証明により到達不能（UNSAT）である場合、フロー細分化された列挙型値から `e.field` を直接投影でき、`match` 網羅性検査および `std::json::schema<T>()` でも到達不能バリアントが静的に枝刈りされる。
- **自己再帰・相互再帰データ型**: `struct` / `enum` は直接再帰（`enum List<T> { Nil, Cons(T, List<T>) }`）および `Vec` / `Map` 経由・相互再帰（`enum VNode { Elem(String, Vec<Attr>, Vec<VNode>), Frag(Vec<VNode>), Text(String) }`, `struct Forest` / `enum RoseTree`）をサポートし、`==` / `!=` 構造等価比較・`to_string()` / `put()`・パターンマッチが全 4 バックエンドで一致する。
- **単相化（Monomorphization）**: すべてのジェネリック型・関数・トレイト実装は具体型および具体 `PhysicalRep` ごとに単相化される。
- **`match` と網羅性検査**: リテラル、変数束縛、ワイルドカード `_`、入れ子の構造体・バリアント分解をサポートし、非網羅パターンをコンパイル時に拒否する。

## 4. 制御構文・ブレースラムダ・可変参照 `Ref<T>`

- **分岐とループ**: `if cond { ... } else { ... }`、`while cond { ... }`、`for i in a..b { ... }`、`for x in xs { ... }`、`break`、`continue`、`return`。
- **ブレースラムダ**: `{ x -> x + 1 }`、`{ a: int, b: int -> a + b }`、0 引数 `{ -> expr }`（式の `fn(...)` は廃止）。ローカル変数に束縛した引数型省略ラムダ（`let f = { s -> ... }; xs.map(f)`）は同一ブロック内の利用箇所の期待型から推論される。外側のローカル変数はクロージャ生成時点の**不変値キャプチャ**であり、外側の `let mut` 変数に対するクロージャ内からの再代入はコンパイル時に拒否される。
- **可変参照 `Ref<T>`**: `Ref::new(v)`、`r.get()`（または `Ref::get(r)`）、`r.set(v)`（または `Ref::set(r, v)`）、`r.update({ x -> ... })`、`r1 == r2`（セル同一性比較）。細分化型の健全性を保つため、`Ref<T>` は型引数 `T` に関して**厳密に不変（invariant）**である。

## 5. `trait` と `capability` の分離・`Fail<E>` 統合エラー処理・色なし非同期

- **`trait` / `impl`（データ型インターフェース）**:
  - `self` 第 1 引数メソッド、既定実装、親トレイト制約（`trait Ord: Eq`）、条件付き実装（`impl<A: Eq> Eq for Vec<A>`）、ジェネリック型境界（`<T: Eq + Ord>`）を提供する。`with` 節や `with ... in` ハンドラには使用できない。
- **`capability` と `with ... in { ... }`（代数的効果）**:
  - `[pub] capability Name[<T...>] { fn op(p: T, ...) [-> Ret] [with ...] ... }` によって `self` を持たない効果操作群を宣言する（`impl` や `<T: Bound>` には使用できない）。ジェネリック `capability`（`Fail<E>` や `Ask<T>` 等）の実行時ディスパッチ識別子 `EffectOpId` は細分化述語を除いた具体構造型ごとに単相化分離され（例: `Fail<int>::fail` と `Fail<String>::fail`）、異種型引数ハンドラ間の誤捕捉は発生しない。
  - 呼び出しは `Cap::op(args...)`（複数具体型が同時にスコープにある場合は `Cap::op<T>(args...)` または期待型で一意解決）と書く（組込 `put`/`println` は `Console::println`、`eput`/`eprintln` は `Stderr::eprintln` に降下する）。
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
- 宣言直前の `///` ドキュメントコメントに加え、`macro` の各分岐内の `quote { /// ... }`（`${...}` コンパイル時文字列補間に対応）に展開分岐ごとの説明を記述でき、`hibana lsp` のホバーで実際に選択された分岐の説明を自動結合して表示する。
- 組込構文カテゴリ: `Ident`, `Int`, `Float`, `String`, `Template`, `Atom`（二項演算子を後続から消費しない一次・後置式および式マクロ呼び出し）, `Expr`, `Block`, `Stmt`, `Type`, `Text`。`Atom` と `</` 閉じタグ先読みにより、`<tag attr='...' dyn={expr}><h1>{expr}</h1><input ... /></tag>` およびフラグメント `<>...</>` 等のネスト DSL を `[]` やカンマなしで定義・整形できる。

## 7. 標準ライブラリ・組込テスト・CLI

- **`std` / `std::collections`**: `Option<A>` (`is_some`, `is_none`, `unwrap`, `unwrap_or`), `Result<A, E>` (`is_ok`, `is_err`, `unwrap`, `unwrap_or`), `Pair<A, B>`, `Map<K, V>` (`empty`, `len`, `is_empty`, `get`, `contains_key`, `insert`, `remove`, `keys`, `values`, `entries`, `from_entries`), `Set<K>` (`empty`, `len`, `is_empty`, `contains`, `insert`, `remove`, `values`, `to_vec`, `from_vec`), `Eq`, `Ord` (`int`, `float`, `String`, `bool`), `Display`, `Ref::update`, `to_float`, `parse_int`, `parse_float`, `abs`, `char_from_code`, `ends_with`, `str_contains`, `index_of`, `replace`, `join_str`, `to_utf8_bytes`, `from_utf8_bytes`, `max`, `min`, `contains`, `assert`, `assert_eq`, `map`, `filter`, `fold`, `find`, `some`, `every`, `range`, `sum`, `concat`, `reverse`, `get`, `first`, `last`, `trim`, `join`。
- **`std::math`**: `abs_float(x: float) -> float`, `sqrt(x: float) -> float`, `floor(x: float) -> int`, `ceil(x: float) -> int`, `round(x: float) -> int`。
- **`std::json`**: `JsonValue` (`Null`, `Bool`, `Int`, `Float`, `Str`, `Arr`, `Obj`, `get`), `parse(raw: String) -> Result<JsonValue, String>`, `stringify(jv: JsonValue) -> String`, `quote_str(s: String) -> String`, `to_value<T>(val: T) -> JsonValue`, `from_value<T>(jv: JsonValue) -> Result<T, String>`, `encode<T>(val: T) -> String`（証明済み細分化述語のゼロコスト消去）, `decode<T>(raw: String) -> Result<T, String>`（構造体横断細分化型および `.sql` 単一列・複数列 `CHECK` 由来を含む全細分化条件のパス付き実行時検証＋狭小 `PhysicalRep` 直接アンボクシング、および `verify` での往復保存・不変条件証明対応）, `schema<T>() -> JsonValue` / `schema_str<T>() -> String`（型構造・数値区間・文字列/配列長・有限リテラル `enum`/`const`・再帰 `$defs`/`$ref`・構造体横断 `x-hibana-refinement` を反映した JSON Schema Draft 2020-12 のコンパイル時自動導出）。
- **`std::env` / `std::fs`**:
  - `pub capability Env { fn args() -> Vec<String> with {}; fn var(name: String) -> Option<String> with {}; fn exit(code: int) -> never with {} }`
  - `pub capability Fs { fn exists(path: String) -> bool with {}; fn read_text(path: String) -> Result<String, String> with {}; fn read_bytes(path: String) -> Result<Vec<Byte>, String> with {}; fn write_text(path: String, text: String) -> Result<unit, String> with {}; fn write_bytes(path: String, bytes: Vec<int>) -> Result<unit, String> with {} }`
- **`std::build`**:
  - `Byte`, `pub capability Build { fn compile(path: String, target: String) -> Vec<Byte> with {}; fn compile_wasm(path: String, exports: Vec<String>) -> Pair<Vec<Byte>, String> with {}; fn write_executable(path: String, bytes: Vec<int>) with {} }`
- **CLI**: `hibana <file.hb> [args...]`, `hibana check <files...>`, `hibana verify <paths...> [--strict]`, `hibana build <file.hb> [-t <js|wasm|native|linux-x64|windows-x64>] [--exports <fns>] [-o <out|->]`, `hibana test <files...>`, `hibana fmt <files...>`, `hibana lsp`, `hibana instruction [topic...]`.
