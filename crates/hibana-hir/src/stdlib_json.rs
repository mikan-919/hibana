//! 埋め込み JSON 標準ライブラリ（`std::json`）：RFC 8259 パーサ・直列化器と細分化型検証付き `decode<T>` / `encode<T>`。

pub const STD_JSON_SOURCE: &str = r#"
use std -> { Option, Result, Pair, Eq, Display }

type Pos = int[k -> k >= 0]

/// JSON の任意の値を表す直和型。
pub enum JsonValue {
    Null,
    Bool(v: bool),
    Int(v: int),
    Float(v: float),
    Str(v: String),
    Arr(items: Vec<JsonValue>),
    Obj(fields: Vec<Pair<String, JsonValue>>),
}

fn hex_nibble(n: int) -> String {
    let digits = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f']
    if 0 <= n && n < 16 {
        digits[n]
    } else {
        '0'
    }
}

/// 文字列を RFC 8259 エスケープ付きの JSON 文字列リテラル（"..."）へ整形する。
pub fn quote_str(s: String) -> String with {} {
    let cs = chars(s)
    let mut out = '"'
    let mut i: Pos = 0
    while i < len(cs) {
        let ch = cs[i]
        let cp = code(ch)
        if cp == 34 {
            out = out + '\\"'
        } else if cp == 92 {
            out = out + '\\\\'
        } else if cp == 8 {
            out = out + '\\b'
        } else if cp == 12 {
            out = out + '\\f'
        } else if cp == 10 {
            out = out + '\\n'
        } else if cp == 13 {
            out = out + '\\r'
        } else if cp == 9 {
            out = out + '\\t'
        } else if 0 <= cp && cp < 32 {
            out = out + '\\u00' + hex_nibble(cp / 16) + hex_nibble(cp % 16)
        } else {
            out = out + ch
        }
        i = i + 1
    }
    out + '"'
}

/// JsonValue を RFC 8259 準拠の JSON 文字列へ直列化する。
pub fn stringify(val: JsonValue) -> String with {} {
    match val {
        JsonValue::Null -> 'null',
        JsonValue::Bool(b) -> if b { 'true' } else { 'false' },
        JsonValue::Int(n) -> n.to_string(),
        JsonValue::Float(x) -> x.to_string(),
        JsonValue::Str(s) -> quote_str(s),
        JsonValue::Arr(items) -> {
            let mut out = '['
            let mut i: Pos = 0
            while i < len(items) {
                if i > 0 {
                    out = out + ','
                }
                out = out + stringify(items[i])
                i = i + 1
            }
            out + ']'
        }
        JsonValue::Obj(fields) -> {
            let mut out = '{'
            let mut i: Pos = 0
            while i < len(fields) {
                if i > 0 {
                    out = out + ','
                }
                let f = fields[i]
                out = out + quote_str(f.first) + ':' + stringify(f.second)
                i = i + 1
            }
            out + '}'
        }
    }
}

fn json_eq(a: JsonValue, b: JsonValue) -> bool {
    match a {
        JsonValue::Null -> match b {
            JsonValue::Null -> true,
            _ -> false,
        },
        JsonValue::Bool(x) -> match b {
            JsonValue::Bool(y) -> x == y,
            _ -> false,
        },
        JsonValue::Int(x) -> match b {
            JsonValue::Int(y) -> x == y,
            _ -> false,
        },
        JsonValue::Float(x) -> match b {
            JsonValue::Float(y) -> x == y,
            _ -> false,
        },
        JsonValue::Str(x) -> match b {
            JsonValue::Str(y) -> x == y,
            _ -> false,
        },
        JsonValue::Arr(xs) -> match b {
            JsonValue::Arr(ys) -> {
                if len(xs) != len(ys) {
                    return false
                }
                let mut i: Pos = 0
                while i < len(xs) {
                    if i < len(ys) {
                        if !json_eq(xs[i], ys[i]) {
                            return false
                        }
                    }
                    i = i + 1
                }
                true
            }
            _ -> false,
        },
        JsonValue::Obj(fs) -> match b {
            JsonValue::Obj(gs) -> {
                if len(fs) != len(gs) {
                    return false
                }
                let mut i: Pos = 0
                while i < len(fs) {
                    if i < len(gs) {
                        let fa = fs[i]
                        let gb = gs[i]
                        if fa.first != gb.first || !json_eq(fa.second, gb.second) {
                            return false
                        }
                    }
                    i = i + 1
                }
                true
            }
            _ -> false,
        },
    }
}

