//! Windows `WINHTTP.dll` 向け内蔵 HTTP / HTTPS ランタイム（純 Hibana 実装）。

pub const WIN_HTTPS_RT_SOURCE: &str = r#"
use std -> {
    Option, Result, trim, index_of, to_utf8_bytes, from_utf8_bytes, unwrap_or,
    bit_and, bit_or, bit_shl, bit_shr
}
use std::url -> {
    Url, ascii_lower, effective_port, host_header_value, origin, request_target, format, resolve
}
use std::http -> { Byte, StatusCode, Header, Request, Response, method_name }

fn utf8_to_utf16le_z(s: String) -> Vec<Byte> {
    let bs = to_utf8_bytes(s)
    let n = len(bs)
    let buf = __buf_u8_new((n + 1) * 4)
    let mut i = 0
    let mut o = 0
    while i < n {
        let b0 = __vec_u8_at(bs, i)
        let mut cp = 0xfffd
        let mut step = 1
        if b0 < 0x80 {
            cp = b0
        } else if b0 < 0xe0 && i + 1 < n {
            let b1 = __vec_u8_at(bs, i + 1)
            cp = b0.bit_and(0x1f).bit_shl(6).bit_or(b1.bit_and(0x3f))
            step = 2
        } else if b0 < 0xf0 && i + 2 < n {
            let b1 = __vec_u8_at(bs, i + 1)
            let b2 = __vec_u8_at(bs, i + 2)
            cp = b0.bit_and(0x0f).bit_shl(12).bit_or(b1.bit_and(0x3f).bit_shl(6)).bit_or(b2.bit_and(0x3f))
            step = 3
        } else if i + 3 < n {
            let b1 = __vec_u8_at(bs, i + 1)
            let b2 = __vec_u8_at(bs, i + 2)
            let b3 = __vec_u8_at(bs, i + 3)
            cp = b0.bit_and(0x07).bit_shl(18)
                .bit_or(b1.bit_and(0x3f).bit_shl(12))
                .bit_or(b2.bit_and(0x3f).bit_shl(6))
                .bit_or(b3.bit_and(0x3f))
            step = 4
        }
        if cp <= 0xffff {
            __buf_u8_set(buf, o, cp.bit_and(0xff))
            __buf_u8_set(buf, o + 1, cp.bit_shr(8).bit_and(0xff))
            o = o + 2
        } else {
            let adj = cp - 0x10000
            let hi = 0xd800 + adj.bit_shr(10).bit_and(0x3ff)
            let lo = 0xdc00 + adj.bit_and(0x3ff)
            __buf_u8_set(buf, o, hi.bit_and(0xff))
            __buf_u8_set(buf, o + 1, hi.bit_shr(8).bit_and(0xff))
            __buf_u8_set(buf, o + 2, lo.bit_and(0xff))
            __buf_u8_set(buf, o + 3, lo.bit_shr(8).bit_and(0xff))
            o = o + 4
        }
        i = i + step
    }
    __buf_u8_set(buf, o, 0)
    __buf_u8_set(buf, o + 1, 0)
    __buf_u8_to_vec(buf, o + 2)
}

