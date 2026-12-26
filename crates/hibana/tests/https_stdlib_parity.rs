//! Hibana v0.5 HTTPS / HTTP / URL / Crypto 標準ライブラリ統合検証スイート:
//! 1. `std::crypto` RFC テストベクタ（SHA-256/384/512, HMAC-SHA256, HKDF-SHA256, Base64/Base64URL, Hex, 定数時間比較, ビット・wrapping 演算）の 4 バックエンド完全一致
//! 2. `std::url` RFC 3986 解析・相対 URL 解決・クエリ/パーセント符号化の 4 バックエンド完全一致
//! 3. `std::http::Http` ケイパビリティ差し替え（`with Http` モック）の 4 バックエンド（WASM 含む）完全一致＋WASM 未処理 `Http` のコンパイル時拒否
//! 4. ローカルループバック HTTP/1.1 実通信（GET, POST JSON, chunked 復号, 302 リダイレクト, 異オリジン `Authorization` 剥離）の Eval / Node.js / Linux 静的 ELF64 一致
//! 5. ローカルループバック HTTPS (TLS 1.3 + X.509 P-256) 実通信（信頼済み CA 成功・未信頼 CA 拒否・`with_insecure_skip_verify(true)` 許可・SAN ホスト名不一致拒否）の Eval / Node.js / Linux 静的 ELF64 一致
//! 6. Windows `PE32+` (`.exe`) マルチ DLL `.idata`（`KERNEL32.dll` + `WINHTTP.dll`）と `objdump -p` / `-d` 検証

mod common;

use hibana::net::tls13::Tls13Stream;
use hibana::net::x509::generate_test_ca_and_server_cert;
use hibana::{TargetOs, emit_wasm_main_runner_mjs};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hibana_https_parity_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_node_with_env(
    dir: &Path,
    filename: &str,
    code: &str,
    envs: &[(&str, &str)],
) -> (bool, String, String) {
    let script = dir.join(filename);
    fs::write(&script, code).expect("write node script");
    let mut cmd = Command::new("node");
    cmd.arg(&script).current_dir(dir);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run node");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn assert_four_backends_stdout(tag: &str, src: &str, want_out: &str) {
    let ev = hibana::eval(src).unwrap_or_else(|e| panic!("[{tag}] eval failed: {e}"));
    assert_eq!(ev.stdout, want_out, "[{tag}] eval stdout mismatch");

    let dir = make_temp_dir(tag);
    let js = hibana::to_js(src).unwrap_or_else(|e| panic!("[{tag}] to_js failed: {e}"));
    let (js_ok, js_out, js_err) = run_node_with_env(&dir, "app.mjs", &js, &[]);
    assert!(js_ok, "[{tag}] JS failed: {js_err}");
    assert_eq!(js_out, want_out, "[{tag}] JS stdout mismatch");

    let wasm = hibana::to_wasm(src).unwrap_or_else(|e| panic!("[{tag}] to_wasm failed: {e}"));
    fs::write(dir.join("app.wasm"), &wasm).expect("write app.wasm");
    let runner = emit_wasm_main_runner_mjs("./app.wasm");
    let (wasm_ok, wasm_out, wasm_err) = run_node_with_env(&dir, "run_wasm.mjs", &runner, &[]);
    assert!(wasm_ok, "[{tag}] WASM failed: {wasm_err}");
    assert_eq!(wasm_out, want_out, "[{tag}] WASM stdout mismatch");

    let native_run = common::compile_both_and_run_host_native(&dir, "app", src, None, &[]);
    let _ = fs::remove_dir_all(&dir);
    if let Some((nat_ok, nat_code, nat_out, nat_err)) = native_run {
        assert!(
            nat_ok,
            "[{tag}] Native failed (code={nat_code:?}): {nat_err}"
        );
        assert_eq!(nat_out, want_out, "[{tag}] Native stdout mismatch");
    }
}

