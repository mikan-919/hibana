//! 埋め込み URL・クエリ解析標準ライブラリ（`std::url`、全4バックエンド純粋動作）。

pub const STD_URL_SOURCE: &str = r#"
use std -> {
    Option, Result, Pair, Eq, Display, trim, index_of, str_contains, join_str,
    to_utf8_bytes, from_utf8_bytes, parse_int, unwrap_or, bit_and, bit_or, bit_shl, bit_shr, u8_mask
}

pub type Byte = int[b -> 0 <= b && b <= 255]
pub type Port = int[p -> 1 <= p && p <= 65535]

pub struct Url {
    scheme: String,
    username: String,
    password: String,
    host: String,
    port: Option<Port>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

fn at_b(xs: Vec<Byte>, idx: int) -> int {
    if 0 <= idx && idx < len(xs) {
        xs[idx]
    } else {
        0
    }
}

fn at_s(xs: Vec<String>, idx: int) -> String {
    if 0 <= idx && idx < len(xs) {
        xs[idx]
    } else {
        ''
    }
}

fn ascii_lower_bytes(raw: Vec<Byte>) -> String {
    let mut out: Vec<Byte> = []
    let mut i = 0
    while i < len(raw) {
        let b = at_b(raw, i)
        if 65 <= b && b <= 90 {
            out = push(out, (b + 32).u8_mask())
        } else {
            out = push(out, b.u8_mask())
        }
        i = i + 1
    }
    from_utf8_bytes(out).unwrap_or('')
}

pub fn ascii_lower(s: String) -> String with {} {
    ascii_lower_bytes(to_utf8_bytes(s))
}

fn is_unreserved(b: int) -> bool {
    (65 <= b && b <= 90) || (97 <= b && b <= 122) || (48 <= b && b <= 57) || b == 45 || b == 46 || b == 95 || b == 126
}

fn hex_upper(v: int) -> Byte {
    let n = v.bit_and(15)
    if n < 10 {
        (48 + n).u8_mask()
    } else {
        (55 + n).u8_mask()
    }
}

fn hex_val(b: int) -> int {
    if 48 <= b && b <= 57 {
        b - 48
    } else if 65 <= b && b <= 70 {
        b - 55
    } else if 97 <= b && b <= 102 {
        b - 87
    } else {
        -1
    }
}

fn percent_encode_inner(s: String, plus_for_space: bool) -> String {
    let bs = to_utf8_bytes(s)
    let mut out: Vec<Byte> = []
    let mut i = 0
    while i < len(bs) {
        let b = at_b(bs, i)
        if plus_for_space && b == 32 {
            out = push(out, 43)
        } else if is_unreserved(b) {
            out = push(out, b.u8_mask())
        } else {
            out = push(out, 37)
            out = push(out, hex_upper(b.bit_shr(4)))
            out = push(out, hex_upper(b))
        }
        i = i + 1
    }
    from_utf8_bytes(out).unwrap_or('')
}

fn percent_decode_inner(s: String, plus_as_space: bool) -> Result<String, String> {
    let bs = to_utf8_bytes(s)
    let n = len(bs)
    let mut out: Vec<Byte> = []
    let mut i = 0
    while i < n {
        let b = at_b(bs, i)
        if plus_as_space && b == 43 {
            out = push(out, 32)
            i = i + 1
        } else if b == 37 {
            if i + 2 >= n {
                return Err('不完全なパーセントエンコードです')
            }
            let hi = hex_val(at_b(bs, i + 1))
            let lo = hex_val(at_b(bs, i + 2))
            if hi < 0 || lo < 0 {
                return Err('不正なパーセントエンコード16進文字です')
            }
            out = push(out, hi.bit_shl(4).bit_or(lo).u8_mask())
            i = i + 3
        } else {
            out = push(out, b.u8_mask())
            i = i + 1
        }
    }
    from_utf8_bytes(out)
}

pub fn encode_component(s: String) -> String with {} {
    percent_encode_inner(s, false)
}

pub fn decode_component(s: String) -> Result<String, String> with {} {
    percent_decode_inner(s, false)
}

pub fn encode_form_component(s: String) -> String with {} {
    percent_encode_inner(s, true)
}

pub fn decode_form_component(s: String) -> Result<String, String> with {} {
    percent_decode_inner(s, true)
}

pub fn parse_query(query: String) -> Result<Vec<Pair<String, String>>, String> with {} {
    let q = if starts_with(query, '?') {
        slice(query, 1, len(query))
    } else {
        query
    }
    let mut out: Vec<Pair<String, String>> = []
    if len(q) == 0 {
        return Ok(out)
    }
    let parts = split(q, '&')
    for part in parts {
        if len(part) > 0 {
            match index_of(part, '=') {
                Some(eq_idx) -> {
                    let raw_k = slice(part, 0, eq_idx)
                    let raw_v = slice(part, eq_idx + 1, len(part))
                    let k = decode_form_component(raw_k)?
                    let v = decode_form_component(raw_v)?
                    out = push(out, Pair { first: k, second: v })
                },
                None -> {
                    let k = decode_form_component(part)?
                    out = push(out, Pair { first: k, second: '' })
                },
            }
        }
    }
    Ok(out)
}

pub fn build_query(params: Vec<Pair<String, String>>) -> String with {} {
    let mut parts: Vec<String> = []
    for p in params {
        let item = encode_form_component(p.first) + '=' + encode_form_component(p.second)
        parts = push(parts, item)
    }
    join_str(parts, '&')
}

pub fn query_get(params: Vec<Pair<String, String>>, key: String) -> Option<String> with {} {
    for p in params {
        if p.first == key {
            return Some(p.second)
        }
    }
    None
}

fn is_valid_scheme(raw: String) -> bool {
    let bs = to_utf8_bytes(raw)
    if len(bs) == 0 {
        return false
    }
    let b0 = at_b(bs, 0)
    if !((65 <= b0 && b0 <= 90) || (97 <= b0 && b0 <= 122)) {
        return false
    }
    let mut i = 1
    while i < len(bs) {
        let b = at_b(bs, i)
        let ok = (65 <= b && b <= 90) || (97 <= b && b <= 122) || (48 <= b && b <= 57) || b == 43 || b == 45 || b == 46
        if !ok {
            return false
        }
        i = i + 1
    }
    true
}

fn parse_port_str(s: String) -> Result<Option<Port>, String> {
    if len(s) == 0 {
        return Ok(None)
    }
    let n = parse_int(s) ? { _ -> `不正なポート番号です: {s}` }
    if 1 <= n && n <= 65535 {
        Ok(Some(n))
    } else {
        Err(`ポート番号が範囲外です: {s}`)
    }
}

fn normalize_path(path: String) -> String {
    if len(path) == 0 {
        return '/'
    }
    let trailing_slash = len(path) > 1 && slice(path, len(path) - 1, len(path)) == '/'
    let segs = split(path, '/')
    let mut stack: Vec<String> = []
    for seg in segs {
        if seg == '' || seg == '.' {
        } else if seg == '..' {
            if len(stack) > 0 {
                let mut next: Vec<String> = []
                let mut k = 0
                while k + 1 < len(stack) {
                    next = push(next, at_s(stack, k))
                    k = k + 1
                }
                stack = next
            }
        } else {
            stack = push(stack, seg)
        }
    }
    if len(stack) == 0 {
        '/'
    } else {
        let joined = '/' + join_str(stack, '/')
        if trailing_slash {
            joined + '/'
        } else {
            joined
        }
    }
}

pub fn parse(raw: String) -> Result<Url, String> with {} {
    let s0 = trim(raw)
    if len(s0) == 0 {
        return Err('URL が空です')
    }
    let mut rest = s0
    let mut fragment: Option<String> = None
    match index_of(rest, '#') {
        Some(h_idx) -> {
            fragment = Some(slice(rest, h_idx + 1, len(rest)))
            rest = slice(rest, 0, h_idx)
        },
        None -> {},
    }
    let mut query: Option<String> = None
    match index_of(rest, '?') {
        Some(q_idx) -> {
            query = Some(slice(rest, q_idx + 1, len(rest)))
            rest = slice(rest, 0, q_idx)
        },
        None -> {},
    }
    let sep_idx = index_of(rest, '://') ? { -> 'URL にスキーム区切り "://" がありません' }
    let raw_scheme = slice(rest, 0, sep_idx)
    if !is_valid_scheme(raw_scheme) {
        return Err(`不正な URL スキームです: {raw_scheme}`)
    }
    let scheme = ascii_lower(raw_scheme)
    let after_scheme = slice(rest, sep_idx + 3, len(rest))

    let mut authority = after_scheme
    let mut path = '/'
    match index_of(after_scheme, '/') {
        Some(p_idx) -> {
            authority = slice(after_scheme, 0, p_idx)
            path = slice(after_scheme, p_idx, len(after_scheme))
        },
        None -> {},
    }

    let mut username = ''
    let mut password = ''
    let mut hostport = authority
    match index_of(authority, '@') {
        Some(at_idx) -> {
            let userinfo = slice(authority, 0, at_idx)
            hostport = slice(authority, at_idx + 1, len(authority))
            match index_of(userinfo, ':') {
                Some(c_idx) -> {
                    username = slice(userinfo, 0, c_idx)
                    password = slice(userinfo, c_idx + 1, len(userinfo))
                },
                None -> {
                    username = userinfo
                },
            }
        },
        None -> {},
    }

    let mut host = ''
    let mut port: Option<Port> = None
    if starts_with(hostport, '[') {
        let close_idx = index_of(hostport, ']') ? { -> 'IPv6 ホストの閉じ括弧 "]" がありません' }
        host = ascii_lower(slice(hostport, 1, close_idx))
        let tail = slice(hostport, close_idx + 1, len(hostport))
        if len(tail) > 0 {
            if !starts_with(tail, ':') {
                return Err(`IPv6 ホスト後のポート指定が不正です: {tail}`)
            }
            port = parse_port_str(slice(tail, 1, len(tail)))?
        }
    } else {
        match index_of(hostport, ':') {
            Some(c_idx) -> {
                host = ascii_lower(slice(hostport, 0, c_idx))
                port = parse_port_str(slice(hostport, c_idx + 1, len(hostport)))?
            },
            None -> {
                host = ascii_lower(hostport)
            },
        }
    }

    if len(host) == 0 {
        return Err('URL のホスト名が空です')
    }
    if str_contains(host, ' ') || str_contains(host, '\r') || str_contains(host, '\n') {
        return Err('URL のホスト名に不正な空白または制御文字が含まれています')
    }

    Ok(Url {
        scheme: scheme,
        username: username,
        password: password,
        host: host,
        port: port,
        path: if len(path) == 0 { '/' } else { path },
        query: query,
        fragment: fragment,
    })
}

pub fn Url::parse(raw: String) -> Result<Url, String> with {} {
    parse(raw)
}

pub fn effective_port(u: Url) -> Option<Port> with {} {
    match u.port {
        Some(p) -> Some(p),
        None -> {
            if u.scheme == 'https' {
                Some(443)
            } else if u.scheme == 'http' {
                Some(80)
            } else {
                None
            }
        },
    }
}

fn format_host(host: String) -> String {
    if str_contains(host, ':') {
        '[' + host + ']'
    } else {
        host
    }
}

pub fn host_header_value(u: Url) -> String with {} {
    let h = format_host(u.host)
    match u.port {
        Some(p) -> {
            let is_default = (u.scheme == 'http' && p == 80) || (u.scheme == 'https' && p == 443)
            if is_default {
                h
            } else {
                `{h}:{p}`
            }
        },
        None -> h,
    }
}

pub fn origin(u: Url) -> String with {} {
    let h = format_host(u.host)
    match u.port {
        Some(p) -> {
            let is_default = (u.scheme == 'http' && p == 80) || (u.scheme == 'https' && p == 443)
            if is_default {
                `{u.scheme}://{h}`
            } else {
                `{u.scheme}://{h}:{p}`
            }
        },
        None -> `{u.scheme}://{h}`,
    }
}

pub fn request_target(u: Url) -> String with {} {
    let p = if len(u.path) == 0 { '/' } else { u.path }
    match u.query {
        Some(q) -> `{p}?{q}`,
        None -> p,
    }
}

pub fn format(u: Url) -> String with {} {
    let mut auth = ''
    if len(u.username) > 0 {
        auth = if len(u.password) > 0 {
            `{u.username}:{u.password}@`
        } else {
            `{u.username}@`
        }
    }
    let h = format_host(u.host)
    let port_part = match u.port {
        Some(p) -> `:{p}`,
        None -> '',
    }
    let path_part = if len(u.path) == 0 { '/' } else { u.path }
    let query_part = match u.query {
        Some(q) -> `?{q}`,
        None -> '',
    }
    let frag_part = match u.fragment {
        Some(f) -> `#{f}`,
        None -> '',
    }
    `{u.scheme}://{auth}{h}{port_part}{path_part}{query_part}{frag_part}`
}

pub fn resolve(base: Url, reference: String) -> Result<Url, String> with {} {
    let r = trim(reference)
    if len(r) == 0 {
        return Ok(base)
    }
    if str_contains(r, '://') {
        return parse(r)
    }
    if starts_with(r, '//') {
        return parse(`{base.scheme}:{r}`)
    }
    if starts_with(r, '#') {
        return Ok(Url {
            scheme: base.scheme,
            username: base.username,
            password: base.password,
            host: base.host,
            port: base.port,
            path: base.path,
            query: base.query,
            fragment: Some(slice(r, 1, len(r))),
        })
    }

    let mut rest = r
    let mut frag: Option<String> = None
    match index_of(rest, '#') {
        Some(hi) -> {
            frag = Some(slice(rest, hi + 1, len(rest)))
            rest = slice(rest, 0, hi)
        },
        None -> {},
    }
    if starts_with(rest, '?') {
        return Ok(Url {
            scheme: base.scheme,
            username: base.username,
            password: base.password,
            host: base.host,
            port: base.port,
            path: base.path,
            query: Some(slice(rest, 1, len(rest))),
            fragment: frag,
        })
    }

    let mut q: Option<String> = None
    match index_of(rest, '?') {
        Some(qi) -> {
            q = Some(slice(rest, qi + 1, len(rest)))
            rest = slice(rest, 0, qi)
        },
        None -> {},
    }

    let merged_path = if starts_with(rest, '/') {
        normalize_path(rest)
    } else {
        let bp = if len(base.path) == 0 { '/' } else { base.path }
        let parts = split(bp, '/')
        let mut dir_parts: Vec<String> = []
        let mut k = 0
        while k + 1 < len(parts) {
            let seg = at_s(parts, k)
            if len(seg) > 0 {
                dir_parts = push(dir_parts, seg)
            }
            k = k + 1
        }
        let prefix = if len(dir_parts) == 0 {
            '/'
        } else {
            '/' + join_str(dir_parts, '/') + '/'
        }
        normalize_path(prefix + rest)
    }

    Ok(Url {
        scheme: base.scheme,
        username: base.username,
        password: base.password,
        host: base.host,
        port: base.port,
        path: merged_path,
        query: q,
        fragment: frag,
    })
}

pub fn with_query_params(u: Url, params: Vec<Pair<String, String>>) -> Url with {} {
    let q: Option<String> = if len(params) == 0 {
        None
    } else {
        Some(build_query(params))
    }
    Url {
        scheme: u.scheme,
        username: u.username,
        password: u.password,
        host: u.host,
        port: u.port,
        path: u.path,
        query: q,
        fragment: u.fragment,
    }
}

pub fn Url::effective_port(u: Url) -> Option<Port> with {} {
    effective_port(u)
}
pub fn Url::host_header_value(u: Url) -> String with {} {
    host_header_value(u)
}
pub fn Url::origin(u: Url) -> String with {} {
    origin(u)
}
pub fn Url::request_target(u: Url) -> String with {} {
    request_target(u)
}
pub fn Url::format(u: Url) -> String with {} {
    format(u)
}
pub fn Url::resolve(base: Url, reference: String) -> Result<Url, String> with {} {
    resolve(base, reference)
}
pub fn Url::with_query_params(u: Url, params: Vec<Pair<String, String>>) -> Url with {} {
    with_query_params(u, params)
}

fn opt_str_eq(a: Option<String>, b: Option<String>) -> bool {
    match a {
        Some(sa) -> match b {
            Some(sb) -> sa == sb,
            None -> false,
        },
        None -> match b {
            Some(_) -> false,
            None -> true,
        },
    }
}

fn opt_port_eq(a: Option<Port>, b: Option<Port>) -> bool {
    match a {
        Some(pa) -> match b {
            Some(pb) -> pa == pb,
            None -> false,
        },
        None -> match b {
            Some(_) -> false,
            None -> true,
        },
    }
}

impl Eq for Url {
    fn eq(self, other: Url) -> bool {
        self.scheme == other.scheme &&
            self.username == other.username &&
            self.password == other.password &&
            self.host == other.host &&
            opt_port_eq(self.port, other.port) &&
            self.path == other.path &&
            opt_str_eq(self.query, other.query) &&
            opt_str_eq(self.fragment, other.fragment)
    }
}

impl Display for Url {
    fn to_string(self) -> String {
        format(self)
    }
}
"#;
