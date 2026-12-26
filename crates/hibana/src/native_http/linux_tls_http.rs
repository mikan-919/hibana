//! Linux 静的 ELF64 用内蔵ランタイム Part 5: RFC 8446 TLS 1.3 クライアント + HTTP/1.1 クライアント (`native_http_send`)。

pub const LINUX_RT_TLS_HTTP: &str = r#"
struct TlsTrafficState {
    suite: int,
    key: Vec<Byte>,
    iv: Vec<Byte>,
    seq: int,
}

fn tls_traffic_init(suite: int, secret: Vec<Byte>) -> TlsTrafficState {
    let klen = if suite == 0x1303 { 32 } else { 16 }
    TlsTrafficState {
        suite: suite,
        key: tls_hkdf_expand_label_256(secret, 'key', [], klen),
        iv: tls_hkdf_expand_label_256(secret, 'iv', [], 12),
        seq: 0,
    }
}

fn tls_make_nonce(iv: Vec<Byte>, seq: int) -> Vec<Byte> {
    let p = __buf_u8_new(12)
    let mut i = 0
    while i < 4 {
        __buf_u8_set(p, i, __vec_u8_at(iv, i))
        i = i + 1
    }
    let mut j = 0
    while j < 8 {
        let sb = seq.bit_shr(56 - j * 8).bit_and(0xff)
        __buf_u8_set(p, 4 + j, __vec_u8_at(iv, 4 + j).bit_xor(sb))
        j = j + 1
    }
    __buf_u8_to_vec(p, 12)
}

fn tls_encrypt_record(st: Ref<TlsTrafficState>, inner_type: int, content: Vec<Byte>) -> Vec<Byte> {
    let cur = st.get()
    let inner = __vec_u8_concat(content, vec_u8_1(inner_type))
    let enc_len = len(inner) + 16
    let aad_p = __buf_u8_new(5)
    __buf_u8_set(aad_p, 0, 0x17)
    __buf_u8_set(aad_p, 1, 0x03)
    __buf_u8_set(aad_p, 2, 0x03)
    __buf_u8_set(aad_p, 3, enc_len.bit_shr(8).bit_and(0xff))
    __buf_u8_set(aad_p, 4, enc_len.bit_and(0xff))
    let aad = __buf_u8_to_vec(aad_p, 5)
    let nonce = tls_make_nonce(cur.iv, cur.seq)
    st.set(TlsTrafficState {
        suite: cur.suite,
        key: cur.key,
        iv: cur.iv,
        seq: cur.seq + 1,
    })
    let ct = tls_aead_seal(cur.suite, cur.key, nonce, aad, inner)
    __vec_u8_concat(aad, ct)
}

fn tls_decrypt_record(
    st: Ref<TlsTrafficState>,
    aad: Vec<Byte>,
    body: Vec<Byte>,
) -> Result<Pair<int, Vec<Byte>>, String> {
    let cur = st.get()
    let nonce = tls_make_nonce(cur.iv, cur.seq)
    st.set(TlsTrafficState {
        suite: cur.suite,
        key: cur.key,
        iv: cur.iv,
        seq: cur.seq + 1,
    })
    let plain = tls_aead_open(cur.suite, cur.key, nonce, aad, body)?
    let mut end = len(plain)
    while end > 0 && __vec_u8_at(plain, end - 1) == 0 {
        end = end - 1
    }
    if end == 0 {
        return Err('TLS 1.3 復号レコードに内部 ContentType がありません')
    }
    let itype = __vec_u8_at(plain, end - 1)
    Ok(Pair { first: itype, second: __vec_u8_slice(plain, 0, end - 1) })
}

struct TcpBufReader {
    fd: int,
    buf: Vec<Byte>,
    pos: int,
    eof: bool,
}

