# hibana v0.2 言語仕様書

本書は `hibana v0.2`（Phase 1–5）の言語仕様を定める。`hibana v0.2` は外部サードパーティ依存ゼロの純 Rust 一方通行パイプライン `Source -> Surface AST (衛生マクロ展開) -> HIR -> Check/純Rust制約ソルバ/単相化 -> Typed Core IR (1-Walk Quick 最適化 + IR 自己検算) -> Backends (Eval / JS 色なし非同期 / WASM / Native x86-64 ELF64 & PE32+)` を正本とする静的型付き言語である。

## 1. 字句と基本構文

- **コメント**: 行コメント `// ...` およびネスト可能なブロックコメント `/* ... */`。
- **文区切り**: 改行または `;`。ブロック `{ s1; s2; expr }` の末尾式（`;` なし）がそのブロックの値になる。
- **リテラル**:
  - `unit`: `()`
  - `bool`: `true`, `false`
  - `int`: 64bit 符号付き整数（`-9223372036854775808` 〜 `9223372036854775807`）
  - `float`: IEEE 754 倍精度浮動小数点数（`1.5`, `1e-3` 等。非有限値および `0.0` 除算は実行時エラー）
  - `String`: `'...'` または `"..."`（`\n`, `\r`, `\t`, `\\`, `\'`, `\"`, `\0` エスケープ）、および式埋め込みテンプレート文字列 `` `hello {expr}` ``
  - `Vec<T>`: `[e1, e2, ...]`（値意味論の不変配列）
- **演算子優先順位（強い順）**:
  1. 後置 `.field`, `.0`, `.method(...)`, `[index]`, `(...)`, `?`
  2. 右結合べき乗 `**`（単項 `-` より強く結合するため `-2 ** 2 == -(2 ** 2) == -4`、`2 ** 3 ** 2 == 512`）
  3. 単項 `-`, `!`
  4. `*`, `/`, `%`
  5. `+`, `-`（`String + String` は文字列連結）
  6. `==`, `!=`, `<`, `<=`, `>`, `>=`
  7. 短絡論理積 `&&`（左辺の真偽条件は右辺の細分化型証明の仮定に伝播する）
  8. 短絡論理和 `||`

## 2. 数値型分離・細分化型（純 Rust 静的証明）と物理アンボクシング

- **`int` と `float` の分離**: `int` と `float` は暗黙変換や部分型関係を持たない独立したプリミティブ型である（v0.1 の `number` 型は廃止）。
- **細分化型**: `T[x -> P(x)]`（対象: `int`, `float`, `bool`, `String`, `Vec<T>`）。
  - 例: `type Byte = int[x -> 0 <= x && x <= 255]`、`type NonZero = int[x -> x != 0]`、`type Positive = float[x -> x > 0.0]`、`type NonEmpty<T> = Vec<T>[v -> len(v) > 0]`。
  - 純 Rust の無限精度整数（区間伝播・差分論理・GCD 切り詰め整数 Fourier-Motzkin）および厳密有理数ソルバにより、部分型代入、ゼロ除算不在（`d != 0`）、配列添字境界（`0 <= i && i < len(v)`）を外部 C++ 依存なしで高速にコンパイル時証明する。
  - `if` 条件分岐、`&&` 短絡評価、`while` / `for` ループ条件、および `match` の先行リテラル否定・バリアントフィールド条件がパス依存の事実としてソルバに伝播する。
- **物理表現 `PhysicalRep` と `OverflowMode`**:
  - 1 パス区間導出により整数式・配列要素は `UInt8` (`0..=255`)、`Int32`、`Int53` (`SafeInt`)、`Int64` に分類される。JS 出力では `Int53` 以下を `Number`（配列は `Uint8Array` / `Int32Array` / `Array`）、`Int64` を `BigInt` に、WASM 出力では `i32` / `i64`（`Vec<Byte>` は 1 バイトストライド線形メモリ）、x86-64 Native 出力では汎用レジスタ即値・1 バイト配列へ直接アンボクシングする。
  - 64bit 範囲内と静的に証明された演算は `OverflowMode::ProvenInBounds`（x86-64 では単一の `add`/`sub`/`imul`/`neg` 命令）、未証明の演算は `OverflowMode::Checked64`（x86-64 では `jo` トラップ分岐、溢れた瞬間に実行時エラー `オーバーフロー` で停止）となり、Eval・JS・WASM・Native の全 4 バックエンドで挙動が完全に一致する。
