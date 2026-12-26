//! Linux 静的 ELF64 用内蔵ランタイム Part 5b: 統合 I/O ストリーム + HTTP/1.1 クライアント (`native_http_send`)。

pub const LINUX_RT_HTTP: &str = r#"
struct HttpIoStream {
    is_tls: bool,
    fd: int,
    tls_opt: Option<TlsSession>,
    rx_buf: Ref<Vec<Byte>>,
    eof: Ref<bool>,
}

fn stream_fill_once(st: HttpIoStream) -> Result<bool, String> {
    if st.eof.get() {
        return Ok(false)
    }
    if st.is_tls {
        match st.tls_opt {
            Some(sess) -> {
                let got = tls13_read_more_app(sess)?
                if got {
                    let empty_bs: Vec<Byte> = []
                    st.rx_buf.set(__vec_u8_concat(st.rx_buf.get(), sess.app_buf.get()))
                    sess.app_buf.set(empty_bs)
                    return Ok(true)
                }
                st.eof.set(true)
                Ok(false)
            },
            None -> Ok(false),
        }
    } else {
        let chunk = __linux_tcp_read(st.fd, 16384)?
        if len(chunk) == 0 {
            st.eof.set(true)
            return Ok(false)
        }
        st.rx_buf.set(__vec_u8_concat(st.rx_buf.get(), chunk))
        Ok(true)
    }
}

fn stream_read_line(st: HttpIoStream) -> Result<String, String> {
    while true {
        let cur = st.rx_buf.get()
        let mut nl = -1
        let mut i = 0
        while i < len(cur) {
            if __vec_u8_at(cur, i) == 10 {
                nl = i
                break
            }
            i = i + 1
        }
        if nl >= 0 {
            let mut line_end = nl
            if line_end > 0 && __vec_u8_at(cur, line_end - 1) == 13 {
                line_end = line_end - 1
            }
            let line_bs = __vec_u8_slice(cur, 0, line_end)
            st.rx_buf.set(__vec_u8_slice(cur, nl + 1, len(cur)))
            return Ok(from_utf8_bytes(line_bs).unwrap_or(''))
        }
        let more = stream_fill_once(st)?
        if !more {
            if len(st.rx_buf.get()) == 0 {
                return Err('HTTP レスポンスヘッダ受信前に接続が閉じられました')
            }
            let rem = st.rx_buf.get()
            let empty_bs: Vec<Byte> = []
            st.rx_buf.set(empty_bs)
            return Ok(from_utf8_bytes(rem).unwrap_or(''))
        }
    }
    Err('unreachable')
}

fn stream_read_exact(st: HttpIoStream, n: int) -> Result<Vec<Byte>, String> {
    while len(st.rx_buf.get()) < n {
        let more = stream_fill_once(st)?
        if !more {
            return Err('HTTP ボディ受信途中で接続が閉じられました')
        }
    }
    let cur = st.rx_buf.get()
    let out = __vec_u8_slice(cur, 0, n)
    st.rx_buf.set(__vec_u8_slice(cur, n, len(cur)))
    Ok(out)
}

fn stream_read_to_end(st: HttpIoStream) -> Result<Vec<Byte>, String> {
    while true {
        let more = stream_fill_once(st)?
        if !more {
            break
        }
    }
    let out = st.rx_buf.get()
    let empty_bs: Vec<Byte> = []
    st.rx_buf.set(empty_bs)
    Ok(out)
}

fn stream_close(st: HttpIoStream) {
    if st.is_tls {
        match st.tls_opt {
            Some(sess) -> tls13_close(sess),
            None -> __linux_tcp_close(st.fd),
        }
    } else {
        __linux_tcp_close(st.fd)
    }
}

fn parse_hex_usize(s: String) -> Result<int, String> {
    let clean = trim(s)
    let bs = to_utf8_bytes(clean)
    if len(bs) == 0 {
        return Err('空の chunked サイズ行です')
    }
    let mut acc = 0
    let mut i = 0
    while i < len(bs) {
        let c = __vec_u8_at(bs, i)
        let d = if 48 <= c && c <= 57 {
            c - 48
        } else if 97 <= c && c <= 102 {
            c - 87
        } else if 65 <= c && c <= 70 {
            c - 55
        } else {
            return Err(`不正な chunked サイズ行です: {s}`)
        }
        acc = acc.bit_shl(4).bit_or(d)
        i = i + 1
    }
    Ok(acc)
}