fn tcp_read_exact(r: Ref<TcpBufReader>, want: int) -> Result<Vec<Byte>, String> {
    let mut cur = r.get()
    while len(cur.buf) - cur.pos < want {
        if cur.eof {
            return Err('TCP 読み取り途中で接続が閉じられました')
        }
        if cur.pos > 0 {
            cur = TcpBufReader {
                fd: cur.fd,
                buf: __vec_u8_slice(cur.buf, cur.pos, len(cur.buf)),
                pos: 0,
                eof: cur.eof,
            }
        }
        let chunk = __linux_tcp_read(cur.fd, 16384)?
        if len(chunk) == 0 {
            cur = TcpBufReader { fd: cur.fd, buf: cur.buf, pos: cur.pos, eof: true }
            r.set(cur)
            if len(cur.buf) - cur.pos < want {
                return Err('TCP 読み取り途中で EOF に達しました')
            }
            break
        }
        cur = TcpBufReader {
            fd: cur.fd,
            buf: __vec_u8_concat(cur.buf, chunk),
            pos: 0,
            eof: false,
        }
    }
    let out = __vec_u8_slice(cur.buf, cur.pos, cur.pos + want)
    r.set(TcpBufReader {
        fd: cur.fd,
        buf: cur.buf,
        pos: cur.pos + want,
        eof: cur.eof,
    })
    Ok(out)
}

fn tcp_read_record_or_eof(r: Ref<TcpBufReader>) -> Result<Option<Pair<Vec<Byte>, Vec<Byte>>>, String> {
    let mut cur = r.get()
    if len(cur.buf) == cur.pos {
        if cur.eof {
            return Ok(None)
        }
        let chunk = __linux_tcp_read(cur.fd, 16384)?
        if len(chunk) == 0 {
            let empty_bs: Vec<Byte> = []
            r.set(TcpBufReader { fd: cur.fd, buf: empty_bs, pos: 0, eof: true })
            return Ok(None)
        }
        r.set(TcpBufReader { fd: cur.fd, buf: chunk, pos: 0, eof: false })
    }
    let hdr = tcp_read_exact(r, 5)?
    let rlen = read_u16_be(hdr, 3)
    if rlen > 16640 {
        return Err('TLS レコード長が上限を超えています')
    }
    let body = tcp_read_exact(r, rlen)?
    Ok(Some(Pair { first: hdr, second: body }))
}

fn build_tls_ext(etype: int, edata: Vec<Byte>) -> Vec<Byte> {
    let el = len(edata)
    __vec_u8_concat(
        vec_u8_4(
            etype.bit_shr(8).bit_and(0xff),
            etype.bit_and(0xff),
            el.bit_shr(8).bit_and(0xff),
            el.bit_and(0xff),
        ),
        edata,
    )
}

