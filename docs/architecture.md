# hibana v0.4 アーキテクチャ設計

本書は `hibana v0.4` の一方通行コンパイルパイプライン、フロントエンド衛生マクロ展開、純 Rust 無限精度整数・有理数制約ソルバ＆128-bit Early Cutoff 証明キャッシュ（外部 C/C++・サードパーティクレート依存ゼロ）、単相化 `EffectOpId` 効果ディスパッチ、Tail-Claim 永続 `Vec` 償却 $O(1)$ 追記、`Typed Core IR` 上の 1-Walk Quick 最適化パスと IR 自己検算器、物理表現（`PhysicalRep`）アンボクシング、4 バックエンド（`hibana-eval` / `hibana-js` 色なし非同期 / `hibana-wasm` 純 Rust WASM＆JS・TS 境界 / `hibana-native` Linear Scan＋Rideau & Leroy 自己検算器＋外部リンカ不要の Linux 静的 ELF64 & Windows PE32+ `.exe` 直接クロス出力）、および `hibana build` / `std::build` の設計と不変条件を定める。

## 1. 完全一方通行パイプラインと物理分離

`hibana v0.2` は AST のミュータブル書き換えを禁止し、Cargo Workspace のクレート依存グラフによって各段階を物理的に分離する。すべてのクレートは**外部サードパーティ依存ゼロ（100% `std` 純 Rust、`Cargo.lock` はワークスペース内 10 クレートのみ）**で構成され、全ソースファイルは責務別サブモジュール（各ファイル 900 行未満）に分割されている。

```text
Source (.hb)
  │
  ▼  hibana-syntax   （字句解析・2パス衛生 syntax/macro 展開・構文解析・hibana fmt -> 不変の Surface AST）
Surface AST
  │
  ▼  hibana-hir      （マルチモジュール use 解決・std/math/build/fs・extern 宣言・SyntaxContext 衛生スコープ・for/test 脱糖 -> HIR）
HIR
  │
  ▼  hibana-check    （型推論・純Rust区間/LIA/有理数証明 + 128bit Early Cutoff キャッシュ・Ref<T> 不変性・単相化・with/Async 解決）
Typed Core IR        （hibana-core: 1-Walk Quick Optimizer + IR Self-Validator を備えた唯一の意味論の正本）
  │
  ├──▶ hibana-eval   （Core IR 直接評価器: main 実行・HostExterns / Build・Fs ホスト提供＆モック評価・hibana test）
  ├──▶ hibana-js     （Core IR -> JavaScript ESM 生成器: 最小不動点 async/await 自動挿入 & Number/TypedArray アンボクシング）
  ├──▶ hibana-wasm   （Core IR -> 純 Rust WebAssembly バイナリ直接出力 + ABI JSON / .mjs グルー / .d.mts 境界生成）
  └──▶ hibana-native （Core IR -> LIR -> Linear Scan RegAlloc + 自己検算器 -> リンカ不要 Linux ELF64 / Windows PE32+ .exe 直接出力）
```

### クレート境界の不変条件

- 全 4 バックエンド（`hibana-eval`、`hibana-js`、`hibana-wasm`、`hibana-native`）は `hibana-core` と `hibana-span` のみに依存する。`hibana-syntax`、`hibana-hir`、`hibana-check` への依存は Cargo レベルで存在せず、`cranelift-*`・`wasm-encoder`・`object`・`libz3` を含む一切の外部クレート／外部 C/C++ ライブラリ依存も存在しない。
- 型推論、細分化型の証明、区間幅の決定、`with` 操作および `Async` ケイパビリティの解決はすべて `hibana-check` で完了し、`hibana-core::Program` に確定値として書き出される。バックエンドは型推論も名前解決も行わない。

## 2. 数値プリミティブ分離と「純 Rust 無限精度ソルバ × 物理表現アンボクシング」

### 2.1 `int` と `float` の分離

- `int` と `float`（IEEE 754 倍精度浮動小数点 `f64`）は互いに部分型関係を持たない独立したプリミティブ型とする（v0.1 の `int <: number` 53bit 制限は廃止）。
- `float` 演算の結果が非有限（`NaN` / `±Infinity`）になった場合、または `0.0` で除算・剰余した場合は実行時エラーで停止する。

### 2.2 純 Rust 無限精度制約ソルバ（`hibana-check::solver`）