fn utf16le_to_utf8(raw: Vec<Byte>, start: int, byte_len: int) -> String {
    let end = start + byte_len
    let buf = __buf_u8_new(byte_len * 2 + 4)
    let mut p = start
    let mut o = 0
    while p + 1 < end && p + 1 < len(raw) {
        let u0 = __vec_u8_at(raw, p).bit_or(__vec_u8_at(raw, p + 1).bit_shl(8))
        p = p + 2
        if u0 == 0 {
            break
        }
        let mut cp = u0
        if 0xd800 <= u0 && u0 <= 0xdbff && p + 1 < end && p + 1 < len(raw) {
            let u1 = __vec_u8_at(raw, p).bit_or(__vec_u8_at(raw, p + 1).bit_shl(8))
            if 0xdc00 <= u1 && u1 <= 0xdfff {
                cp = 0x10000 + (u0 - 0xd800).bit_shl(10) + (u1 - 0xdc00)
                p = p + 2
            }
        }
        if cp < 0x80 {
            __buf_u8_set(buf, o, cp)
            o = o + 1
        } else if cp < 0x800 {
            __buf_u8_set(buf, o, 0xc0.bit_or(cp.bit_shr(6)))
            __buf_u8_set(buf, o + 1, 0x80.bit_or(cp.bit_and(0x3f)))
            o = o + 2
        } else if cp < 0x10000 {
            __buf_u8_set(buf, o, 0xe0.bit_or(cp.bit_shr(12)))
            __buf_u8_set(buf, o + 1, 0x80.bit_or(cp.bit_shr(6).bit_and(0x3f)))
            __buf_u8_set(buf, o + 2, 0x80.bit_or(cp.bit_and(0x3f)))
            o = o + 3
        } else {
            __buf_u8_set(buf, o, 0xf0.bit_or(cp.bit_shr(18)))
            __buf_u8_set(buf, o + 1, 0x80.bit_or(cp.bit_shr(12).bit_and(0x3f)))
            __buf_u8_set(buf, o + 2, 0x80.bit_or(cp.bit_shr(6).bit_and(0x3f)))
            __buf_u8_set(buf, o + 3, 0x80.bit_or(cp.bit_and(0x3f)))
            o = o + 4
        }
    }
    from_utf8_bytes(__buf_u8_to_vec(buf, o)).unwrap_or('')
}

fn has_crlf(s: String) -> bool {
    let bs = to_utf8_bytes(s)
    let mut i = 0
    while i < len(bs) {
        let b = __vec_u8_at(bs, i)
        if b == 13 || b == 10 {
            return true
        }
        i = i + 1
    }
    false
}

fn parse_raw_headers(raw_text: String) -> Vec<Header> {
    let lines = split(raw_text, '\n')
    let mut out: Vec<Header> = []
    let mut i = 1
    while 0 <= i && i < len(lines) {
        let line = trim(lines[i])
        if len(line) > 0 {
            match index_of(line, ':') {
                Some(ci) -> {
                    let hn = trim(slice(line, 0, ci))
                    let hv = trim(slice(line, ci + 1, len(line)))
                    if len(hn) > 0 {
                        out = push(out, Header { name: hn, value: hv })
                    }
                },
                None -> {},
            }
        }
        i = i + 1
    }
    out
}

fn find_header_ci(hs: Vec<Header>, target_low: String) -> Option<String> {
    let mut i = 0
    while 0 <= i && i < len(hs) {
        let h = hs[i]
        if ascii_lower(h.name) == target_low {
            return Some(h.value)
        }
        i = i + 1
    }
    None
}

fn filter_headers_cross_origin(hs: Vec<Header>) -> Vec<Header> {
    let mut out: Vec<Header> = []
    let mut i = 0
    while 0 <= i && i < len(hs) {
        let h = hs[i]
        let low = ascii_lower(h.name)
        if low != 'authorization' && low != 'cookie' {
            out = push(out, h)
        }
        i = i + 1
    }
    out
}

fn filter_headers_drop_body(hs: Vec<Header>) -> Vec<Header> {
    let mut out: Vec<Header> = []
    let mut i = 0
    while 0 <= i && i < len(hs) {
        let h = hs[i]
        let low = ascii_lower(h.name)
        if low != 'content-type' && low != 'content-length' {
            out = push(out, h)
        }
        i = i + 1
    }
    out
}

