//! 埋め込み HTTP / HTTPS クライアント標準ライブラリ（`std::http`）。

pub const STD_HTTP_SOURCE: &str = r#"
use std -> { Option, Result, Pair, Eq, Display, trim, to_utf8_bytes, from_utf8_bytes }
use std::crypto -> { base64_encode }
use std::url -> { ascii_lower, build_query }

pub type Byte = int[b -> 0 <= b && b <= 255]
pub type StatusCode = int[s -> 100 <= s && s <= 599]
pub type TimeoutMs = int[t -> t >= 0]
pub type RedirectLimit = int[n -> 0 <= n && n <= 20]

pub enum Method {
    Get,
    Head,
    Post,
    Put,
    Delete,
    Patch,
    Options,
}

pub struct Header {
    name: String,
    value: String,
}

pub struct Request {
    method: Method,
    url: String,
    headers: Vec<Header>,
    body: Vec<Byte>,
    timeout_ms: TimeoutMs,
    follow_redirects: bool,
    max_redirects: RedirectLimit,
    insecure_skip_verify: bool,
}

pub struct Response {
    status: StatusCode,
    url: String,
    headers: Vec<Header>,
    body: Vec<Byte>,
}

pub capability Http {
    fn send(req: Request) -> Result<Response, String> with {}
}

pub fn method_name(m: Method) -> String with {} {
    match m {
        Method::Get -> 'GET',
        Method::Head -> 'HEAD',
        Method::Post -> 'POST',
        Method::Put -> 'PUT',
        Method::Delete -> 'DELETE',
        Method::Patch -> 'PATCH',
        Method::Options -> 'OPTIONS',
    }
}

pub fn parse_method(s: String) -> Option<Method> with {} {
    let low = ascii_lower(trim(s))
    if low == 'get' {
        Some(Method::Get)
    } else if low == 'head' {
        Some(Method::Head)
    } else if low == 'post' {
        Some(Method::Post)
    } else if low == 'put' {
        Some(Method::Put)
    } else if low == 'delete' {
        Some(Method::Delete)
    } else if low == 'patch' {
        Some(Method::Patch)
    } else if low == 'options' {
        Some(Method::Options)
    } else {
        None
    }
}

impl Eq for Method {
    fn eq(self, other: Method) -> bool {
        method_name(self) == method_name(other)
    }
}

impl Display for Method {
    fn to_string(self) -> String {
        method_name(self)
    }
}

pub fn Header::new(name: String, value: String) -> Header with {} {
    Header { name: name, value: value }
}

impl Eq for Header {
    fn eq(self, other: Header) -> bool {
        self.name == other.name && self.value == other.value
    }
}

impl Display for Header {
    fn to_string(self) -> String {
        `{self.name}: {self.value}`
    }
}

pub fn headers_find(headers: Vec<Header>, name: String) -> Option<String> with {} {
    let needle = ascii_lower(name)
    for h in headers {
        if ascii_lower(h.name) == needle {
            return Some(h.value)
        }
    }
    None
}

pub fn headers_find_all(headers: Vec<Header>, name: String) -> Vec<String> with {} {
    let needle = ascii_lower(name)
    let mut out: Vec<String> = []
    for h in headers {
        if ascii_lower(h.name) == needle {
            out = push(out, h.value)
        }
    }
    out
}

pub fn headers_has(headers: Vec<Header>, name: String) -> bool with {} {
    match headers_find(headers, name) {
        Some(_) -> true,
        None -> false,
    }
}

pub fn Request::new(method: Method, url: String) -> Request with {} {
    let hs: Vec<Header> = []
    let bs: Vec<Byte> = []
    Request {
        method: method,
        url: url,
        headers: hs,
        body: bs,
        timeout_ms: 30000,
        follow_redirects: true,
        max_redirects: 5,
        insecure_skip_verify: false,
    }
}

pub fn Request::get(url: String) -> Request with {} {
    Request::new(Method::Get, url)
}

pub fn Request::head(url: String) -> Request with {} {
    Request::new(Method::Head, url)
}

pub fn Request::post(url: String) -> Request with {} {
    Request::new(Method::Post, url)
}

pub fn Request::put(url: String) -> Request with {} {
    Request::new(Method::Put, url)
}

pub fn Request::patch(url: String) -> Request with {} {
    Request::new(Method::Patch, url)
}

pub fn Request::delete(url: String) -> Request with {} {
    Request::new(Method::Delete, url)
}

pub fn header(req: Request, name: String, value: String) -> Request with {} {
    let target = ascii_lower(name)
    let mut next: Vec<Header> = []
    let mut replaced = false
    for h in req.headers {
        if ascii_lower(h.name) == target {
            if !replaced {
                next = push(next, Header { name: name, value: value })
                replaced = true
            }
        } else {
            next = push(next, h)
        }
    }
    if !replaced {
        next = push(next, Header { name: name, value: value })
    }
    Request {
        method: req.method,
        url: req.url,
        headers: next,
        body: req.body,
        timeout_ms: req.timeout_ms,
        follow_redirects: req.follow_redirects,
        max_redirects: req.max_redirects,
        insecure_skip_verify: req.insecure_skip_verify,
    }
}

