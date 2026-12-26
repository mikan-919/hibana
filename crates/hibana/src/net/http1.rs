//! 純 Rust HTTP/1.1 クライアント（TLS 1.3 / 平文 HTTP・chunked 復号・リダイレクト追跡・異オリジン認証ヘッダ剥離）。
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::manual_div_ceil
)]

use super::tls13::Tls13Stream;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timeout_ms: u64,
    pub follow_redirects: bool,
    pub max_redirects: usize,
    pub insecure_skip_verify: bool,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
struct ParsedUrl {
    scheme: String,
    host: String,
    port: u16,
    explicit_port: bool,
    path_and_query: String,
}

impl ParsedUrl {
    fn origin_key(&self) -> String {
        format!("{}://{}:{}", self.scheme, self.host, self.port)
    }

    fn host_header(&self) -> String {
        let h = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let is_def = (self.scheme == "http" && self.port == 80)
            || (self.scheme == "https" && self.port == 443);
        if is_def {
            h
        } else {
            format!("{h}:{}", self.port)
        }
    }

    fn format_url(&self) -> String {
        let h = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let is_def = (self.scheme == "http" && self.port == 80)
            || (self.scheme == "https" && self.port == 443);
        if is_def && !self.explicit_port {
            format!("{}://{}{}", self.scheme, h, self.path_and_query)
        } else {
            format!(
                "{}://{}:{}{}",
                self.scheme, h, self.port, self.path_and_query
            )
        }
    }
}

fn parse_http_url(raw: &str) -> Result<ParsedUrl, String> {
    let s = raw.trim();
    let no_frag = match s.find('#') {
        Some(i) => &s[..i],
        None => s,
    };
    let (scheme_raw, rest) = no_frag
        .split_once("://")
        .ok_or_else(|| format!("URL に '://' がありません: {raw}"))?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!("未対応の URL スキームです: {scheme}"));
    }
    let (authority, path_q) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => match rest.find('?') {
            Some(qi) => (&rest[..qi], &rest[qi..]),
            None => (rest, "/"),
        },
    };
    let hostport = match authority.rfind('@') {
        Some(ai) => &authority[ai + 1..],
        None => authority,
    };
    let def_port = if scheme == "https" { 443 } else { 80 };
    let (host, port, explicit_port) = if let Some(inner) = hostport.strip_prefix('[') {
        let close = inner
            .find(']')
            .ok_or_else(|| "IPv6 ホストの ']' がありません".to_string())?;
        let h = inner[..close].to_ascii_lowercase();
        let tail = &inner[close + 1..];
        if tail.is_empty() {
            (h, def_port, false)
        } else if let Some(ps) = tail.strip_prefix(':') {
            let p: u16 = ps
                .parse()
                .map_err(|_| format!("不正なポート番号です: {ps}"))?;
            if p == 0 {
                return Err("ポート番号 0 は無効です".into());
            }
            (h, p, true)
        } else {
            return Err(format!("不正なホスト指定です: {hostport}"));
        }
    } else if let Some((h, ps)) = hostport.split_once(':') {
        let p: u16 = ps
            .parse()
            .map_err(|_| format!("不正なポート番号です: {ps}"))?;
        if p == 0 {
            return Err("ポート番号 0 は無効です".into());
        }
        (h.to_ascii_lowercase(), p, true)
    } else {
        (hostport.to_ascii_lowercase(), def_port, false)
    };
    if host.is_empty() || host.bytes().any(|b| b <= b' ') {
        return Err(format!("不正なホスト名です: {host}"));
    }
    let path_and_query = if path_q.starts_with('?') {
        format!("/{path_q}")
    } else if path_q.is_empty() {
        "/".into()
    } else {
        path_q.to_string()
    };
    Ok(ParsedUrl {
        scheme,
        host,
        port,
        explicit_port,
        path_and_query,
    })
}

fn resolve_redirect_url(base: &ParsedUrl, location: &str) -> Result<ParsedUrl, String> {
    let loc = location.trim();
    if loc.contains("://") {
        return parse_http_url(loc);
    }
    if loc.starts_with("//") {
        return parse_http_url(&format!("{}:{loc}", base.scheme));
    }
    let loc_no_frag = match loc.find('#') {
        Some(i) => &loc[..i],
        None => loc,
    };
    if loc_no_frag.is_empty() {
        return Ok(base.clone());
    }
    if loc_no_frag.starts_with('?') {
        let base_path = base.path_and_query.split('?').next().unwrap_or("/");
        let mut next = base.clone();
        next.path_and_query = format!("{base_path}{loc_no_frag}");
        return Ok(next);
    }
    let merged = if loc_no_frag.starts_with('/') {
        normalize_rel_path(loc_no_frag)
    } else {
        let base_path = base.path_and_query.split('?').next().unwrap_or("/");
        let dir_end = base_path.rfind('/').map_or(1, |i| i + 1);
        normalize_rel_path(&format!("{}{loc_no_frag}", &base_path[..dir_end]))
    };
    let mut next = base.clone();
    next.path_and_query = merged;
    Ok(next)
}