#[test]
fn std_crypto_rfc_vectors_four_backends_parity() {
    let src = r#"
use std -> {
    to_utf8_bytes, from_utf8_bytes, bit_and, bit_or, bit_xor, bit_not,
    bit_shl, bit_shr, bit_sar, wrapping_add, wrapping_sub, wrapping_mul, u8_mask
}
use std::crypto -> {
    hex_encode, hex_decode, base64_encode, base64_decode, base64url_encode, base64url_decode,
    sha256_hex, sha384, sha512, hmac_sha256_hex, hkdf_sha256, constant_time_eq, constant_time_eq_str
}

fn main() {
    println(sha256_hex(''))
    println(sha256_hex('abc'))
    println(sha256_hex('abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq'))
    println(hex_encode(sha384(to_utf8_bytes('abc'))))
    println(hex_encode(sha512(to_utf8_bytes('abc'))))
    println(hmac_sha256_hex('Jefe', 'what do ya want for nothing?'))

    let ikm = hex_decode('0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b').unwrap()
    let salt = hex_decode('000102030405060708090a0b0c').unwrap()
    let info = hex_decode('f0f1f2f3f4f5f6f7f8f9').unwrap()
    let okm = hkdf_sha256(ikm, salt, info, 42)
    println(hex_encode(okm))

    let b64 = base64_encode(to_utf8_bytes('hibana+https/stdlib?v=0.5'))
    let b64u = base64url_encode(to_utf8_bytes('hibana+https/stdlib?v=0.5'))
    println(b64)
    println(b64u)
    println(from_utf8_bytes(base64_decode(b64).unwrap()).unwrap())
    println(from_utf8_bytes(base64url_decode(b64u).unwrap()).unwrap())

    let neg = -16
    println(`{neg.bit_sar(2)},{(-1).bit_shr(60)},{0x1ff.u8_mask()},{constant_time_eq_str('abc', 'abc')},{constant_time_eq_str('abc', 'abd')}`)
}
"#;
    let want = concat!(
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n",
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1\n",
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7\n",
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f\n",
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843\n",
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865\n",
        "aGliYW5hK2h0dHBzL3N0ZGxpYj92PTAuNQ==\n",
        "aGliYW5hK2h0dHBzL3N0ZGxpYj92PTAuNQ\n",
        "hibana+https/stdlib?v=0.5\n",
        "hibana+https/stdlib?v=0.5\n",
        "-4,15,255,true,false\n",
    );
    assert_four_backends_stdout("crypto_rfc", src, want);
}

#[test]
fn std_url_parsing_resolution_and_query_four_backends_parity() {
    let src = r#"
use std -> { Pair }
use std::url -> {
    Url, effective_port, origin, host_header_value, request_target, format, resolve,
    encode_component, decode_component, parse_query, build_query, query_get, with_query_params
}

fn main() {
    let u = Url::parse('https://Example.COM:8443/a/b/index.html?x=1&msg=hello%20world#sec').unwrap()
    println(`{u.scheme}|{u.host}|{effective_port(u).unwrap()}|{origin(u)}|{host_header_value(u)}|{request_target(u)}`)

    let r1 = resolve(u, '../c/item.json?k=2').unwrap()
    let r2 = resolve(u, '/root').unwrap()
    let r3 = resolve(u, '//cdn.example.org/app.js').unwrap()
    println(format(r1))
    println(format(r2))
    println(format(r3))

    let v6 = Url::parse('https://[2001:db8::1]/v1').unwrap()
    println(`{v6.host}|{effective_port(v6).unwrap()}|{host_header_value(v6)}|{format(v6)}`)

    let enc = encode_component('川越 100%&?')
    println(enc)
    println(decode_component(enc).unwrap())

    let qs = parse_query('?a=1&b=hello+world&tag=%E7%81%AB%E8%8A%B1').unwrap()
    println(`{query_get(qs, 'b').unwrap()}|{query_get(qs, 'tag').unwrap()}`)
    let updated = with_query_params(r2, [Pair::new('q', 'a b'), Pair::new('page', '2')])
    println(format(updated))
}
"#;
    let want = concat!(
        "https|example.com|8443|https://example.com:8443|example.com:8443|/a/b/index.html?x=1&msg=hello%20world\n",
        "https://example.com:8443/a/c/item.json?k=2\n",
        "https://example.com:8443/root\n",
        "https://cdn.example.org/app.js\n",
        "2001:db8::1|443|[2001:db8::1]|https://[2001:db8::1]/v1\n",
        "%E5%B7%9D%E8%B6%8A%20100%25%26%3F\n",
        "川越 100%&?\n",
        "hello world|火花\n",
        "https://example.com:8443/root?q=a+b&page=2\n",
    );
    assert_four_backends_stdout("url_rfc3986", src, want);
}