pub fn append_header(req: Request, name: String, value: String) -> Request with {} {
    Request {
        method: req.method,
        url: req.url,
        headers: push(req.headers, Header { name: name, value: value }),
        body: req.body,
        timeout_ms: req.timeout_ms,
        follow_redirects: req.follow_redirects,
        max_redirects: req.max_redirects,
        insecure_skip_verify: req.insecure_skip_verify,
    }
}

pub fn remove_header(req: Request, name: String) -> Request with {} {
    let target = ascii_lower(name)
    let mut next: Vec<Header> = []
    for h in req.headers {
        if ascii_lower(h.name) != target {
            next = push(next, h)
        }
    }
    Request {
        method: req.method,
        url: req.url,
        headers: next,
        body: req.body,
        timeout_ms: req.timeout_ms,
        follow_redirects: req.follow_redirects,
        max_redirects: req.max_redirects,
        insecure_skip_verify: req.insecure_skip_verify,
    }
}

pub fn bearer_auth(req: Request, token: String) -> Request with {} {
    header(req, 'Authorization', 'Bearer ' + token)
}

pub fn basic_auth(req: Request, username: String, password: String) -> Request with {} {
    let creds = base64_encode(to_utf8_bytes(username + ':' + password))
    header(req, 'Authorization', 'Basic ' + creds)
}

pub fn user_agent(req: Request, ua: String) -> Request with {} {
    header(req, 'User-Agent', ua)
}

pub fn content_type(req: Request, mime: String) -> Request with {} {
    header(req, 'Content-Type', mime)
}

pub fn accept(req: Request, mime: String) -> Request with {} {
    header(req, 'Accept', mime)
}

pub fn bytes_body(req: Request, body: Vec<Byte>) -> Request with {} {
    Request {
        method: req.method,
        url: req.url,
        headers: req.headers,
        body: body,
        timeout_ms: req.timeout_ms,
        follow_redirects: req.follow_redirects,
        max_redirects: req.max_redirects,
        insecure_skip_verify: req.insecure_skip_verify,
    }
}

pub fn text_body(req: Request, text: String) -> Request with {} {
    let r = if headers_has(req.headers, 'content-type') {
        req
    } else {
        header(req, 'Content-Type', 'text/plain; charset=utf-8')
    }
    bytes_body(r, to_utf8_bytes(text))
}

pub fn json_body(req: Request, json_text: String) -> Request with {} {
    let r1 = if headers_has(req.headers, 'content-type') {
        req
    } else {
        header(req, 'Content-Type', 'application/json; charset=utf-8')
    }
    let r2 = if headers_has(r1.headers, 'accept') {
        r1
    } else {
        header(r1, 'Accept', 'application/json')
    }
    bytes_body(r2, to_utf8_bytes(json_text))
}

pub fn form_body(req: Request, params: Vec<Pair<String, String>>) -> Request with {} {
    let r = header(req, 'Content-Type', 'application/x-www-form-urlencoded')
    bytes_body(r, to_utf8_bytes(build_query(params)))
}

pub fn timeout(req: Request, ms: TimeoutMs) -> Request with {} {
    Request {
        method: req.method,
        url: req.url,
        headers: req.headers,
        body: req.body,
        timeout_ms: ms,
        follow_redirects: req.follow_redirects,
        max_redirects: req.max_redirects,
        insecure_skip_verify: req.insecure_skip_verify,
    }
}

pub fn no_redirects(req: Request) -> Request with {} {
    Request {
        method: req.method,
        url: req.url,
        headers: req.headers,
        body: req.body,
        timeout_ms: req.timeout_ms,
        follow_redirects: false,
        max_redirects: 0,
        insecure_skip_verify: req.insecure_skip_verify,
    }
}

pub fn max_redirects(req: Request, limit: RedirectLimit) -> Request with {} {
    Request {
        method: req.method,
        url: req.url,
        headers: req.headers,
        body: req.body,
        timeout_ms: req.timeout_ms,
        follow_redirects: limit > 0,
        max_redirects: limit,
        insecure_skip_verify: req.insecure_skip_verify,
    }
}

pub fn with_insecure_skip_verify(req: Request, skip: bool) -> Request with {} {
    Request {
        method: req.method,
        url: req.url,
        headers: req.headers,
        body: req.body,
        timeout_ms: req.timeout_ms,
        follow_redirects: req.follow_redirects,
        max_redirects: req.max_redirects,
        insecure_skip_verify: skip,
    }
}