fn normalize_rel_path(pq: &str) -> String {
    let (path, q_opt) = match pq.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (pq, None),
    };
    let trailing = path.len() > 1 && path.ends_with('/');
    let mut stack: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            s => stack.push(s),
        }
    }
    let mut out = if stack.is_empty() {
        "/".to_string()
    } else {
        let mut s = format!("/{}", stack.join("/"));
        if trailing {
            s.push('/');
        }
        s
    };
    if let Some(q) = q_opt {
        out.push('?');
        out.push_str(q);
    }
    out
}

pub fn send_http(req: &HttpRequest) -> Result<HttpResponse, String> {
    let mut method = req.method.clone();
    let mut cur_url = parse_http_url(&req.url)?;
    let mut headers = req.headers.clone();
    let mut body = req.body.clone();
    let timeout = Duration::from_millis(if req.timeout_ms > 0 {
        req.timeout_ms
    } else {
        30_000
    });

    let mut hops = 0usize;
    loop {
        let (status, resp_headers, resp_body) = send_once(
            &method,
            &cur_url,
            &headers,
            &body,
            timeout,
            req.insecure_skip_verify,
        )?;
        let is_redir = matches!(status, 301 | 302 | 303 | 307 | 308);
        let loc_opt = resp_headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("location"))
            .map(|(_, v)| v.as_str());

        if !req.follow_redirects || !is_redir || loc_opt.is_none() {
            return Ok(HttpResponse {
                status,
                url: cur_url.format_url(),
                headers: resp_headers,
                body: resp_body,
            });
        }
        if hops >= req.max_redirects {
            return Err(format!(
                "リダイレクト回数が上限 ({}) を超えました",
                req.max_redirects
            ));
        }
        let next_url = resolve_redirect_url(&cur_url, loc_opt.unwrap())?;
        if next_url.origin_key() != cur_url.origin_key() {
            headers.retain(|(k, _)| {
                !k.eq_ignore_ascii_case("authorization") && !k.eq_ignore_ascii_case("cookie")
            });
        }
        if status == 303 || ((status == 301 || status == 302) && method == "POST") {
            method = "GET".into();
            body.clear();
            headers.retain(|(k, _)| {
                !k.eq_ignore_ascii_case("content-type") && !k.eq_ignore_ascii_case("content-length")
            });
        }
        cur_url = next_url;
        hops += 1;
    }
}

type RawHttpParts = (u16, Vec<(String, String)>, Vec<u8>);