Phase 4 において外部 C++ 依存であった `libz3` を完全撤去し、細分化型検証・配列境界証明・1パス区間導出に特化した純 Rust 制約ソルバを実装している。演算は `i128` 無限精度飽和境界（`i64` の加減乗で溢れない数学的整数意味論）上で健全（偽陽性ゼロ）に動作する。

1. **1パス不動点区間伝播と標準形線形項相殺（`solver/interval.rs`）**:
   - 仮定集合から各記号変数の上下限 `[lo, hi]` を単調不動点反復で絞り込み、式の厳密区間を **1 回のパス**で算出する。
   - 線形正規化（`(x - lo) + (hi - x)` → `hi - lo` 等）および 4 端点乗算区間（`Small * Small`、`Pos * Pos -> [1, ∞)` 等）を備え、複数回のソルバ問い合わせなしに `IntRep`（`UInt8` / `Int32` / `Int53` / `Int64`）と `OverflowMode` を同時に決定する。
2. **差分論理グラフと GCD 切り詰め整数 Fourier-Motzkin（`solver/lia.rs`, `solver/fm.rs`）**:
   - `Len(v)`（`Vec` / `String` / `Set` / `Map`）・`Field(s, f)`・`VariantTag(e)` に対する関数同値閉包と `len(v) >= 0` 公理、および `stmt_loop.rs` による `while` / `for` 帰納的 `Vec` 長さ不変条件推論を導入する。静的に `0 <= i < len(v)` が証明された `VecGet` / `VecSet` には Core IR で `proven_in_bounds: true` を付与し、`hibana-wasm` と `hibana-native` で実行時境界検査分岐を除去する。
   - 2 変数差分制約 `x - y <= c` の負閉路検出に加え、一般線形整数不等式 `∑ a_i x_i <= b` に対して係数 GCD 切り詰め（`2x == 1` のような偶奇矛盾の即座検出）、単位係数等式代入、`!=` 選言分岐（`a < b ∨ a > b`）、および小定義域変数の整数分枝限定を実行する。
3. **厳密有理数 Fourier-Motzkin（`solver/real.rs`）**:
   - `float` の細分化型（`0.0 < x && x < 1.0`、`d != 0.0` 等）に対し、`i128` 既約分数上の厳密・非厳密線形不等式消去によって実数領域の充足不能性を判定する。

### 2.3 物理表現 `PhysicalRep` と `IntRep`

型検査と区間証明の結果から、Core IR のすべての式・局所変数・配列要素は確定した `PhysicalRep` を持つ。

| `PhysicalRep` | 区間条件 / 意味 | Eval 表現 | JS 出力表現 | Native/WASM 予定 |
|---|---|---|---|---|
| `Unit` | 値なし `unit` | `Value::Unit` | `undefined` | 即値 / void |
| `Bool` | 真偽値 `bool` | `Value::Bool(bool)` | `boolean` | `i32` / 1 byte |
| `Int(UInt8)` | `0 <= x <= 255` | `Value::Int(i64)` | `Number`（配列は `Uint8Array`） | `u8` 即値・1 byte 配列 |
| `Int(Int32)` | `-2^31 <= x <= 2^31 - 1` | `Value::Int(i64)` | `Number`（配列は `Int32Array`） | `i32` 即値・4 byte 配列 |
| `Int(Int53)` | `-(2^53 - 1) <= x <= 2^53 - 1` (`SafeInt`) | `Value::Int(i64)` | `Number`（配列は `Array`） | `i64` 即値 |
| `Int(Int64)` | 一般の `int`（`-2^63 <= x <= 2^63 - 1`） | `Value::Int(i64)` | `BigInt`（リテラル `123n`） | `i64` レジスタ即値 |
| `Float64` | 有限 `float` (`f64`) | `Value::Float(f64)` | `Number` | `f64` レジスタ即値 |
| `Str` | UTF-8 文字列 `String` | `Value::Str(Rc<str>)` | `string` | ポインタ + 長さ |
| `Ref(Box<PhysicalRep>)` | 不変型パラメータ可変参照 `Ref<T>` | `Value::Ref(Rc<RefCell<Value>>)` | `{ $ref: val }` | ヒープセル参照 |
| `Vec(Box<PhysicalRep>)` | 値意味論の不変配列 `Vec<T>` | `Value::Vec(...)` | `Uint8Array` / `Int32Array` / `Array` | 連続バッファ |
| `Struct(StructId)` | 構造体 | `Value::Struct(...)` | `[f0, f1, ...]` | 構造体レイアウト |
| `Enum(EnumId)` | 単相化済み代数的データ型 `enum` | `Value::Enum(...)` | `{ $t: tag, f: [...] }` | タグ付き直和レイアウト |
| `Fn { params, ret, takes_ctx }` | 関数・クロージャ | `Value::Closure(...)` | `[async] (args..., $ctx) => ...` | 関数ポインタ + 環境 |
| `Never` | 戻らない計算 | 制御フロー脱出 | 例外 / `return` / `break` | trap / branch |