fn build_tls13_client_hello(
    host: String,
    client_random: Vec<Byte>,
    session_id: Vec<Byte>,
    x25519_pub: Vec<Byte>,
    cookie_opt: Option<Vec<Byte>>,
) -> Vec<Byte> {
    let mut exts: Vec<Byte> = []
    let mut clean_host = trim(host)
    if len(clean_host) >= 2 && slice(clean_host, 0, 1) == '[' && slice(clean_host, len(clean_host) - 1, len(clean_host)) == ']' {
        clean_host = slice(clean_host, 1, len(clean_host) - 1)
    }
    if parse_ip_literal(clean_host).is_none() && len(clean_host) > 0 {
        let hb = to_utf8_bytes(clean_host)
        let hl = len(hb)
        let sl = hl + 3
        let sni_hdr = __vec_u8_concat(
            vec_u8_3(sl.bit_shr(8).bit_and(0xff), sl.bit_and(0xff), 0),
            vec_u8_2(hl.bit_shr(8).bit_and(0xff), hl.bit_and(0xff)),
        )
        exts = __vec_u8_concat(exts, build_tls_ext(0x0000, __vec_u8_concat(sni_hdr, hb)))
    }
    match cookie_opt {
        Some(ck) -> {
            let cl = len(ck)
            let ck_data = __vec_u8_concat(vec_u8_2(cl.bit_shr(8).bit_and(0xff), cl.bit_and(0xff)), ck)
            exts = __vec_u8_concat(exts, build_tls_ext(0x002c, ck_data))
        },
        None -> {},
    }
    // supported_groups: x25519 (0x001d)
    exts = __vec_u8_concat(exts, build_tls_ext(0x000a, [0, 2, 0x00, 0x1d]))
    // signature_algorithms
    exts = __vec_u8_concat(
        exts,
        build_tls_ext(
            0x000d,
            [0, 14, 0x04, 0x03, 0x05, 0x03, 0x08, 0x04, 0x08, 0x05, 0x08, 0x07, 0x04, 0x01, 0x05, 0x01],
        ),
    )
    // ALPN: http/1.1
    exts = __vec_u8_concat(exts, build_tls_ext(0x0010, [0, 9, 8, 104, 116, 116, 112, 47, 49, 46, 49]))
    // supported_versions: TLS 1.3 (0x0304)
    exts = __vec_u8_concat(exts, build_tls_ext(0x002b, [2, 0x03, 0x04]))
    // key_share: x25519 (32 bytes)
    let ks_hdr: Vec<Byte> = [0, 36, 0x00, 0x1d, 0, 32]
    exts = __vec_u8_concat(exts, build_tls_ext(0x0033, __vec_u8_concat(ks_hdr, x25519_pub)))

    let elen = len(exts)
    let body = __vec_u8_concat(
        __vec_u8_concat(
            __vec_u8_concat(vec_u8_2(0x03, 0x03), client_random),
            __vec_u8_concat(vec_u8_1(len(session_id)), session_id),
        ),
        __vec_u8_concat(
            [0, 4, 0x13, 0x03, 0x13, 0x01, 1, 0],
            __vec_u8_concat(vec_u8_2(elen.bit_shr(8).bit_and(0xff), elen.bit_and(0xff)), exts),
        ),
    )
    let blen = len(body)
    __vec_u8_concat(
        vec_u8_4(1, blen.bit_shr(16).bit_and(0xff), blen.bit_shr(8).bit_and(0xff), blen.bit_and(0xff)),
        body,
    )
}

fn wrap_plain_tls_record(rtype: int, body: Vec<Byte>) -> Vec<Byte> {
    let bl = len(body)
    let hdr = __vec_u8_concat(
        vec_u8_3(rtype, 0x03, 0x03),
        vec_u8_2(bl.bit_shr(8).bit_and(0xff), bl.bit_and(0xff)),
    )
    __vec_u8_concat(hdr, body)
}

fn read_plain_hs_msg(tcp_r: Ref<TcpBufReader>, hs_acc: Ref<Vec<Byte>>) -> Result<Vec<Byte>, String> {
    while true {
        let cur = hs_acc.get()
        if len(cur) >= 4 {
            let mlen = read_u24_be(cur, 1)
            if len(cur) >= 4 + mlen {
                let msg = __vec_u8_slice(cur, 0, 4 + mlen)
                hs_acc.set(__vec_u8_slice(cur, 4 + mlen, len(cur)))
                return Ok(msg)
            }
        }
        let rec = match tcp_read_record_or_eof(tcp_r)? {
            Some(pair) -> pair,
            None -> return Err('TLS ServerHello 受信前に接続が閉じられました'),
        }
        let rtype = __vec_u8_at(rec.first, 0)
        if rtype == 0x14 {
            continue
        }
        if rtype == 0x15 {
            return Err('TLS ハンドシェイク中に平文アラートを受信しました')
        }
        if rtype != 0x16 {
            return Err(`予期しない TLS レコード種別です: {rtype}`)
        }
        hs_acc.set(__vec_u8_concat(hs_acc.get(), rec.second))
    }
    Err('unreachable')
}