- **実行時細分化検査**: `refine<T>(expr)` は実行時に述語を検査し `Result<T, String>` を返す。

## 3. データ型・ジェネリクス単相化・パターンマッチ

- **構造体 `struct`**: 名前付きフィールド `struct Point<T> { x: T, y: T }` およびタプル構造体（Newtype）`struct UserId(int[x -> x > 0])`。
- **列挙型 `enum`**: `enum Option<A> { None, Some(value: A) }`、`enum Result<A, E> { Ok(value: A), Err(error: E) }`。
- **単相化（Monomorphization）**: すべてのジェネリック型・関数・トレイト実装は `hibana-check` で具体型および具体 `PhysicalRep` ごとに単相化され、実行時ボクシングを行わない。
- **`match` と網羅性検査**: リテラル、変数束縛、ワイルドカード `_`、入れ子の構造体・バリアント分解をサポートし、Maranget 行列アルゴリズムで非網羅パターンをコンパイル時に拒否する。`let Point { x, y } = p` による不可駁分解も利用できる。
- **`?` 演算子**: `Result<T, E>` または `Option<T>` に対して `Err(e)` / `None` を早期リターン伝播する。

## 4. 制御構文・無名関数・可変参照 `Ref<T>`

- **分岐とループ**: `if cond { ... } else { ... }`、`while cond { ... }`、`for i in a..b { ... }`（両端を 1 回評価し `a <= i && i < b` を証明仮定に伝播）、`for x in xs { ... }`（`Vec<T>` の要素細分化型 `T` を維持）、`break`、`continue`、`return`。
- **無名関数**: `fn(x: int) -> int { x + 1 }`。外側のローカル変数はクロージャ生成時点の**値キャプチャ**となる。
- **可変参照 `Ref<T>`**: `new_ref(v)`（別名 `ref(v)`）、`read(r)`、`write(r, v)`、`r1 == r2`（セル同一性比較）。クロージャや `with` ハンドラ間で共有状態を更新できる。細分化型の健全性を保つため、`Ref<T>` は型引数 `T` に関して**厳密に不変（invariant）**であり、`Ref<Pos>` から `Ref<int>` への部分型変換は拒否される。

## 5. トレイト・代数的効果（`with`）と色なし非同期（`Async` / `extern`）

- **`trait` / `impl`**: メソッド（`self` 第 1 引数）、関連関数、既定実装、親トレイト制約（`trait Ord: Eq`）、ジェネリック条件付き実装（`impl<A: Eq> Eq for Vec<A>`）をサポートする。
- **`with` 要求とハンドラ**:
  - 関数は `fn f() -> int with Logger, Fail<String>`（または名前付き `with Logger(log)`、要求多相 `<R: Effect>`）で必要なケイパビリティを宣言する。非公開関数は `with` 省略時に自動推論され、`pub fn` / `pub trait` メソッドは `with`（要求なしは `with {}`）の明示を必須とする。
  - 提供側は `with Logger(handler) { body }` でハンドラ（トレイト実装値、または 1 メソッドトレイトに対する無名関数）を動的スコープに束縛する。無名関数ハンドラ内の `exit expr` は `with` ブロック全体から値 `expr` で即座に脱出する。
  - 標準出力 `put(v)` / `println(s)` は組込ケイパビリティ `Console` の操作 `Console::println` であり、`main` および `test` にはホストから基底 `Console` と `Async` が提供される。