#[test]
fn std_http_mock_capability_works_in_wasm_and_unhandled_rejected() {
    let mock_src = r#"
use std -> { from_utf8_bytes }
use std::http -> {
    Http, Request, Response, Header, post_json, header_get, text, is_success, method_name
}

fn main() {
    let out = with Http {
        send(req) -> {
            let auth = if len(req.headers) > 0 {
                let h = req.headers[0]
                `{h.name}={h.value}`
            } else {
                ''
            }
            let body_s = from_utf8_bytes(req.body).unwrap_or('')
            let resp = Response::ok_text(`{method_name(req.method)}|{req.url}|{body_s}`)
            Ok(Response {
                status: 201,
                url: resp.url,
                headers: [Header::new('X-Mock', auth)],
                body: resp.body,
            })
        },
    } in {
        let req = Request::post('https://api.example.test/v1/items')
            .bearer_auth('tok-123')
            .json_body('{"ok":true}')
        let r = Http::send(req).unwrap()
        `{r.status}|{is_success(r)}|{header_get(r, 'x-mock').unwrap()}|{text(r).unwrap()}`
    }
    println(out)
}
"#;
    assert_four_backends_stdout(
        "http_mock_wasm",
        mock_src,
        "201|true|Authorization=Bearer tok-123|POST|https://api.example.test/v1/items|{\"ok\":true}\n",
    );

    let unhandled_src = r#"
use std::http -> { get_text }
fn main() {
    match get_text('https://example.com') {
        Ok(s) -> println(s),
        Err(e) -> println(e),
    }
}
"#;
    let wasm_err =
        hibana::to_wasm(unhandled_src).expect_err("WASM must reject unhandled root Http");
    assert!(
        wasm_err.to_string().contains("Http") || wasm_err.to_string().contains("効果"),
        "unexpected wasm error: {wasm_err}"
    );
}

struct ReadHttpReq {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn read_raw_http_req<R: Read>(stream: &mut R) -> Option<ReadHttpReq> {
    let mut br = BufReader::new(stream);
    let mut req_line = String::new();
    if br.read_line(&mut req_line).ok()? == 0 {
        return None;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let method = parts[0].to_string();
    let target = parts[1].to_string();
    let mut headers = Vec::new();
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        if br.read_line(&mut line).ok()? == 0 {
            break;
        }
        let t = line.trim_end_matches(['\r', '\n']);
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            let ks = k.trim().to_string();
            let vs = v.trim().to_string();
            if ks.eq_ignore_ascii_case("content-length") {
                content_len = vs.parse().unwrap_or(0);
            }
            headers.push((ks, vs));
        }
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        br.read_exact(&mut body).ok()?;
    }
    Some(ReadHttpReq {
        method,
        target,
        headers,
        body,
    })
}