### 2.4 `OverflowMode` による数学的整数証明と 64bit 物理表現の健全性保証

無限精度の整数上で成り立つ性質（例: `x > 0 && y > 0 ==> x + y > 1`）を 64bit 整数表現の上でも 100% 健全に保つため、すべての整数算術・単項符号反転・整数表現変換は `OverflowMode` を持つ。

- `OverflowMode::ProvenInBounds`:
  - ソルバの区間導出・線形証明により、演算結果が対象 `IntRep`（最大でも `i64::MIN..=i64::MAX`）に収まることが静的に証明された場合に付与する。
  - JS バックエンドでは `Int53` 以下なら生の `a + b` / `Math.trunc(a / b)`、`Int64` なら範囲検査なしの `a + b`（`BigInt` 演算）を出力する。
- `OverflowMode::Checked64`:
  - 静的に境界内と証明されていない演算に付与する。
  - Eval では `i64::checked_*` を実行し、溢れた場合は実行時エラー `オーバーフロー` で即座に停止する。
  - JS バックエンドでは `BigInt` 演算結果に対して `$chk64(x)` を適用し、任意精度 `BigInt` が 64bit を超えて走り続けることを防ぎ、Eval / Node.js 間で同一の停止挙動を保証する。

## 3. `Typed Core IR` 全ノード定義（`hibana-core`）

### 3.1 トップレベル構造とジェネリクス単相化

`hibana-check` はすべてのジェネリック型・ジェネリック関数・トレイト実装を具体型と具体物理表現 `PhysicalRep` ごとに**単相化（Monomorphization）**してから `hibana-core::Program` に出力する。

- `Program { structs: Vec<StructDef>, enums: Vec<EnumDef>, externs: Vec<ExternFnDef>, functions: Vec<Function>, tests: Vec<(String, FnId)>, entry: Option<FnId>, entry_provides_console: bool }`
- `ExternFnDef { id: ExternFnId, module: String, name: String, params: Vec<PhysicalRep>, ret: PhysicalRep, is_async: bool }`
- `StructDef { id: StructId, name: String, is_tuple: bool, fields: Vec<(String, PhysicalRep)> }`
- `EnumDef { id: EnumId, name: String, variants: Vec<EnumVariantDef> }`
- `Function { id: FnId, name: String, params: Vec<Param>, ret: PhysicalRep, takes_ctx: bool, body: Block, span: Span }`

### 3.2 ブロック・文・式ノード