fn send_once(
    method: &str,
    u: &ParsedUrl,
    headers: &[(String, String)],
    body: &[u8],
    timeout: Duration,
    insecure_skip_verify: bool,
) -> Result<RawHttpParts, String> {
    let addr_target = if u.host.contains(':') {
        format!("[{}]:{}", u.host, u.port)
    } else {
        format!("{}:{}", u.host, u.port)
    };
    let addrs: Vec<_> = addr_target
        .to_socket_addrs()
        .map_err(|e| format!("DNS 名前解決エラー ({}): {e}", u.host))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("ホスト {} のアドレスが見つかりません", u.host));
    }

    let mut last_err = String::new();
    let mut tcp_opt = None;
    for sa in addrs {
        match TcpStream::connect_timeout(&sa, timeout) {
            Ok(s) => {
                let _ = s.set_read_timeout(Some(timeout));
                let _ = s.set_write_timeout(Some(timeout));
                let _ = s.set_nodelay(true);
                tcp_opt = Some(s);
                break;
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    let tcp = tcp_opt.ok_or_else(|| format!("TCP 接続失敗 ({}): {last_err}", u.host))?;

    let req_bytes = build_http11_wire_request(method, u, headers, body)?;

    if u.scheme == "https" {
        let mut tls = Tls13Stream::connect_client(tcp, &u.host, insecure_skip_verify)?;
        tls.write_all(&req_bytes)
            .and_then(|_| tls.flush())
            .map_err(|e| format!("HTTPS リクエスト送信失敗: {e}"))?;
        let res = read_http11_response(&mut tls, method == "HEAD");
        tls.send_close_notify();
        res
    } else {
        let mut tcp = tcp;
        tcp.write_all(&req_bytes)
            .and_then(|_| tcp.flush())
            .map_err(|e| format!("HTTP リクエスト送信失敗: {e}"))?;
        read_http11_response(&mut tcp, method == "HEAD")
    }
}

fn build_http11_wire_request(
    method: &str,
    u: &ParsedUrl,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<Vec<u8>, String> {
    let mut wire = Vec::with_capacity(256 + body.len());
    wire.extend_from_slice(format!("{method} {} HTTP/1.1\r\n", u.path_and_query).as_bytes());

    let mut has_host = false;
    let mut has_ua = false;
    let mut has_ae = false;
    for (k, v) in headers {
        if k.bytes().any(|b| b == b'\r' || b == b'\n')
            || v.bytes().any(|b| b == b'\r' || b == b'\n')
        {
            return Err("HTTP ヘッダに改行文字 (CR/LF) は含められません".into());
        }
        if k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case("connection") {
            continue;
        }
        if k.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        if k.eq_ignore_ascii_case("user-agent") {
            has_ua = true;
        }
        if k.eq_ignore_ascii_case("accept-encoding") {
            has_ae = true;
        }
        wire.extend_from_slice(k.as_bytes());
        wire.extend_from_slice(b": ");
        wire.extend_from_slice(v.as_bytes());
        wire.extend_from_slice(b"\r\n");
    }
    if !has_host {
        wire.extend_from_slice(format!("Host: {}\r\n", u.host_header()).as_bytes());
    }
    if !has_ua {
        wire.extend_from_slice(b"User-Agent: hibana/0.5\r\n");
    }
    if !has_ae {
        wire.extend_from_slice(b"Accept-Encoding: identity\r\n");
    }
    wire.extend_from_slice(b"Connection: close\r\n");
    if !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
        wire.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    wire.extend_from_slice(b"\r\n");
    if !body.is_empty() && method != "GET" && method != "HEAD" {
        wire.extend_from_slice(body);
    }
    Ok(wire)
}

fn read_crlf_line<R: BufRead>(r: &mut R) -> Result<String, String> {
    let mut raw = Vec::new();
    let n = r
        .read_until(b'\n', &mut raw)
        .map_err(|e| format!("HTTP レスポンス読み取りエラー: {e}"))?;
    if n == 0 {
        return Err("HTTP レスポンスヘッダ受信前に接続が閉じられました".into());
    }
    while matches!(raw.last(), Some(b'\r' | b'\n')) {
        raw.pop();
    }
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn read_http11_response<R: Read>(io: &mut R, is_head: bool) -> Result<RawHttpParts, String> {
    let mut br = BufReader::new(io);
    let (status, headers) = loop {
        let status_line = read_crlf_line(&mut br)?;
        let mut parts = status_line.splitn(3, ' ');
        let proto = parts.next().unwrap_or("");
        if !proto.starts_with("HTTP/1.") {
            return Err(format!("不正な HTTP ステータス行です: {status_line}"));
        }
        let code_str = parts.next().unwrap_or("");
        let status: u16 = code_str
            .parse()
            .map_err(|_| format!("不正な HTTP ステータスコードです: {code_str}"))?;
        if !(100..=599).contains(&status) {
            return Err(format!("範囲外の HTTP ステータスコードです: {status}"));
        }

        let mut hs = Vec::new();
        loop {
            let line = read_crlf_line(&mut br)?;
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                hs.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
        if (100..200).contains(&status) && status != 101 {
            continue;
        }
        break (status, hs);
    };

    if is_head || (100..200).contains(&status) || status == 204 || status == 304 {
        return Ok((status, headers, Vec::new()));
    }

    let is_chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    if is_chunked {
        let body = read_chunked_body(&mut br)?;
        return Ok((status, headers, body));
    }

    if let Some((_, cl_str)) = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
    {
        let n: usize = cl_str
            .trim()
            .parse()
            .map_err(|_| format!("不正な Content-Length です: {cl_str}"))?;
        let mut body = vec![0u8; n];
        br.read_exact(&mut body)
            .map_err(|e| format!("HTTP ボディ受信エラー: {e}"))?;
        return Ok((status, headers, body));
    }

    let mut body = Vec::new();
    br.read_to_end(&mut body)
        .map_err(|e| format!("HTTP ボディ読み取りエラー: {e}"))?;
    Ok((status, headers, body))
}

fn read_chunked_body<R: BufRead>(br: &mut R) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let size_line = read_crlf_line(br)?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| format!("不正な chunked サイズ行です: {size_line}"))?;
        if chunk_len == 0 {
            loop {
                let trailer = read_crlf_line(br)?;
                if trailer.is_empty() {
                    break;
                }
            }
            return Ok(out);
        }
        let prev = out.len();
        out.resize(prev + chunk_len, 0);
        br.read_exact(&mut out[prev..])
            .map_err(|e| format!("chunked データ受信エラー: {e}"))?;
        let mut crlf = [0u8; 2];
        br.read_exact(&mut crlf)
            .map_err(|e| format!("chunked 終端 CRLF 受信エラー: {e}"))?;
    }
}