pub fn Request::header(req: Request, name: String, value: String) -> Request with {} {
    header(req, name, value)
}
pub fn Request::append_header(req: Request, name: String, value: String) -> Request with {} {
    append_header(req, name, value)
}
pub fn Request::remove_header(req: Request, name: String) -> Request with {} {
    remove_header(req, name)
}
pub fn Request::bearer_auth(req: Request, token: String) -> Request with {} {
    bearer_auth(req, token)
}
pub fn Request::basic_auth(req: Request, username: String, password: String) -> Request with {} {
    basic_auth(req, username, password)
}
pub fn Request::user_agent(req: Request, ua: String) -> Request with {} {
    user_agent(req, ua)
}
pub fn Request::content_type(req: Request, mime: String) -> Request with {} {
    content_type(req, mime)
}
pub fn Request::accept(req: Request, mime: String) -> Request with {} {
    accept(req, mime)
}
pub fn Request::bytes_body(req: Request, body: Vec<Byte>) -> Request with {} {
    bytes_body(req, body)
}
pub fn Request::text_body(req: Request, text: String) -> Request with {} {
    text_body(req, text)
}
pub fn Request::json_body(req: Request, json_text: String) -> Request with {} {
    json_body(req, json_text)
}
pub fn Request::form_body(req: Request, params: Vec<Pair<String, String>>) -> Request with {} {
    form_body(req, params)
}
pub fn Request::timeout(req: Request, ms: TimeoutMs) -> Request with {} {
    timeout(req, ms)
}
pub fn Request::no_redirects(req: Request) -> Request with {} {
    no_redirects(req)
}
pub fn Request::max_redirects(req: Request, limit: RedirectLimit) -> Request with {} {
    max_redirects(req, limit)
}
pub fn Request::with_insecure_skip_verify(req: Request, skip: bool) -> Request with {} {
    with_insecure_skip_verify(req, skip)
}

pub fn Response::with_status(status: StatusCode, body_text: String) -> Response with {} {
    let hs: Vec<Header> = [Header { name: 'content-type', value: 'text/plain; charset=utf-8' }]
    Response {
        status: status,
        url: '',
        headers: hs,
        body: to_utf8_bytes(body_text),
    }
}

pub fn Response::ok_text(body_text: String) -> Response with {} {
    Response::with_status(200, body_text)
}

pub fn is_success(res: Response) -> bool with {} {
    200 <= res.status && res.status <= 299
}

pub fn is_redirect(res: Response) -> bool with {} {
    300 <= res.status && res.status <= 399
}

pub fn is_client_error(res: Response) -> bool with {} {
    400 <= res.status && res.status <= 499
}

pub fn is_server_error(res: Response) -> bool with {} {
    500 <= res.status && res.status <= 599
}

pub fn header_get(res: Response, name: String) -> Option<String> with {} {
    headers_find(res.headers, name)
}

pub fn header_get_all(res: Response, name: String) -> Vec<String> with {} {
    headers_find_all(res.headers, name)
}

pub fn header_has(res: Response, name: String) -> bool with {} {
    headers_has(res.headers, name)
}

pub fn header_of(res: Response, name: String) -> Option<String> with {} {
    headers_find(res.headers, name)
}

pub fn headers_of(res: Response, name: String) -> Vec<String> with {} {
    headers_find_all(res.headers, name)
}

pub fn text(res: Response) -> Result<String, String> with {} {
    from_utf8_bytes(res.body)
}

pub fn ensure_success(res: Response) -> Result<Response, String> with {} {
    if is_success(res) {
        Ok(res)
    } else {
        Err(`HTTP ステータスエラー: {res.status} ({res.url})`)
    }
}

pub fn Response::is_success(res: Response) -> bool with {} {
    is_success(res)
}
pub fn Response::is_redirect(res: Response) -> bool with {} {
    is_redirect(res)
}
pub fn Response::is_client_error(res: Response) -> bool with {} {
    is_client_error(res)
}
pub fn Response::is_server_error(res: Response) -> bool with {} {
    is_server_error(res)
}
pub fn Response::header_get(res: Response, name: String) -> Option<String> with {} {
    header_get(res, name)
}
pub fn Response::header_get_all(res: Response, name: String) -> Vec<String> with {} {
    header_get_all(res, name)
}
pub fn Response::header_has(res: Response, name: String) -> bool with {} {
    header_has(res, name)
}
pub fn Response::text(res: Response) -> Result<String, String> with {} {
    text(res)
}
pub fn Response::ensure_success(res: Response) -> Result<Response, String> with {} {
    ensure_success(res)
}

pub fn send(req: Request) -> Result<Response, String> with Http {
    Http::send(req)
}

pub fn get(url: String) -> Result<Response, String> with Http {
    Http::send(Request::get(url))
}

pub fn get_text(url: String) -> Result<String, String> with Http {
    let res = Http::send(Request::get(url))?
    let ok_res = ensure_success(res)?
    text(ok_res)
}

pub fn head(url: String) -> Result<Response, String> with Http {
    Http::send(Request::head(url))
}

pub fn post_text(url: String, mime: String, body: String) -> Result<Response, String> with Http {
    Http::send(bytes_body(header(Request::post(url), 'Content-Type', mime), to_utf8_bytes(body)))
}

pub fn post_json(url: String, json_text: String) -> Result<Response, String> with Http {
    Http::send(json_body(Request::post(url), json_text))
}

pub fn post_form(url: String, params: Vec<Pair<String, String>>) -> Result<Response, String> with Http {
    Http::send(form_body(Request::post(url), params))
}
"#;