- **定数・変数・演算**: `Lit`, `Local`, `IntCast`, `IntNeg`, `FloatNeg`, `Not`, `IntBin`, `FloatBin`, `IntPow`, `FloatPow`, `IntCmp`, `FloatCmp`, `BoolEq`, `StrCmp`, `DeepEq`, `And`, `Or`
- **文字列・数学・参照・データ構造**: `StrConcat`, `ToString`, `StrSplit`, `StrSlice`, `StrStartsWith`, `StrEndsWith`, `StrContains`, `StrIndexOf`, `StrChars`, `StrCode`, `StrCharFromCode`, `StrParseInt`, `StrParseFloat`, `StrToUtf8Bytes`, `StrFromUtf8Bytes`, `IntToFloat`, `FloatAbs`, `FloatSqrt`, `FloatFloor`, `FloatCeil`, `FloatRound`, `RefNew`, `RefGet`, `RefSet`, `VecLit`, `VecLen`, `StrLen`, `VecGet`, `VecPush`（4 バックエンドすべてで `[claimed_len]` Tail-Claim により永続値意味論を維持した償却 $O(1)$ 追記）, `VecSet`, `StructLit`, `FieldGet`, `EnumLit`, `SwitchTag`
- **制御・関数・単相化効果ディスパッチ・色なし非同期・FFI**:
  - `If`, `Block`, `CallDirect`, `Closure`, `CallIndirect`
  - `Perform { op, args }`, `Handle { handler_id, arms, body }`, `Exit { handler_id, value }`, `Panic(msg)`（`EffectOpId` は細分化述語を剥がした正規化構造型引数を含めて単相化され、`Fail<int>::fail` と `Fail<String>::fail` 等の異種ハンドラ混線を構造的に排除する）
  - `CallExtern { extern_id, args }`: 外部ホスト関数（同期または Promise 非同期）の呼び出し。細分化された戻り値型を持つ `extern` 宣言は、`hibana-check` が境界での細分化述語チェックと狭小 `PhysicalRep` キャストへ自動展開する。
  - `AsyncSleep(ms)`: ミリ秒待機（JS: `await $sleepMs(ms)`、Eval: 非負検証の決定的即時完了）
  - `AsyncYield`: イベントループへの協調的譲歩（JS: `await Promise.resolve()`）
  - `ParallelAll { jobs, elem_rep }`: 動的スコープの効果文脈 `$ctx` を各タスクへ複製して並行実行（JS: `await Promise.all(jobs.map($f => $f($ctx)))`、アンボクシング要素型は `Uint8Array` / `Int32Array` へ再格納）
  - `ParallelJoin { left, right, combine }`: 2 タスクの並行実行と結合（`std::join` の Core IR 表現）

## 4. `with` ケイパビリティと「色なし非同期（Colorless Async）」変換規約

### 4.1 関数の色（`async`/`.await` 構文）の排除と `Async` ケイパビリティ

- Surface 言語には `async fn` キーワードも `.await` 演算子も `Promise<T>` ラッパー型も存在しない。すべての関数は値 `T` を直接受け取り値 `T` を直接返すため、`map` / `filter` / `fold`、`?` 演算子、`match`、`with` ハンドラを同期・非同期の区別なくそのまま合成できる。
- 非同期性は組込ケイパビリティ `Async`（`Console` と並ぶホスト提供ルートケイパビリティ）として型検査・効果推論される。
  - `pub fn` は非同期操作を行う場合に `with Async`（または `with Console, Async`）を明示し、純粋関数 `with {}` が非同期操作を呼ぶとコンパイルエラーになる。
  - 非公開 `fn` や無名関数は `with` 省略時に呼び出し先から `Async` を自動推論し、高階関数は効果多相 `<R: Effect>` によって同期コールバックでも非同期コールバックでも単一定義のまま受け入れる。
  - `main` および `test` ブロックにはホスト環境から基底 `Console` と `Async` のみが提供される。

### 4.2 `hibana-js` の最小不動点 `AsyncPlan` とゼロオーバーヘッド同期維持

`hibana-js/src/async_plan.rs` は `Typed Core IR` 上で `(async_fns, async_ops, async_clos_with_ctx, async_clos_no_ctx)` の 4 成分同時最小不動点解析を実行する。

1. **非同期プリミティブの起点**: `AsyncSleep`、`AsyncYield`、`is_async == true` の `CallExtern`、および非同期クロージャを実行する `ParallelAll` / `ParallelJoin`。
2. **伝播規則**:
   - 本体（内側のクロージャ定義やハンドラアーム本体を除く直接実行フレーム）が `await` を含む `Function` を `async_fns` に追加する。
   - 本体が `await` を含む `HandlerArm` の操作識別子 `EffectOpId` を `async_ops` に追加し、その操作に対する `Perform` を `await $cperform(...)` に昇格させる。これにより、`trait Fetch { fn get(url: String) -> String }` のような通常のケイパビリティに対しても、同期モックハンドラと本物の非同期 I/O ハンドラを呼び出し側コード無変更で差し替えられる。
   - 本体が `await` を含む `Closure` が存在する場合のみ、対応する `CallIndirect` に `await` を付与する。
3. **ゼロオーバーヘッド保証**:
   - `async_fns` に含まれない純粋な同期関数（例: 数値計算 `fast_dot` や純粋ヘルパ）は、同じプログラム内に非同期ワークフローが共存していても通常の同期 JS `function $fnN(...)` として出力され、`Promise` アロケーションやマイクロタスク遅延を一切発生させない。
   - `extern '<module>'` で参照される外部 ESM モジュールは起動ブートストラップで `$ext_modK = await import("<module>")` により一括事前ロードされるため、`with {}` の同期 `extern` 関数も通常の同期 JS `function` から `Promise` なしで直接呼び出せる。
   - `all([...])` / `join(...)` は起動時点の動的効果文脈 `$ctx`（不変連結リスト）を各並行タスクの引数として渡すため、並行に走る各タスクがそれぞれ独自の `with` ハンドラを積んでも互いに混線しない（レキシカル動的ハンドラ隔離）。