fn read_enc_hs_msg(
    tcp_r: Ref<TcpBufReader>,
    cipher: Ref<TlsTrafficState>,
    hs_acc: Ref<Vec<Byte>>,
) -> Result<Vec<Byte>, String> {
    while true {
        let cur = hs_acc.get()
        if len(cur) >= 4 {
            let mlen = read_u24_be(cur, 1)
            if len(cur) >= 4 + mlen {
                let msg = __vec_u8_slice(cur, 0, 4 + mlen)
                hs_acc.set(__vec_u8_slice(cur, 4 + mlen, len(cur)))
                return Ok(msg)
            }
        }
        let rec = match tcp_read_record_or_eof(tcp_r)? {
            Some(pair) -> pair,
            None -> return Err('TLS 暗号化ハンドシェイク途中で接続が閉じられました'),
        }
        let rtype = __vec_u8_at(rec.first, 0)
        if rtype == 0x14 {
            continue
        }
        if rtype == 0x15 {
            return Err('TLS 暗号化ハンドシェイク中に平文アラートを受信しました')
        }
        if rtype != 0x17 {
            return Err(`予期しない暗号化 TLS レコード種別です: {rtype}`)
        }
        let dec = tls_decrypt_record(cipher, rec.first, rec.second)?
        if dec.first == 0x15 {
            return Err('TLS 暗号化アラートを受信しました')
        }
        if dec.first != 0x16 {
            return Err('ハンドシェイク中に予期しない内部レコードを受信しました')
        }
        hs_acc.set(__vec_u8_concat(hs_acc.get(), dec.second))
    }
    Err('unreachable')
}

struct ParsedSh {
    is_hrr: bool,
    suite: int,
    peer_key: Vec<Byte>,
    cookie: Option<Vec<Byte>>,
}

fn parse_tls13_server_hello(hs: Vec<Byte>) -> Result<ParsedSh, String> {
    if len(hs) < 42 || __vec_u8_at(hs, 0) != 2 {
        return Err('不正な TLS ServerHello メッセージです')
    }
    let b = __vec_u8_slice(hs, 4, len(hs))
    let srv_rand = __vec_u8_slice(b, 2, 34)
    let hrr_magic: Vec<Byte> = [
        0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91,
        0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
    ]
    let is_hrr = bytes_eq(srv_rand, hrr_magic)
    let sid_len = __vec_u8_at(b, 34)
    let mut p = 35 + sid_len
    if p + 5 > len(b) {
        return Err('ServerHello フィールドが不足しています')
    }
    let suite = read_u16_be(b, p)
    if suite != 0x1301 && suite != 0x1303 {
        return Err(`未対応の TLS 1.3 暗号スイートです: {suite}`)
    }
    let exts_len = read_u16_be(b, p + 3)
    p = p + 5
    let end = if p + exts_len < len(b) { p + exts_len } else { len(b) }
    let mut has_tls13 = false
    let mut peer_key: Vec<Byte> = []
    let mut cookie: Option<Vec<Byte>> = None
    while p + 4 <= end {
        let et = read_u16_be(b, p)
        let el = read_u16_be(b, p + 2)
        p = p + 4
        if p + el > end {
            break
        }
        if et == 0x002b && el == 2 && read_u16_be(b, p) == 0x0304 {
            has_tls13 = true
        } else if et == 0x002c && el >= 2 {
            let cl = read_u16_be(b, p)
            if 2 + cl <= el {
                cookie = Some(__vec_u8_slice(b, p + 2, p + 2 + cl))
            }
        } else if et == 0x0033 && !is_hrr && el >= 4 {
            let grp = read_u16_be(b, p)
            let kl = read_u16_be(b, p + 2)
            if grp == 0x001d && 4 + kl <= el {
                peer_key = __vec_u8_slice(b, p + 4, p + 4 + kl)
            }
        }
        p = p + el
    }
    if !has_tls13 {
        return Err('接続先サーバーが TLS 1.3 を選択しませんでした')
    }
    Ok(ParsedSh { is_hrr: is_hrr, suite: suite, peer_key: peer_key, cookie: cookie })
}