- **色なし非同期（Colorless Async）**:
  - `hibana v0.2` には `async fn`、`.await`、`Promise<T>` 型が存在しない。非同期操作は組込ケイパビリティ `Async` によって追跡され、`map` / `filter` / `fold`、`?`、`match`、および任意の `with` ハンドラ（同期ハンドラでも `sleep_ms` や非同期 `extern` を使う非同期ハンドラでも可）とシームレスに合成できる。
  - 組込並行・非同期プリミティブ:
    - `sleep_ms(ms: int[x -> x >= 0]) -> unit`（`with Async`）: 指定ミリ秒待機する。
    - `yield_now() -> unit`（`with Async`）: イベントループへ制御を 1 回譲る。
    - `all(jobs: Vec<() -> T with R>) -> Vec<T>`: 配列内のサンク群を現在の `with` 動的文脈を保持したまま並行実行（JS では `Promise.all`）し、入力順の結果配列を返す。
    - `join(left: () -> A with R, right: () -> B with R) -> Pair<A, B>`（`std::join`）: 2 つの異なる戻り値型のサンクを並行実行し `Pair { first, second }` で返す。
  - JS コード生成では呼び出しグラフの最小不動点解析により、非同期プリミティブに到達しうる関数・ハンドラ・クロージャのみが自動で `async`/`await` 化され、到達しない純粋な同期関数はゼロオーバーヘッドの通常の `function` のまま出力される。
- **外部ホスト連携 `extern`**:
  - `extern '<module_specifier>' { [pub] fn name(p: T, ...) [-> Ret] [with ...] ... }` により外部 JS モジュール（空文字列 `extern ''` の場合は `globalThis`）の関数を宣言する。
  - `with Async` を持つ `extern` 関数は JS の `Promise`（または即時値）を `await` して受け取り、`with` に `Async` を持たない `extern` 関数は同期呼び出しされる。
  - 戻り値型 `Ret` に細分化型（例: `Byte`）を指定した場合、ホスト境界で型および細分化述語が実行時検査され、違反時は実行時エラーで安全に停止する。Rust 評価器では `HostExterns` によって同一シグネチャのモック関数を注入できる。

## 6. モジュールと可視性

- `use foo::bar`（`bar::name` で修飾参照）、`use foo::bar -> { A, B }`、`use foo::bar -> *`。文字列パスの `use` は禁止。組込の `std` および `std::math` はローカルの同名ファイルより優先される。
- `pub` を付けた宣言のみ他モジュールから参照でき、`pub` 宣言の型シグネチャや `with` 要求に非公開型を含めることはコンパイルエラーとなる。複数モジュールから同名シンボルを未修飾インポートして衝突した場合は曖昧参照エラーとなる。

## 7. 衛生構文拡張マクロ（`syntax` / `macro`）

- **一方通行展開**: マクロ展開は HIR 降下・型検査より前のフロントエンド段階で完結し、パーサと型検査器の循環依存を作らない。
- **パターン構文**: `syntax Name = Pattern` および `macro Name(Pattern) [-> Expr | Stmt | Decl] { Body }`。
  - リテラル `'lit'`、空白なし隣接 `~`、選択 `A | B`、グループ `( P )`、繰り返し `P*` / `P+` / `P?` / `P % sep`、束縛 `x:Category`（`Ident`, `Int`, `Float`, `String`, `Template`, `Expr`, `Block`, `Stmt`, `Type`, `Text`）。
- **`quote { ... }`・雛形マクロ（`.do()`）・衛生性（`SyntaxContext`）**:
  - `$x`、`$x.field`、`${expr}`、`$( ... ) sep? *`、および文字列補間 `'...${expr}...'` をサポートし、マクロ定義時に `syn<Kind>` のフィールドと繰り返し次元を静的に検査する。
  - トークンは `(origin_mod, mark)` を保持し、展開ごとに一意な `mark` を付与することで変数捕捉を防ぎつつ出自モジュールの可視性権限を保護する。

## 8. 標準ライブラリ・組込テスト・CLI ツール