## 5. Rattle 流「コンパイル爆速 × 実行高速 × 検証可能性」バックエンド群（Phase 5）

### 5.1 1-Walk Quick Optimizer と Core IR 自己検算器（`hibana-core`）および証明キャッシュ（`hibana-check`）

- **1-Walk Fuel-Bounded Quick Optimizer（`hibana-core::opt`）**: Rattle の `passes/quick-specialize` 設計を取り入れ、関数ごとの燃料（Fuel）上限付きの 1 回木ウォークで、非再帰・純粋小関数のインライン展開、定数伝播・畳み込み、到達不能な `if` / `SwitchTag` 分岐の除去、および自明な `IntCast` 消去を同時に実行する。
- **Core IR 自己検算器（`hibana-core::validate`）**: 最適化前後の双方で `LocalId` スコープ・可変性、関数・構造体・列挙型・extern ID 参照整合、および `PhysicalRep` の型整合を全走査検算する。
- **128-bit Early Cutoff 証明キャッシュ（`hibana-check::cache`）**: 仮定集合とゴール論理式を出現順変数リナンバリングで α 正規化し、128-bit（SplitMix64 + FNV-1a）フィンガープリントでソルバ証明結果をメモ化する。

### 5.2 純 Rust WebAssembly バックエンド（`hibana-wasm`）

- LEB128 および全 WASM セクションを純 Rust で直接バイナリ出力し、`PhysicalRep` を WASM プリミティブ（`UInt8`/`Int32`/`Bool`/ヒープポインタ → `i32`、`Int53`/`Int64` → `i64`、`Float64` → `f64`）へ直接アンボクシングする（`Vec<Byte>` は 1 バイトストライド連続配置）。
- 8 バイト境界バンプアロケータ（不足時 `memory.grow`）と WASM グローバル変数ベースの `with` / `exit` 非局所脱出を備え、`main` 実行モードとライブラリ公開モード（ABI JSON・JS `.mjs` 接続グルー・TypeScript `.d.mts` 型定義・入力細分化型の境界拒否と `refine<T>` 誘導診断）の双方を提供する。

### 5.3 Linear Scan レジスタ割り当て＋自己検算器付き x86-64 ネイティブバックエンド（`hibana-native`）

1. **仮想レジスタ LIR とアンボクシング ALU**:
   - `OverflowMode::ProvenInBounds` は単一の `add` / `sub` / `imul` / `neg` 機械語命令へ直結し、`Checked64` は CPU のオーバーフローフラグ分岐 `jo`（および `i64::MIN / -1` の `#DE` 回避ガード）でオーバーフロートラップへ飛ばす。
   - ゼロ `libc` で UTF-8 文字列操作、CoW `Vec`、Burger & Dybvig 多倍長（40-limb base-$10^9$）最短 `f64` 10 進文字列変換、`show_any` / `deep_eq_any` をすべて LIR ランタイムとして内蔵する。
2. **Poletto & Sarkar 1-Pass Linear Scan & Rideau-Leroy 流自己検算器**:
   - CFG 後方データフロー不動点解析で厳密な生存区間（`2*k` use / `2*k + 1` def・破壊点）を算出し、呼び出し跨ぎ区間を Callee-saved レジスタ（Linux SysV の XMM 等、非揮発レジスタが存在しない場合はスピルスロット）へ 1 パスで割り当てる。
   - 機械語出力前に独立検算器（`verify.rs`）が全ユーザ関数・サンク・ランタイム関数について「同時生存区間の物理レジスタ／スピル衝突ゼロ」「関数呼び出し・`idiv`・可変シフト破壊ゼロ」「16 バイトスタック整列」を検算する。