fn parse_tls13_certs_msg(hs: Vec<Byte>) -> Result<Vec<Vec<Byte>>, String> {
    if len(hs) < 8 {
        return Err('TLS Certificate メッセージが短すぎます')
    }
    let ctx_len = __vec_u8_at(hs, 4)
    let mut p = 5 + ctx_len
    if p + 3 > len(hs) {
        return Err('TLS Certificate リスト長が不正です')
    }
    let list_len = read_u24_be(hs, p)
    p = p + 3
    let end = p + list_len
    if end > len(hs) {
        return Err('TLS Certificate リストが破損しています')
    }
    let mut certs: Vec<Vec<Byte>> = []
    while p < end {
        if p + 3 > end {
            return Err('TLS Certificate エントリが破損しています')
        }
        let clen = read_u24_be(hs, p)
        p = p + 3
        if p + clen + 2 > end {
            return Err('TLS Certificate DER 長が範囲外です')
        }
        certs = push(certs, __vec_u8_slice(hs, p, p + clen))
        p = p + clen
        let ext_len = read_u16_be(hs, p)
        p = p + 2 + ext_len
    }
    Ok(certs)
}

struct TlsSession {
    tcp_r: Ref<TcpBufReader>,
    r_ciph: Ref<TlsTrafficState>,
    w_ciph: Ref<TlsTrafficState>,
    app_buf: Ref<Vec<Byte>>,
    eof: Ref<bool>,
}