fn read_chunked_http_body(st: HttpIoStream) -> Result<Vec<Byte>, String> {
    let mut out: Vec<Byte> = []
    while true {
        let size_line = stream_read_line(st)?
        let hex_part = match index_of(size_line, ';') {
            Some(si) -> slice(size_line, 0, si),
            None -> size_line,
        }
        let chunk_len = parse_hex_usize(hex_part)?
        if chunk_len == 0 {
            while true {
                let tr = stream_read_line(st)?
                if len(tr) == 0 {
                    break
                }
            }
            return Ok(out)
        }
        let chunk = stream_read_exact(st, chunk_len)?
        out = __vec_u8_concat(out, chunk)
        let _ = stream_read_exact(st, 2)?
    }
    Ok(out)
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

fn build_http11_wire(m_str: String, u: Url, headers: Vec<Header>, body: Vec<Byte>) -> Result<Vec<Byte>, String> {
    let mut head_s = `{m_str} {request_target(u)} HTTP/1.1\r\n`
    let mut has_host = false
    let mut has_ua = false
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
            if low == 'user-agent' {
                has_ua = true
            }
            if low == 'accept-encoding' {
                has_ae = true
            }
            head_s = `{head_s}{h.name}: {h.value}\r\n`
        }
        i = i + 1
    }
    if !has_host {
        head_s = `{head_s}Host: {host_header_value(u)}\r\n`
    }
    if !has_ua {
        head_s = `{head_s}User-Agent: hibana/0.5\r\n`
    }
    if !has_ae {
        head_s = `{head_s}Accept-Encoding: identity\r\n`
    }
    head_s = `{head_s}Connection: close\r\n`
    if len(body) > 0 || m_str == 'POST' || m_str == 'PUT' || m_str == 'PATCH' {
        head_s = `{head_s}Content-Length: {len(body)}\r\n`
    }
    head_s = `{head_s}\r\n`
    let head_bs = to_utf8_bytes(head_s)
    if len(body) > 0 && m_str != 'GET' && m_str != 'HEAD' {
        Ok(__vec_u8_concat(head_bs, body))
    } else {
        Ok(head_bs)
    }
}

fn read_http11_from_stream(st: HttpIoStream, u: Url, is_head: bool) -> Result<Response, String> {
    let mut status_code = 200
    let mut resp_headers: Vec<Header> = []
    while true {
        let status_line = stream_read_line(st)?
        if len(status_line) < 12 || slice(status_line, 0, 7) != 'HTTP/1.' {
            return Err(`不正な HTTP ステータス行です: {status_line}`)
        }
        let after_proto = match index_of(status_line, ' ') {
            Some(sp1) -> trim(slice(status_line, sp1 + 1, len(status_line))),
            None -> return Err(`不正な HTTP ステータス行です: {status_line}`),
        }
        let code_tok = match index_of(after_proto, ' ') {
            Some(sp2) -> slice(after_proto, 0, sp2),
            None -> after_proto,
        }
        status_code = match parse_int(code_tok) {
            Ok(v) -> v,
            Err(_) -> return Err(`不正な HTTP ステータスコードです: {code_tok}`),
        }
        let mut hs: Vec<Header> = []
        while true {
            let line = stream_read_line(st)?
            if len(line) == 0 {
                break
            }
            match index_of(line, ':') {
                Some(ci) -> {
                    let hn = trim(slice(line, 0, ci))
                    let hv = trim(slice(line, ci + 1, len(line)))
                    if len(hn) > 0 {
                        hs = push(hs, Header { name: hn, value: hv })
                    }
                },
                None -> {},
            }
        }
        if 100 <= status_code && status_code < 200 && status_code != 101 {
            continue
        }
        resp_headers = hs
        break
    }

    let status: StatusCode = match refine<StatusCode>(status_code) {
        Ok(sc) -> sc,
        Err(_) -> return Err(`範囲外の HTTP ステータスコードです: {status_code}`),
    }

    if is_head || (100 <= status_code && status_code < 200) || status_code == 204 || status_code == 304 {
        let empty_bs: Vec<Byte> = []
        return Ok(Response { status: status, url: format(u), headers: resp_headers, body: empty_bs })
    }

    let mut is_chunked = false
    let mut hi = 0
    while 0 <= hi && hi < len(resp_headers) {
        let h = resp_headers[hi]
        if ascii_lower(h.name) == 'transfer-encoding' && str_contains(ascii_lower(h.value), 'chunked') {
            is_chunked = true
        }
        hi = hi + 1
    }
    if is_chunked {
        let body = read_chunked_http_body(st)?
        return Ok(Response { status: status, url: format(u), headers: resp_headers, body: body })
    }

    match find_header_ci(resp_headers, 'content-length') {
        Some(cl_s) -> {
            let n = match parse_int(trim(cl_s)) {
                Ok(v) -> v,
                Err(_) -> return Err(`不正な Content-Length です: {cl_s}`),
            }
            if n < 0 {
                return Err(`負の Content-Length です: {n}`)
            }
            let body = stream_read_exact(st, n)?
            return Ok(Response { status: status, url: format(u), headers: resp_headers, body: body })
        },
        None -> {},
    }

    let body = stream_read_to_end(st)?
    Ok(Response { status: status, url: format(u), headers: resp_headers, body: body })
}