3. **外部リンカ・アセンブラ不要の 2 OS バイナリ直接出力**:
   - `linux-x64`: System V AMD64 ABI、4KiB ページ分離 RX/RW `PT_LOAD` 静的 `ELF64`（`ET_EXEC`, `0x400000`）、Linux syscall（`write=1`, `mmap=9`, `exit_group=231`）直叩き。
   - `windows-x64`: Microsoft x64 ABI（`rcx, rdx, r8, r9` / `xmm0..xmm3` + 32B shadow space + 非揮発 `rdi`/`rsi`/`xmm6..xmm15` 保存復元）、`.text` / `.rdata` / `.idata` / `.data` 4 セクション構成のスタンドアロン `PE32+` `.exe`（`0x140000000`、`KERNEL32.dll` の `GetStdHandle` / `WriteFile` / `VirtualAlloc` / `ExitProcess` IAT 間接呼び出し）を Linux ホストから直接クロス出力する。

## 6. クレート・サブモジュール構成一覧（全 10 クレート）

- **`hibana-span`**: ソース位置 `Span`・正規化パス付き `SourceFile` と 8 バイト `Box<ErrorInner>` 日本語診断 `Error`
- **`hibana-syntax`**: 字句解析（`lexer.rs`）、構文木（`ast.rs`）、`///` / `quote { /// }` docstring 抽出とマクロ展開トレース（`doc.rs`）、再帰下降パーサ（`parser/`）、衛生構文拡張マクロ器（`macro_*.rs`）、フォーマッタ（`fmt.rs`）
- **`hibana-hir`**: HIR 定義（`lib.rs`）、インメモリ `FileOverlays`（`vfs.rs`）、ゼロコード生成 `.sql` ローダ・単一列/複数列 DDL `CHECK` 細分化型変換（`sql/`）、組込 `std` / `std::json` / `std::sql` ローダ（`stdlib*.rs`, `loader*.rs`）、マルチファイル解決・衛生名前解決・脱糖（`lower/`）
- **`hibana-check`**: 純 Rust ソルバ（`solver/`, `smt.rs`）、128-bit 証明キャッシュ（`cache.rs`）、型・単相化・トレイト・効果・構造体横断を含む細分化・パターン網羅性（`ty.rs`, `decl.rs`, `traits.rs`, `effects.rs`, `refine.rs`, `mono.rs`, `stmt.rs`, `expr.rs`, `call.rs`, `builtin*.rs`, `closure.rs`, `pattern*.rs`）、生成物ゼロの `std::json` 細分化検証コーデック＆JSON Schema Draft 2020-12 コンパイル時導出（`json_*.rs`）、形式検証・具体反例生成（`verify/`）、非致命的 IDE/LSP 解析・候補値ドメイン推論（`ide*.rs`）
- **`hibana-core`**: 唯一の意味論の正本 `Program` / `PhysicalRep` / `OverflowMode`、1-Walk Quick Optimizer（`opt.rs`, `opt_cand.rs`, `opt_util.rs`）、IR 自己検算器（`validate.rs`）
- **`hibana-eval`**: Core IR 直接評価器＆ホスト効果ディスパッチ（`lib.rs`, `expr.rs`, `ops.rs`, `value.rs`, `host.rs`）
- **`hibana-js`**: Core IR -> JS ESM コード生成器（`lib.rs`, `async_plan.rs`, `expr.rs`, `runtime.rs`）
- **`hibana-wasm`**: 純 Rust WebAssembly バイナリ生成器＆JS/TS 境界生成（`lib.rs`, `encode.rs`, `layout.rs`, `emit_fn.rs`, `emit_expr.rs`, `emit_ops.rs`, `runtime.rs`, `runtime_str.rs`, `runtime_show.rs`, `glue.rs`）
- **`hibana-native`**: 純 Rust x86-64 ネイティブバックエンド（`lib.rs`, `lir.rs`, `lir_build.rs`, `layout.rs`, `lower.rs`, `lower_expr.rs`, `lower_ops.rs`, `regalloc.rs`, `verify.rs`, `x86.rs`, `emit.rs`, `os_entry.rs`, `runtime.rs`, `runtime_show.rs`, `runtime_num.rs`, `runtime_dtoa.rs`, `elf.rs`, `pe.rs`）
- **`hibana`**: CLI（`run` / `check` / `verify` / `build` / `test` / `fmt` / `lsp`）、ゼロ依存 LSP 3.17 サーバー（`lsp/`）、WASM 境界契約検証（`wasm_boundary.rs`）、`Build` / `Fs` / `Http` / `SqlDb` ホスト実装および Rust 統合 API