impl Eq for JsonValue {
    fn eq(self, other: JsonValue) -> bool {
        json_eq(self, other)
    }
}

impl Display for JsonValue {
    fn to_string(self) -> String {
        stringify(self)
    }
}

/// JSON オブジェクトから指定キーの値を検索する（重複キーがある場合は最後の値を優先）。
pub fn get_field(obj: JsonValue, key: String) -> Option<JsonValue> with {} {
    match obj {
        JsonValue::Obj(fields) -> {
            let mut found: Option<JsonValue> = None
            let mut i: Pos = 0
            while i < len(fields) {
                let f = fields[i]
                if f.first == key {
                    found = Some(f.second)
                }
                i = i + 1
            }
            found
        }
        _ -> None,
    }
}

/// JSON オブジェクトから指定キーの値を検索する。
pub fn JsonValue::get(self: JsonValue, key: String) -> Option<JsonValue> with {} {
    get_field(self, key)
}

fn is_ws(cp: int) -> bool {
    cp == 32 || cp == 9 || cp == 10 || cp == 13
}

fn is_digit(cp: int) -> bool {
    48 <= cp && cp <= 57
}

fn hex_val(cp: int) -> int {
    if 48 <= cp && cp <= 57 {
        cp - 48
    } else if 65 <= cp && cp <= 70 {
        cp - 55
    } else if 97 <= cp && cp <= 102 {
        cp - 87
    } else {
        -1
    }
}

fn skip_ws(cs: Vec<String>, start: Pos) -> Pos {
    let mut i: Pos = start
    while i < len(cs) {
        if is_ws(code(cs[i])) {
            i = i + 1
        } else {
            break
        }
    }
    i
}

fn parse_hex4(cs: Vec<String>, pos: Pos) -> Result<Pair<int, Pos>, String> {
    let mut acc = 0
    let mut k: Pos = 0
    let mut cur: Pos = pos
    while k < 4 {
        if cur >= len(cs) {
            return Err('JSON \\u エスケープが途中で終了しています (位置 ' + pos.to_string() + ')')
        }
        let hv = hex_val(code(cs[cur]))
        if hv < 0 {
            return Err('JSON \\u エスケープに不正な 16 進文字があります (位置 ' + cur.to_string() + ')')
        }
        acc = acc * 16 + hv
        cur = cur + 1
        k = k + 1
    }
    Ok(Pair { first: acc, second: cur })
}

fn parse_str_tok(cs: Vec<String>, start_quote: Pos) -> Result<Pair<String, Pos>, String> {
    let mut i: Pos = start_quote + 1
    let mut out = ''
    while i < len(cs) {
        let ch = cs[i]
        let cp = code(ch)
        if cp == 34 {
            return Ok(Pair { first: out, second: i + 1 })
        }
        if 0 <= cp && cp < 32 {
            return Err('JSON 文字列内に未エスケープの制御文字があります (位置 ' + i.to_string() + ')')
        }
        if cp == 92 {
            let esc_pos: Pos = i + 1
            if esc_pos >= len(cs) {
                return Err('JSON 文字列のエスケープが途中で終了しています')
            }
            let esc_cp = code(cs[esc_pos])
            if esc_cp == 34 {
                out = out + '"'
                i = esc_pos + 1
            } else if esc_cp == 92 {
                out = out + '\\'
                i = esc_pos + 1
            } else if esc_cp == 47 {
                out = out + '/'
                i = esc_pos + 1
            } else if esc_cp == 98 {
                let bch = char_from_code(8)?
                out = out + bch
                i = esc_pos + 1
            } else if esc_cp == 102 {
                let fch = char_from_code(12)?
                out = out + fch
                i = esc_pos + 1
            } else if esc_cp == 110 {
                out = out + '\n'
                i = esc_pos + 1
            } else if esc_cp == 114 {
                out = out + '\r'
                i = esc_pos + 1
            } else if esc_cp == 116 {
                out = out + '\t'
                i = esc_pos + 1
            } else if esc_cp == 117 {
                let h1 = parse_hex4(cs, esc_pos + 1)?
                let u1 = h1.first
                let after1 = h1.second
                if 55296 <= u1 && u1 <= 56319 {
                    let p2: Pos = after1 + 1
                    if p2 >= len(cs) || code(cs[after1]) != 92 || code(cs[p2]) != 117 {
                        return Err('JSON 上位サロゲートに対応する下位サロゲートがありません')
                    }
                    let h2 = parse_hex4(cs, p2 + 1)?
                    let u2 = h2.first
                    if u2 < 56320 || u2 > 57343 {
                        return Err('JSON 下位サロゲートの範囲が不正です')
                    }
                    let full_cp = 65536 + (u1 - 55296) * 1024 + (u2 - 56320)
                    out = out + char_from_code(full_cp)?
                    i = h2.second
                } else if 56320 <= u1 && u1 <= 57343 {
                    return Err('JSON 単独の下位サロゲートは不正です')
                } else {
                    out = out + char_from_code(u1)?
                    i = after1
                }
            } else {
                return Err('JSON 文字列に未対応のエスケープがあります (位置 ' + esc_pos.to_string() + ')')
            }
        } else {
            out = out + ch
            i = i + 1
        }
    }
    Err('JSON 文字列が閉じられていません (開始位置 ' + start_quote.to_string() + ')')
}