fn send_win_once(
    m_str: String,
    u: Url,
    headers: Vec<Header>,
    body: Vec<Byte>,
    timeout_ms: int,
    skip_verify: bool,
) -> Result<Response, String> {
    if u.scheme != 'http' && u.scheme != 'https' {
        return Err(`未対応の URL スキームです: {u.scheme}`)
    }
    let port = match effective_port(u) {
        Some(p) -> p,
        None -> 80,
    }
    let mut hdr_text = ''
    let mut has_host = false
    let mut has_ae = false
    let mut i = 0
    while 0 <= i && i < len(headers) {
        let h = headers[i]
        if has_crlf(h.name) || has_crlf(h.value) {
            return Err('HTTP ヘッダに改行文字 (CR/LF) は含められません')
        }
        let low = ascii_lower(h.name)
        if low != 'content-length' && low != 'connection' {
            if low == 'host' {
                has_host = true
            }
            if low == 'accept-encoding' {
                has_ae = true
            }
            hdr_text = `{hdr_text}{h.name}: {h.value}\r\n`
        }
        i = i + 1
    }
    if !has_host {
        hdr_text = `{hdr_text}Host: {host_header_value(u)}\r\n`
    }
    if !has_ae {
        hdr_text = `{hdr_text}Accept-Encoding: identity\r\n`
    }

    let connect_host = if index_of(u.host, ':').is_some() {
        `[{u.host}]`
    } else {
        u.host
    }
    let mut flags = if u.scheme == 'https' { 1 } else { 0 }
    if skip_verify {
        flags = flags + 2
    }
    let mut send_body: Vec<Byte> = []
    if m_str != 'GET' && m_str != 'HEAD' {
        send_body = body
    }
    let raw = __win_http_raw(
        utf8_to_utf16le_z(connect_host),
        port,
        flags,
        timeout_ms,
        utf8_to_utf16le_z(m_str),
        utf8_to_utf16le_z(request_target(u)),
        utf8_to_utf16le_z(hdr_text),
        send_body,
    )?
    if len(raw) < 8 {
        return Err('WinHTTP 応答フレームが不正です')
    }
    let st_raw = __vec_u8_at(raw, 0)
        .bit_or(__vec_u8_at(raw, 1).bit_shl(8))
        .bit_or(__vec_u8_at(raw, 2).bit_shl(16))
        .bit_or(__vec_u8_at(raw, 3).bit_shl(24))
    let hdr_bytes = __vec_u8_at(raw, 4)
        .bit_or(__vec_u8_at(raw, 5).bit_shl(8))
        .bit_or(__vec_u8_at(raw, 6).bit_shl(16))
        .bit_or(__vec_u8_at(raw, 7).bit_shl(24))
    let status: StatusCode = match refine<StatusCode>(st_raw) {
        Ok(sc) -> sc,
        Err(_) -> return Err(`不正な HTTP ステータスコードです: {st_raw}`),
    }
    let raw_hdr_str = utf16le_to_utf8(raw, 8, hdr_bytes)
    let resp_headers = parse_raw_headers(raw_hdr_str)
    let mut resp_body: Vec<Byte> = []
    if m_str != 'HEAD' {
        resp_body = __vec_u8_slice(raw, 8 + hdr_bytes, len(raw))
    }
    Ok(Response {
        status: status,
        url: format(u),
        headers: resp_headers,
        body: resp_body,
    })
}

pub fn native_http_send(req: Request) -> Result<Response, String> with {} {
    let mut m_str = method_name(req.method)
    let mut cur_url = Url::parse(req.url)?
    let mut headers = req.headers
    let mut body = req.body
    let mut hops = 0
    while true {
        let resp = send_win_once(
            m_str,
            cur_url,
            headers,
            body,
            req.timeout_ms,
            req.insecure_skip_verify,
        )?
        let st = resp.status
        let is_redir = st == 301 || st == 302 || st == 303 || st == 307 || st == 308
        let loc_opt = find_header_ci(resp.headers, 'location')
        if !req.follow_redirects || !is_redir || loc_opt.is_none() {
            return Ok(resp)
        }
        if hops >= req.max_redirects {
            return Err(`リダイレクト回数が上限 ({req.max_redirects}) を超えました`)
        }
        let next_url = resolve(cur_url, loc_opt.unwrap_or(''))?
        if origin(next_url) != origin(cur_url) {
            headers = filter_headers_cross_origin(headers)
        }
        if st == 303 || ((st == 301 || st == 302) && m_str == 'POST') {
            m_str = 'GET'
            body = []
            headers = filter_headers_drop_body(headers)
        }
        cur_url = next_url
        hops = hops + 1
    }
    Err('unreachable')
}
"#;