#[test]
fn live_loopback_http11_parity_across_eval_js_and_linux_elf64() {
    let listener_a = TcpListener::bind("127.0.0.1:0").expect("bind server A");
    let port_a = listener_a.local_addr().unwrap().port();
    let listener_b = TcpListener::bind("127.0.0.1:0").expect("bind server B");
    let port_b = listener_b.local_addr().unwrap().port();

    let http_backends = if common::host_exec_target().is_some() {
        3
    } else {
        2
    };

    let srv_b = thread::spawn(move || {
        // active backends x 1 cross-origin redirect landing
        for _ in 0..http_backends {
            let (mut sock, _) = listener_b.accept().expect("accept B");
            let req = read_raw_http_req(&mut sock).expect("read B req");
            let has_auth = req
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("authorization"));
            let payload = format!("originB:auth={has_auth}");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            sock.write_all(resp.as_bytes()).unwrap();
        }
    });

    let srv_a = thread::spawn(move || {
        // active backends x 6 HTTP connections on A (hello, echo-json, chunked, redir-302 + /after-post, /cross)
        for _ in 0..(http_backends * 6) {
            let (mut sock, _) = listener_a.accept().expect("accept A");
            let req = read_raw_http_req(&mut sock).expect("read A req");
            let resp_bytes: Vec<u8> = match (req.method.as_str(), req.target.as_str()) {
                ("GET", "/hello?lang=hibana") => {
                    let body = "hello-hibana-v05";
                    format!(
                        "HTTP/1.1 200 OK\r\nX-Server: hibana-test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .into_bytes()
                }
                ("POST", "/echo-json") => {
                    let auth = req
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                        .map(|(_, v)| v.as_str())
                        .unwrap_or("none");
                    let body_s = String::from_utf8_lossy(&req.body);
                    let out = format!("{auth}|{body_s}");
                    format!(
                        "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                        out.len()
                    )
                    .into_bytes()
                }
                ("GET", "/chunked") => concat!(
                    "HTTP/1.1 200 OK\r\n",
                    "Transfer-Encoding: chunked\r\n",
                    "Connection: close\r\n\r\n",
                    "6;ext=1\r\nchunk-\r\n",
                    "a\r\nstream-ok!\r\n",
                    "0\r\nX-Trailer: done\r\n\r\n",
                )
                .as_bytes()
                .to_vec(),
                ("POST", "/redir-302") => concat!(
                    "HTTP/1.1 302 Found\r\n",
                    "Location: /after-post\r\n",
                    "Content-Length: 0\r\n",
                    "Connection: close\r\n\r\n",
                )
                .as_bytes()
                .to_vec(),
                ("GET", "/after-post") => {
                    let auth = req
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                        .map(|(_, v)| v.as_str())
                        .unwrap_or("none");
                    let out = format!("after-302:{}:{}:{auth}", req.method, req.body.len());
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                        out.len()
                    )
                    .into_bytes()
                }
                ("GET", "/cross") => format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port_b}/landing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .into_bytes(),
                other => panic!("unexpected HTTP request: {other:?}"),
            };
            sock.write_all(&resp_bytes).unwrap();
        }
    });

    let src = format!(
        r#"
use std::http -> {{ Request, send, get, get_text, post_json, header_get, text }}

fn main() {{
    let r1 = get('http://127.0.0.1:{port_a}/hello?lang=hibana').unwrap()
    println(`{{r1.status}}|{{header_get(r1, 'x-server').unwrap()}}|{{text(r1).unwrap()}}`)

    let r2 = send(
        Request::post('http://127.0.0.1:{port_a}/echo-json')
            .bearer_auth('tok-xyz')
            .json_body('{{"n":42}}')
    ).unwrap()
    println(`{{r2.status}}|{{text(r2).unwrap()}}`)

    println(get_text('http://127.0.0.1:{port_a}/chunked').unwrap())

    let r4 = send(
        Request::post('http://127.0.0.1:{port_a}/redir-302')
            .bearer_auth('same-origin-tok')
            .text_body('payload')
    ).unwrap()
    println(`{{r4.url}}|{{text(r4).unwrap()}}`)

    let r5 = send(
        Request::get('http://127.0.0.1:{port_a}/cross')
            .bearer_auth('secret-must-strip')
    ).unwrap()
    println(`{{r5.url}}|{{text(r5).unwrap()}}`)
}}
"#
    );

    let want = format!(
        concat!(
            "200|hibana-test|hello-hibana-v05\n",
            "201|Bearer tok-xyz|{{\"n\":42}}\n",
            "chunk-stream-ok!\n",
            "http://127.0.0.1:{port_a}/after-post|after-302:GET:0:Bearer same-origin-tok\n",
            "http://127.0.0.1:{port_b}/landing|originB:auth=false\n",
        ),
        port_a = port_a,
        port_b = port_b,
    );

    // 1. Eval
    let ev = hibana::eval(&src).expect("eval live http11");
    assert_eq!(ev.stdout, want, "eval http11 mismatch");

    // 2. JS (Node.js)
    let dir = make_temp_dir("live_http11");
    let js = hibana::to_js(&src).expect("to_js live http11");
    let (js_ok, js_out, js_err) = run_node_with_env(&dir, "http11.mjs", &js, &[]);
    assert!(js_ok, "node http11 failed: {js_err}");
    assert_eq!(js_out, want, "node http11 mismatch");

    // 3. Native (Linux Static ELF64 execution + Windows PE32+ cross-compile)
    let nat = common::compile_both_and_run_host_native(&dir, "http11", &src, None, &[]);
    let _ = fs::remove_dir_all(&dir);
    if let Some((nat_ok, nat_code, nat_out, nat_err)) = nat {
        assert!(
            nat_ok,
            "native http11 failed (code={nat_code:?}): {nat_err}"
        );
        assert_eq!(nat_out, want, "native http11 mismatch");
    }

    srv_a.join().expect("server A thread");
    srv_b.join().expect("server B thread");
}