fn parse_num_tok(raw: String, cs: Vec<String>, start: Pos) -> Result<Pair<JsonValue, Pos>, String> {
    let n = len(cs)
    let mut i: Pos = start
    if i < n && code(cs[i]) == 45 {
        i = i + 1
    }
    if i >= n || !is_digit(code(cs[i])) {
        return Err('JSON 数値の形式が不正です (位置 ' + start.to_string() + ')')
    }
    if code(cs[i]) == 48 {
        i = i + 1
        if i < n && is_digit(code(cs[i])) {
            return Err('JSON 数値に先頭ゼロは使用できません (位置 ' + start.to_string() + ')')
        }
    } else {
        while i < n && is_digit(code(cs[i])) {
            i = i + 1
        }
    }

    let mut is_float_lit = false
    if i < n && code(cs[i]) == 46 {
        is_float_lit = true
        i = i + 1
        if i >= n || !is_digit(code(cs[i])) {
            return Err('JSON 小数点の後に数字が必要です (位置 ' + i.to_string() + ')')
        }
        while i < n && is_digit(code(cs[i])) {
            i = i + 1
        }
    }
    if i < n {
        let ecp = code(cs[i])
        if ecp == 101 || ecp == 69 {
            is_float_lit = true
            i = i + 1
            if i < n {
                let scp = code(cs[i])
                if scp == 43 || scp == 45 {
                    i = i + 1
                }
            }
            if i >= n || !is_digit(code(cs[i])) {
                return Err('JSON 指数部に数字が必要です (位置 ' + i.to_string() + ')')
            }
            while i < n && is_digit(code(cs[i])) {
                i = i + 1
            }
        }
    }

    let tok = slice(raw, start, i)
    if is_float_lit {
        match tok.parse_float() {
            Ok(fv) -> Ok(Pair { first: JsonValue::Float(fv), second: i }),
            Err(_) -> Err('JSON 小数として解析できません: ' + tok),
        }
    } else {
        match tok.parse_int() {
            Ok(iv) -> Ok(Pair { first: JsonValue::Int(iv), second: i }),
            Err(_) -> Err('JSON 整数が 64bit 範囲外です: ' + tok),
        }
    }
}

fn match_kw(cs: Vec<String>, pos: Pos, kw: Vec<int>) -> bool {
    let mut k: Pos = 0
    while k < len(kw) {
        let idx: Pos = pos + k
        if idx >= len(cs) {
            return false
        }
        if code(cs[idx]) != kw[k] {
            return false
        }
        k = k + 1
    }
    true
}