fn tls13_connect(fd: int, host: String, insecure_skip_verify: bool) -> Result<TlsSession, String> {
    let client_random = __linux_getrandom(32)
    let session_id = __linux_getrandom(32)
    let x25519_sec = __linux_getrandom(32)
    let x25519_pub = x25519_public_key(x25519_sec)

    let empty_bs: Vec<Byte> = []
    let tcp_r = Ref::new(TcpBufReader { fd: fd, buf: empty_bs, pos: 0, eof: false })
    let plain_hs_acc: Ref<Vec<Byte>> = Ref::new(empty_bs)

    let ch1 = build_tls13_client_hello(host, client_random, session_id, x25519_pub, None)
    __linux_tcp_write_all(fd, wrap_plain_tls_record(0x16, ch1))?

    let sh1_raw = read_plain_hs_msg(tcp_r, plain_hs_acc)?
    let sh1 = parse_tls13_server_hello(sh1_raw)?

    let mut transcript: Vec<Byte> = []
    let mut sh = sh1
    if sh.is_hrr {
        let ch1_hash = sha256(ch1)
        let msg_hash_hdr = vec_u8_4(254, 0, 0, 32)
        transcript = __vec_u8_concat(__vec_u8_concat(msg_hash_hdr, ch1_hash), sh1_raw)
        __linux_tcp_write_all(fd, wrap_plain_tls_record(0x14, [1]))?
        let ch2 = build_tls13_client_hello(host, client_random, session_id, x25519_pub, sh.cookie)
        __linux_tcp_write_all(fd, wrap_plain_tls_record(0x16, ch2))?
        let sh2_raw = read_plain_hs_msg(tcp_r, plain_hs_acc)?
        sh = parse_tls13_server_hello(sh2_raw)?
        if sh.is_hrr {
            return Err('サーバーから二重の HelloRetryRequest を受信しました')
        }
        transcript = __vec_u8_concat(__vec_u8_concat(transcript, ch2), sh2_raw)
    } else {
        transcript = __vec_u8_concat(ch1, sh1_raw)
    }

    let shared = x25519_shared_secret(x25519_sec, sh.peer_key)?
    let zeros32 = vec_u8_zeros(32)
    let empty_hash = sha256([])
    let early = tls_hkdf_extract_256(zeros32, zeros32)
    let derived1 = tls_derive_secret_256(early, 'derived', empty_hash)
    let hs_secret = tls_hkdf_extract_256(derived1, shared)
    let th_ch_sh = sha256(transcript)
    let c_hs_sec = tls_derive_secret_256(hs_secret, 'c hs traffic', th_ch_sh)
    let s_hs_sec = tls_derive_secret_256(hs_secret, 's hs traffic', th_ch_sh)

    let s_hs_ciph = Ref::new(tls_traffic_init(sh.suite, s_hs_sec))
    let c_hs_ciph = Ref::new(tls_traffic_init(sh.suite, c_hs_sec))
    let enc_hs_acc: Ref<Vec<Byte>> = Ref::new(empty_bs)

    let ee_msg = read_enc_hs_msg(tcp_r, s_hs_ciph, enc_hs_acc)?
    if __vec_u8_at(ee_msg, 0) != 8 {
        return Err('TLS 1.3 EncryptedExtensions が欠落しています')
    }
    transcript = __vec_u8_concat(transcript, ee_msg)

    let mut next_hs = read_enc_hs_msg(tcp_r, s_hs_ciph, enc_hs_acc)?
    let mut got_cert_req = false
    if __vec_u8_at(next_hs, 0) == 13 {
        got_cert_req = true
        transcript = __vec_u8_concat(transcript, next_hs)
        next_hs = read_enc_hs_msg(tcp_r, s_hs_ciph, enc_hs_acc)?
    }
    if __vec_u8_at(next_hs, 0) != 11 {
        return Err('TLS 1.3 Certificate が欠落しています')
    }
    let cert_ders = parse_tls13_certs_msg(next_hs)?
    let leaf_cert = if insecure_skip_verify {
        if len(cert_ders) == 0 {
            return Err('サーバー証明書が空です')
        }
        parse_x509_der(cert_ders[0])?
    } else {
        verify_x509_chain(cert_ders, host)?
    }
    transcript = __vec_u8_concat(transcript, next_hs)
    let th_at_cert = sha256(transcript)

    let cv_msg = read_enc_hs_msg(tcp_r, s_hs_ciph, enc_hs_acc)?
    if len(cv_msg) < 8 || __vec_u8_at(cv_msg, 0) != 15 {
        return Err('TLS 1.3 CertificateVerify が不正です')
    }
    let scheme = read_u16_be(cv_msg, 4)
    let sig_len = read_u16_be(cv_msg, 6)
    if 8 + sig_len > len(cv_msg) {
        return Err('TLS 1.3 CertificateVerify 署名長が不正です')
    }
    let cv_sig = __vec_u8_slice(cv_msg, 8, 8 + sig_len)
    let cv_mode = tls13_scheme_to_sig_mode(scheme)
    let cv_label = __vec_u8_concat(to_utf8_bytes('TLS 1.3, server CertificateVerify'), vec_u8_1(0))
    let cv_input = __vec_u8_concat(__vec_u8_concat(vec_u8_fill(64, 0x20), cv_label), th_at_cert)
    if !verify_sig_by_mode(leaf_cert.key_kind, leaf_cert.pub_key_bytes, cv_mode, cv_input, cv_sig) {
        return Err('TLS 1.3 CertificateVerify 署名検証に失敗しました')
    }
    transcript = __vec_u8_concat(transcript, cv_msg)
    let th_before_sf = sha256(transcript)

    let sf_msg = read_enc_hs_msg(tcp_r, s_hs_ciph, enc_hs_acc)?
    if len(sf_msg) != 36 || __vec_u8_at(sf_msg, 0) != 20 {
        return Err('TLS 1.3 Server Finished が不正です')
    }
    let s_fin_key = tls_hkdf_expand_label_256(s_hs_sec, 'finished', [], 32)
    let want_sf = hmac_sha256(s_fin_key, th_before_sf)
    if !constant_time_eq(want_sf, __vec_u8_slice(sf_msg, 4, 36)) {
        return Err('TLS 1.3 Server Finished MAC 検証に失敗しました')
    }
    transcript = __vec_u8_concat(transcript, sf_msg)
    let th_after_sf = sha256(transcript)

    // Send dummy ChangeCipherSpec + optional empty client Certificate + Client Finished
    let mut client_flight = wrap_plain_tls_record(0x14, [1])
    if got_cert_req {
        let empty_cert_hs: Vec<Byte> = [11, 0, 0, 4, 0, 0, 0, 0]
        transcript = __vec_u8_concat(transcript, empty_cert_hs)
        client_flight = __vec_u8_concat(client_flight, tls_encrypt_record(c_hs_ciph, 0x16, empty_cert_hs))
    }
    let th_for_cf = sha256(transcript)
    let c_fin_key = tls_hkdf_expand_label_256(c_hs_sec, 'finished', [], 32)
    let cf_mac = hmac_sha256(c_fin_key, th_for_cf)
    let cf_hs = __vec_u8_concat(vec_u8_4(20, 0, 0, 32), cf_mac)
    client_flight = __vec_u8_concat(client_flight, tls_encrypt_record(c_hs_ciph, 0x16, cf_hs))
    __linux_tcp_write_all(fd, client_flight)?

    let derived2 = tls_derive_secret_256(hs_secret, 'derived', empty_hash)
    let master = tls_hkdf_extract_256(derived2, zeros32)
    let c_ap_sec = tls_derive_secret_256(master, 'c ap traffic', th_after_sf)
    let s_ap_sec = tls_derive_secret_256(master, 's ap traffic', th_after_sf)

    Ok(TlsSession {
        tcp_r: tcp_r,
        r_ciph: Ref::new(tls_traffic_init(sh.suite, s_ap_sec)),
        w_ciph: Ref::new(tls_traffic_init(sh.suite, c_ap_sec)),
        app_buf: Ref::new(empty_bs),
        eof: Ref::new(false),
    })
}

