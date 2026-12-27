//! `hibana instruction json`（エイリアス: `serde`, `codec`）トピック本文。

pub const TOPIC_JSON: &str = r#"# [json] 生成物ゼロの細分化型検証付き JSON シリアライザ & JSON Schema 導出 (`std::json`)

## 1. 設計原則：マクロ・コード生成ゼロで細分化型・物理アンボクシング・JSON Schema を直結

`std::json` は `*.gen.hb` や外部スキーマ定義を一切使わず、`hibana-check` の単相化パスが対象型 `T` の構造と細分化述語（構造体横断細分化型および `.sql` の単一列・複数列 `CHECK` 由来細分化型を含む）から `Typed Core IR` のエンコーダ・デコーダ・JSON Schema を直接合成します。

- **`json::encode<T>(val: T) -> String`**: 静的に証明済みの細分化述語を実行時コストゼロで消去し、RFC 8259 JSON 文字列へ直列化します。
- **`json::decode<T>(raw: String) -> Result<T, String>`**: RFC 8259 JSON（`\uXXXX` および UTF-16 サロゲートペア対応）を解析し、すべてのフィールド・配列要素・構造体横断不変条件を一括検証した上で、`Byte` (`Uint8Array`) / `Int32` / `SafeInt` 等の狭小 `PhysicalRep` へ直接アンボクシングして返します。違反時は `$.items[1].port: 細分化型の条件を満たしません (値: 70000)` のように JSON パス付きエラーを返します。
- **`json::schema<T>() -> JsonValue` / `json::schema_str<T>() -> String`**: 型 `T` の構造と細分化述語から **JSON Schema (Draft 2020-12)** をコンパイル時に自動導出します（`minimum`/`maximum`、`exclusiveMinimum`/`exclusiveMaximum`、`minLength`/`maxLength`、`minItems`/`maxItems`、`Set<T>` の `uniqueItems: true`、有限リテラル選言 `s == 'a' || s == 'b'` / SQL `CHECK (col IN (...))` からの `enum`/`const`、`Option<U>` フィールドの `required` 自動省略、再帰 ADT の `$defs` + `$ref` 循環解決、構造体横断細分化型の `x-hibana-refinement` メタデータ出力に対応）。
- **`json::to_value<T>(val: T) -> JsonValue` / `json::from_value<T>(jv: JsonValue) -> Result<T, String>`**: 動的検査用の `JsonValue` 木との相互変換です。
- **`json::parse(raw: String) -> Result<JsonValue, String>` / `json::stringify(jv: JsonValue) -> String`**: スキーマなしの RFC 8259 JSON 解析・文字列化と `jv.get('key')` 検索を提供します。
- **非対応型のコンパイル時拒否**: 関数・クロージャ型、`Ref<T>`、`never` を含む型を `encode` / `decode` / `schema` に渡すとコンパイル時に拒否されます。

## 2. 型ごとの JSON ワイヤー表現規約

- `unit` ⇔ `null`、`bool` ⇔ `true`/`false`、`int` ⇔ JSON 整数、`float` ⇔ JSON 数値（`decode` は整数リテラル `1` も `1.0` として受理）、`String` ⇔ JSON 文字列、`JsonValue` ⇔ そのまま通過。
- `Option<U>`: `None` ⇔ `null`、`Some(x)` ⇔ `U` の JSON 表現。名前付き構造体のフィールド型が `Option<U>` の場合、JSON オブジェクト側でキー自体が省略されていても `None` として復元されます。
- `Vec<U>` / `Set<K>`: JSON 配列 `[...]`（`Set<K>` はデコード時に先頭出現順で重複排除、`Vec<Byte>` は JS で `Uint8Array` に直接アンボクシング）。
- `Map<K, V>`: キー基底型が `String`（例: `Map<Slug, Port>`）なら JSON オブジェクト `{"k": v}`（キー側の細分化型も検証）、それ以外のキー型（例: `Map<Port, String>`）なら 2 要素配列のリスト `[[k, v], ...]`。
- `struct`: 1 要素タプル構造体（Newtype: `struct UserId(Pos)`）は中身の JSON 表現へ透過変換、2 要素以上のタプル構造体は固定長 JSON 配列、名前付き構造体は JSON オブジェクト（重複キーは後勝ち）。
- `enum`: 全バリアント引数なしの列挙型はバリアント名文字列 `"Fast"`、データ付き列挙型は `{"type": "Variant", "value": ...}`（0 引数バリアントは `{"type": "Ping"}` と単体文字列 `"Ping"` の双方を受理、2 引数以上は `"value": [a, b]`）。再帰 `enum` / `struct` もそのまま扱えます。

## 3. 単一ファイル完動例と `verify` 往復証明

`hibana verify` は文字単位のパーサループを展開せず、`json::decode<T>(json::encode(x)) == Ok(x)` の往復保存と、未信頼文字列 `json::decode<T>(raw)` の `Ok(v)` 分岐における全細分化不変条件の成立を記号的に証明します。

```hibana
use std -> *
use std::json

pub type Port = int[p -> 1 <= p && p <= 65535]
pub type Byte = int[b -> 0 <= b && b <= 255]
pub type Host = String[s -> 1 <= len(s) && len(s) <= 64]

pub struct Endpoint {
    host: Host,
    port: Port,
    note: Option<String>,
    key: Vec<Byte>,
}

fn main() {
    let ep = Endpoint {
        host: 'api.local',
        port: 8443,
        note: None,
        key: [1, 2, 255],
    }
    let wire = json::encode(ep)
    put(wire)

    // note 省略オブジェクトからの復元と細分化エラーパス検査
    let ok = json::decode<Endpoint>('{"host":"edge","port":443,"key":[10,20]}')?
    put(`{ok.host}:{ok.port}:{ok.key.len()}`)

    match json::decode<Endpoint>('{"host":"edge","port":99999,"key":[10]}') {
        Ok(_) -> put('unexpected'),
        Err(e) -> put(e),
    }
}
```
"#;