#[test]
fn live_loopback_https_tls13_ca_and_san_verification_across_eval_js_and_linux_elf64() {
    let pki_good = generate_test_ca_and_server_cert(&["localhost"], &[[127, 0, 0, 1]])
        .expect("generate good PKI");
    let pki_other_ca = generate_test_ca_and_server_cert(&["localhost"], &[[127, 0, 0, 1]])
        .expect("generate untrusted CA");
    let pki_wrong_san = generate_test_ca_and_server_cert(&["wrong-host.invalid"], &[])
        .expect("generate wrong SAN PKI");

    let dir = make_temp_dir("live_tls13");
    let good_ca_path = dir.join("good_ca.pem");
    let other_ca_path = dir.join("other_ca.pem");
    let wrong_san_ca_path = dir.join("wrong_san_ca.pem");
    fs::write(&good_ca_path, &pki_good.ca_pem).unwrap();
    fs::write(&other_ca_path, &pki_other_ca.ca_pem).unwrap();
    fs::write(&wrong_san_ca_path, &pki_wrong_san.ca_pem).unwrap();

    let listener_good = TcpListener::bind("127.0.0.1:0").unwrap();
    let port_good = listener_good.local_addr().unwrap().port();
    let good_cert = Arc::new(pki_good.server_cert_der);
    let good_sec = Arc::new(pki_good.server_secret_p256);

    let tls_backends = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        3
    } else {
        2
    };

    // active TLS backends x 3 connections on listener_good (trusted OK, untrusted REJECT, skip_verify OK)
    let srv_good = {
        let cert = Arc::clone(&good_cert);
        let sec = Arc::clone(&good_sec);
        thread::spawn(move || {
            for _ in 0..(tls_backends * 3) {
                let (tcp, _) = listener_good.accept().expect("accept good TLS");
                // Untrusted client (e.g. Node OpenSSL or Hibana) may abort during handshake before application data
                if let Ok(mut tls) = Tls13Stream::accept_test_server(tcp, &cert, &sec)
                    && let Some(req) = read_raw_http_req(&mut tls)
                {
                    let body = format!("tls13-secure:{}", req.target);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nX-Tls: 1.3\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = tls.write_all(resp.as_bytes());
                    let _ = tls.flush();
                    tls.send_close_notify();
                }
            }
        })
    };

    let listener_bad_san = TcpListener::bind("127.0.0.1:0").unwrap();
    let port_bad_san = listener_bad_san.local_addr().unwrap().port();
    let bad_cert = Arc::new(pki_wrong_san.server_cert_der);
    let bad_sec = Arc::new(pki_wrong_san.server_secret_p256);

    // active TLS backends x 1 connection on listener_bad_san (SAN mismatch REJECT)
    let srv_bad_san = thread::spawn(move || {
        for _ in 0..tls_backends {
            let (tcp, _) = listener_bad_san.accept().expect("accept bad SAN TLS");
            if let Ok(mut tls) = Tls13Stream::accept_test_server(tcp, &bad_cert, &bad_sec)
                && read_raw_http_req(&mut tls).is_some()
            {
                let _ = tls.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nNO",
                );
                tls.send_close_notify();
            }
        }
    });

    // Program A: runs with SSL_CERT_FILE / NODE_EXTRA_CA_CERTS = good_ca.pem
    // Tests (1) trusted CA -> Ok("200|1.3|tls13-secure:/ok")
    let src_trusted = format!(
        r#"
use std::http -> {{ get, header_get, text }}
fn main() {{
    let r = get('https://localhost:{port_good}/ok').unwrap()
    println(`{{r.status}}|{{header_get(r, 'x-tls').unwrap()}}|{{text(r).unwrap()}}`)
}}
"#
    );

    // Program B: runs with SSL_CERT_FILE / NODE_EXTRA_CA_CERTS = other_ca.pem (untrusted!)
    // Tests (2) default strict verify -> Err, AND (3) with_insecure_skip_verify(true) -> Ok
    let src_untrusted_and_skip = format!(
        r#"
use std::http -> {{ Request, send, text }}
fn main() {{
    let strict_res = send(Request::get('https://localhost:{port_good}/untrusted'))
    println(`strict_err={{strict_res.is_err()}}`)
    let skip_res = send(Request::get('https://localhost:{port_good}/skip-ok').with_insecure_skip_verify(true)).unwrap()
    println(`skip={{skip_res.status}}|{{text(skip_res).unwrap()}}`)
}}
"#
    );

    // Program C: runs with SSL_CERT_FILE / NODE_EXTRA_CA_CERTS = wrong_san_ca.pem (CA is trusted, but SAN is wrong-host.invalid!)
    // Tests (4) SAN hostname mismatch -> Err
    let src_wrong_san = format!(
        r#"
use std::http -> {{ get }}
fn main() {{
    let r = get('https://localhost:{port_bad_san}/san-check')
    println(`san_err={{r.is_err()}}`)
}}
"#
    );

    let hibana_bin = env!("CARGO_BIN_EXE_hibana");

    for (case_name, src, ca_file, want_out) in [
        (
            "tls_trusted",
            &src_trusted,
            &good_ca_path,
            "200|1.3|tls13-secure:/ok\n",
        ),
        (
            "tls_untrusted_and_skip",
            &src_untrusted_and_skip,
            &other_ca_path,
            "strict_err=true\nskip=200|tls13-secure:/skip-ok\n",
        ),
        (
            "tls_wrong_san",
            &src_wrong_san,
            &wrong_san_ca_path,
            "san_err=true\n",
        ),
    ] {
        let ca_str = ca_file.to_str().unwrap();
        let hb_path = dir.join(format!("{case_name}.hb"));
        fs::write(&hb_path, src).unwrap();

        // 1. CLI / Eval (`hibana <case>.hb`)
        let cli_out = Command::new(hibana_bin)
            .arg(&hb_path)
            .env("SSL_CERT_FILE", ca_str)
            .output()
            .expect("run hibana cli");
        assert!(
            cli_out.status.success(),
            "[{case_name}] Eval CLI failed: {}",
            String::from_utf8_lossy(&cli_out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&cli_out.stdout),
            want_out,
            "[{case_name}] Eval CLI stdout mismatch"
        );

        // 2. JS (`node` with `NODE_EXTRA_CA_CERTS`)
        let js = hibana::to_js(src).expect("to_js tls");
        let (js_ok, js_out, js_err) = run_node_with_env(
            &dir,
            &format!("{case_name}.mjs"),
            &js,
            &[("NODE_EXTRA_CA_CERTS", ca_str)],
        );
        assert!(js_ok, "[{case_name}] Node TLS failed: {js_err}");
        assert_eq!(js_out, want_out, "[{case_name}] Node TLS stdout mismatch");

        // 3. Standalone Static Linux ELF64 (`SSL_CERT_FILE`, zero libc / zero libssl!)
        let elf = hibana::to_native(src, TargetOs::LinuxX64).expect("to_native LinuxX64 tls");
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            let bin_path = common::write_native_binary(&dir, case_name, TargetOs::LinuxX64, &elf);
            let nat_out = Command::new(&bin_path)
                .env("SSL_CERT_FILE", ca_str)
                .output()
                .expect("run static ELF64 tls");
            assert!(
                nat_out.status.success(),
                "[{case_name}] Static Linux ELF64 TLS failed (code={:?}): {}",
                nat_out.status.code(),
                String::from_utf8_lossy(&nat_out.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&nat_out.stdout),
                want_out,
                "[{case_name}] Static Linux ELF64 TLS stdout mismatch"
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
    srv_good.join().expect("good TLS server thread");
    srv_bad_san.join().expect("bad SAN TLS server thread");
}

#[test]
fn windows_pe64_https_binary_multi_dll_winhttp_import_and_objdump() {
    let src = r#"
use std::http -> { Request, send, text }

fn main() {
    let req = Request::post('https://api.example.com/v1/echo')
        .bearer_auth('winhttp-token')
        .json_body('{"platform":"win64"}')
    match send(req) {
        Ok(r) -> println(text(r).unwrap_or('')),
        Err(e) -> println(e),
    }
}
"#;
    let (pe, stats) =
        hibana::to_native_with_stats(src, None, TargetOs::WindowsX64).expect("compile win64 https");
    assert_eq!(&pe[0..2], b"MZ");
    assert!(stats.verify.checked_functions >= 25);

    let pe_ascii = String::from_utf8_lossy(&pe);
    for sym in [
        "KERNEL32.dll",
        "WINHTTP.dll",
        "WinHttpOpen",
        "WinHttpSetTimeouts",
        "WinHttpConnect",
        "WinHttpOpenRequest",
        "WinHttpSetOption",
        "WinHttpSendRequest",
        "WinHttpReceiveResponse",
        "WinHttpQueryHeaders",
        "WinHttpReadData",
        "WinHttpCloseHandle",
    ] {
        assert!(pe_ascii.contains(sym), "Windows PE32+ missing {sym}");
    }

    if let Some(objdump) = common::find_gnu_objdump() {
        let dir = make_temp_dir("winhttp_pe_objdump");
        let exe_path = dir.join("https_client.exe");
        fs::write(&exe_path, &pe).unwrap();

        let p_out = Command::new(&objdump)
            .args(["-p"])
            .arg(&exe_path)
            .output()
            .expect("objdump -p");
        assert!(p_out.status.success());
        let p_txt = String::from_utf8_lossy(&p_out.stdout);
        assert!(p_txt.contains("DLL Name: KERNEL32.dll"));
        assert!(p_txt.contains("DLL Name: WINHTTP.dll"));
        assert!(p_txt.contains("WinHttpOpenRequest"));
        assert!(p_txt.contains("WinHttpSendRequest"));

        let d_out = Command::new(&objdump)
            .args(["-d", "-M", "intel"])
            .arg(&exe_path)
            .output()
            .expect("objdump -d");
        let _ = fs::remove_dir_all(&dir);
        assert!(d_out.status.success());
        let d_txt = String::from_utf8_lossy(&d_out.stdout);
        assert!(
            d_txt.contains("jmp    QWORD PTR [rip+"),
            "WinHTTP RIP-relative IAT jump thunks missing in disassembly"
        );
    }
}