- **`std`**: `Option<A>`, `Result<A, E>`, `Pair<A, B>`, `Eq`, `Ord`, `Display`, `Fail<E>`, `try`, `parse_int`, `Option::unwrap`, `unwrap_or`, `max`, `min`, `contains`, `assert`, `assert_eq`, `map`, `filter`, `fold`, `find`, `some`, `every`, `range`, `sum`, `concat`, `reverse`, `last`, `join`、および組込プリミティブ（`len`, `push`, `set_at`, `split`, `slice`, `starts_with`, `chars`, `code`, `new_ref`, `read`, `write`, `sleep_ms`, `yield_now`, `all`, `refine`, `panic`）。
- **`std::math`**: `sqrt(x: float) -> float`, `floor(x: float) -> int`。
- **`std::env` と `std::fs`（スタンドアロン CLI・ファイル I/O ケイパビリティ）**:
  - `std::env`: `trait Env`、`args() -> Vec<String> with Env(e)`（プログラム名を除いた CLI 引数配列）。
  - `std::fs`: `trait Fs`、`read_text(path: String) -> String with Fs(fs)`（`path == '-'` で標準入力全文読取）、`write_text(path: String, text: String) with Fs(fs)`、`write_bytes(path: String, bytes: Vec<int>) with Fs(fs)`。
  - `Env` および `Fs` は `Eval`・`JS`（Node.js）・`Native`（Linux ELF64 / Windows PE32+）の `main` および `test` で基底提供され、テスト内では `with Env(...)` / `with Fs(...)` でインメモリモックへ差し替えられる（`WASM` ターゲットではサンドボックス保護のため未処理の `Env` / `Fs` を拒否する）。
- **`std::build`（スクリプト駆動ビルドケイパビリティ）**:
  - `std::build`: `Byte`（`int[x -> 0 <= x && x <= 255]`）、`trait Build`、`compile(path: String, target: String) -> Vec<Byte> with Build(b)`（`target`: `'js' | 'wasm' | 'native' | 'linux-x64' | 'windows-x64'`）、`compile_wasm(path: String, exports: Vec<String>) -> Pair<Vec<Byte>, String> with Build(b)`、`write_executable(path: String, bytes: Vec<int>) with Build(b)`。
  - `Build` は `hibana <script.hb>` と `hibana test` 実行時にホストから基底提供され、未処理の `Build` を `main` に残したまま単体 JS / WASM / Native バイナリへビルドすることはコンパイル時に拒否される。
- **WASM ライブラリ境界規約**:
  - 出力戻り値には `unit`, `bool`, `int`（細分化型含む）, `float`, `String`, `Vec<T>`, 名前付き `struct`, およびトップレベル `Result<T, E>` を公開でき、ABI JSON・JS 接続モジュール（`.mjs`）・TypeScript 型定義（`.d.mts`）が同時生成される。
  - 外部ホストからの入力引数（および WASM `extern` 境界）には細分化型を直接指定できず、基底型で受け取って関数内で `refine<T>(値)` または条件分岐により検査する。
- **組込 `test`**: `test 'name' { ... }`、および共通セットアップ付きの階層構造 `describe 'group' { it 'case' { ... } }`。
- **CLI**:
  - `hibana <file.hb> [args...]`: `Core IR` 評価器で `main` を実行する（`Build` / `Fs` / `Env` ホスト提供付き）。
  - `hibana check <files...>`: 実行や成果物書き出しを行わず、構文・衛生マクロ展開・型・細分化型証明・`with` 効果検査・`Core IR` 自己検算のみを高速実行する。
  - `hibana build <file.hb> [--target <js|wasm|native|linux-x64|windows-x64>] [--exports <fn1,fn2>] [-o <out|->]`: 指定ターゲットの成果物（ESM `.mjs`、`.wasm`［`--exports` 指定時は `.mjs`/`.d.mts`/`.abi.json` 同梱］、外部リンカ不要の Linux x86-64 静的 `ELF64` 実行ファイル、または Windows x86-64 スタンドアロン `PE32+` `.exe`）を生成する（`-o -` で標準出力へ書き出す）。
  - `hibana test <files...>`: エントリモジュールの全テストを実行・集計し、失敗時は終了コード `1` を返す。
  - `hibana fmt <files...>`: コメント・JSX 空白・マクロ構文を保持してソースコードを決定論的に整形する（`fmt(fmt(src)) == fmt(src)`）。
  - `hibana instruction [syntax|refine|effects|macros|stdlib|targets|all|--list|--skill-md]`: AI エージェントおよび開発者向けの段階的開示リファレンスを単一バイナリから出力する。
  - `hibana --help` (`-h`) / `hibana --version` (`-V`): 使い方・バージョンを表示する。