fn tls13_write_all(sess: TlsSession, data: Vec<Byte>) -> Result<unit, String> {
    let fd = sess.tcp_r.get().fd
    let n = len(data)
    let mut off = 0
    while off < n {
        let take = if n - off < 16384 { n - off } else { 16384 }
        let rec = tls_encrypt_record(sess.w_ciph, 0x17, __vec_u8_slice(data, off, off + take))
        __linux_tcp_write_all(fd, rec)?
        off = off + take
    }
    Ok(())
}

fn tls13_read_more_app(sess: TlsSession) -> Result<bool, String> {
    if sess.eof.get() {
        return Ok(false)
    }
    while true {
        let rec = match tcp_read_record_or_eof(sess.tcp_r)? {
            Some(pair) -> pair,
            None -> {
                sess.eof.set(true)
                return Ok(false)
            },
        }
        let rtype = __vec_u8_at(rec.first, 0)
        if rtype == 0x14 {
            continue
        }
        if rtype != 0x17 {
            return Err(`予期しない TLS アプリケーションレコード種別: {rtype}`)
        }
        let dec = tls_decrypt_record(sess.r_ciph, rec.first, rec.second)?
        if dec.first == 0x16 {
            // NewSessionTicket 等を透過スキップ
            continue
        }
        if dec.first == 0x15 {
            if len(dec.second) >= 2 && __vec_u8_at(dec.second, 1) == 0 {
                sess.eof.set(true)
                return Ok(false)
            }
            return Err('TLS アプリケーション通信中にアラートを受信しました')
        }
        if dec.first == 0x17 && len(dec.second) > 0 {
            sess.app_buf.set(__vec_u8_concat(sess.app_buf.get(), dec.second))
            return Ok(true)
        }
    }
    Ok(false)
}

fn tls13_close(sess: TlsSession) {
    let fd = sess.tcp_r.get().fd
    let alert = tls_encrypt_record(sess.w_ciph, 0x15, [1, 0])
    let _ = __linux_tcp_write_all(fd, alert)
    __linux_tcp_close(fd)
}
"#;