fn send_linux_once(
    m_str: String,
    u: Url,
    headers: Vec<Header>,
    body: Vec<Byte>,
    timeout_ms: int,
    insecure_skip_verify: bool,
) -> Result<Response, String> {
    if u.scheme != 'http' && u.scheme != 'https' {
        return Err(`未対応の URL スキームです: {u.scheme}`)
    }
    let port = match effective_port(u) {
        Some(p) -> p,
        None -> 80,
    }
    let wire = build_http11_wire(m_str, u, headers, body)?
    let ips = resolve_host_ips(u.host, timeout_ms)?
    let mut fd = -1
    let mut last_err = 'TCP 接続に失敗しました'
    let mut i = 0
    while 0 <= i && i < len(ips) {
        match __linux_tcp_connect(ips[i], port, timeout_ms) {
            Ok(sock) -> {
                fd = sock
                break
            },
            Err(e) -> { last_err = e },
        }
        i = i + 1
    }
    if fd < 0 {
        return Err(`TCP 接続失敗 ({u.host}): {last_err}`)
    }

    if u.scheme == 'https' {
        let sess = match tls13_connect(fd, u.host, insecure_skip_verify) {
            Ok(s) -> s,
            Err(e) -> {
                __linux_tcp_close(fd)
                return Err(e)
            },
        }
        match tls13_write_all(sess, wire) {
            Ok(_) -> {},
            Err(e) -> {
                tls13_close(sess)
                return Err(e)
            },
        }
        let empty_bs: Vec<Byte> = []
        let st = HttpIoStream {
            is_tls: true,
            fd: fd,
            tls_opt: Some(sess),
            rx_buf: Ref::new(empty_bs),
            eof: Ref::new(false),
        }
        let res = read_http11_from_stream(st, u, m_str == 'HEAD')
        stream_close(st)
        res
    } else {
        match __linux_tcp_write_all(fd, wire) {
            Ok(_) -> {},
            Err(e) -> {
                __linux_tcp_close(fd)
                return Err(e)
            },
        }
        let empty_bs: Vec<Byte> = []
        let st = HttpIoStream {
            is_tls: false,
            fd: fd,
            tls_opt: None,
            rx_buf: Ref::new(empty_bs),
            eof: Ref::new(false),
        }
        let res = read_http11_from_stream(st, u, m_str == 'HEAD')
        stream_close(st)
        res
    }
}

pub fn native_http_send(req: Request) -> Result<Response, String> with {} {
    let mut m_str = method_name(req.method)
    let mut cur_url = Url::parse(req.url)?
    let mut headers = req.headers
    let mut body = req.body
    let mut hops = 0
    while true {
        let resp = send_linux_once(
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