fn parse_val(raw: String, cs: Vec<String>, start_pos: Pos) -> Result<Pair<JsonValue, Pos>, String> {
    let i = skip_ws(cs, start_pos)
    if i >= len(cs) {
        return Err('JSON の値が空または途中で終了しています (位置 ' + i.to_string() + ')')
    }
    let cp = code(cs[i])
    if cp == 34 {
        let sr = parse_str_tok(cs, i)?
        return Ok(Pair { first: JsonValue::Str(sr.first), second: sr.second })
    }
    if cp == 110 {
        if match_kw(cs, i, [110, 117, 108, 108]) {
            return Ok(Pair { first: JsonValue::Null, second: i + 4 })
        }
        return Err('JSON トークンが不正です (位置 ' + i.to_string() + ')')
    }
    if cp == 116 {
        if match_kw(cs, i, [116, 114, 117, 101]) {
            return Ok(Pair { first: JsonValue::Bool(true), second: i + 4 })
        }
        return Err('JSON トークンが不正です (位置 ' + i.to_string() + ')')
    }
    if cp == 102 {
        if match_kw(cs, i, [102, 97, 108, 115, 101]) {
            return Ok(Pair { first: JsonValue::Bool(false), second: i + 5 })
        }
        return Err('JSON トークンが不正です (位置 ' + i.to_string() + ')')
    }
    if cp == 91 {
        let mut items: Vec<JsonValue> = []
        let mut cur: Pos = skip_ws(cs, i + 1)
        if cur < len(cs) && code(cs[cur]) == 93 {
            return Ok(Pair { first: JsonValue::Arr(items), second: cur + 1 })
        }
        while true {
            let elem = parse_val(raw, cs, cur)?
            items = push(items, elem.first)
            cur = skip_ws(cs, elem.second)
            if cur >= len(cs) {
                return Err('JSON 配列が閉じられていません')
            }
            let sep = code(cs[cur])
            if sep == 93 {
                return Ok(Pair { first: JsonValue::Arr(items), second: cur + 1 })
            }
            if sep != 44 {
                return Err('JSON 配列内に `,` または `]` が必要です (位置 ' + cur.to_string() + ')')
            }
            cur = cur + 1
        }
    }
    if cp == 123 {
        let mut fields: Vec<Pair<String, JsonValue>> = []
        let mut cur: Pos = skip_ws(cs, i + 1)
        if cur < len(cs) && code(cs[cur]) == 125 {
            return Ok(Pair { first: JsonValue::Obj(fields), second: cur + 1 })
        }
        while true {
            cur = skip_ws(cs, cur)
            if cur >= len(cs) || code(cs[cur]) != 34 {
                return Err('JSON オブジェクトのキー文字列が必要です (位置 ' + cur.to_string() + ')')
            }
            let kr = parse_str_tok(cs, cur)?
            cur = skip_ws(cs, kr.second)
            if cur >= len(cs) || code(cs[cur]) != 58 {
                return Err('JSON オブジェクトのキーの後に `:` が必要です (位置 ' + cur.to_string() + ')')
            }
            let vr = parse_val(raw, cs, cur + 1)?
            fields = push(fields, Pair { first: kr.first, second: vr.first })
            cur = skip_ws(cs, vr.second)
            if cur >= len(cs) {
                return Err('JSON オブジェクトが閉じられていません')
            }
            let sep = code(cs[cur])
            if sep == 125 {
                return Ok(Pair { first: JsonValue::Obj(fields), second: cur + 1 })
            }
            if sep != 44 {
                return Err('JSON オブジェクト内に `,` または `}` が必要です (位置 ' + cur.to_string() + ')')
            }
            cur = cur + 1
        }
    }
    if cp == 45 || is_digit(cp) {
        return parse_num_tok(raw, cs, i)
    }
    Err('予期しない JSON 文字です (位置 ' + i.to_string() + ')')
}

/// JSON 文字列を解析して JsonValue を返す。構文エラー時は位置情報付きの Err を返す。
pub fn parse(raw: String) -> Result<JsonValue, String> with {} {
    let cs = chars(raw)
    let res = parse_val(raw, cs, 0)?
    let end_pos = skip_ws(cs, res.second)
    if end_pos != len(cs) {
        Err('JSON 末尾に余分な文字があります (位置 ' + end_pos.to_string() + ')')
    } else {
        Ok(res.first)
    }
}

/// 任意のシリアライズ可能な値を JsonValue へ変換する（細分化型条件は消去される）。
pub fn to_value<T>(val: T) -> JsonValue with {} {
    __json_to_value<T>(val)
}

/// JsonValue から型 T へ復元し、全フィールド・要素の細分化型条件を検証する。
pub fn from_value<T>(val: JsonValue) -> Result<T, String> with {} {
    __json_from_value<T>(val)
}

/// 任意のシリアライズ可能な値を RFC 8259 JSON 文字列へ直列化する。
pub fn encode<T>(val: T) -> String with {} {
    stringify(__json_to_value<T>(val))
}

/// JSON 文字列を解析して型 T へ復元し、全細分化型条件を一括検証してアンボクシング済みの値を返す。
pub fn decode<T>(raw: String) -> Result<T, String> with {} {
    match parse(raw) {
        Ok(jv) -> __json_from_value<T>(jv),
        Err(e) -> Err(e),
    }
}

/// 型 T の構造と細分化述語から JSON Schema (Draft 2020-12) の JsonValue 木をコンパイル時に導出する。
pub fn schema<T>() -> JsonValue with {} {
    __json_schema<T>()
}

/// 型 T の構造と細分化述語から JSON Schema (Draft 2020-12) の JSON 文字列を導出する。
pub fn schema_str<T>() -> String with {} {
    stringify(__json_schema<T>())
}
"#;
