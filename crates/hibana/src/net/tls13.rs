//! 純 Rust RFC 8446 TLS 1.3 クライアントおよびテスト用インプロセス TLS 1.3 サーバー。
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::manual_div_ceil
)]

use super::aead::{TlsCipherSuite, aead_open, aead_seal};
use super::curve::{WeierstrassCurve, p256_generate_keypair, x25519, x25519_public};
use super::rsa::BigUint;
use super::sha2::{
    csprng_fill, derive_secret_sha256, hkdf_expand_label_sha256, hkdf_extract_sha256, hmac_sha256,
    sha256,
};
use super::x509::{
    SignatureVerifyMode, parse_x509_der, verify_server_cert_chain, verify_signature_with_key,
};
use std::io::{self, Read, Write};
use std::net::IpAddr;

const HRR_RANDOM: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91,
    0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

pub(super) struct TrafficCipher {
    suite: TlsCipherSuite,
    key: Vec<u8>,
    iv: [u8; 12],
    seq: u64,
}

impl TrafficCipher {
    pub(super) fn from_secret(suite: TlsCipherSuite, secret: &[u8; 32]) -> Self {
        let key = hkdf_expand_label_sha256(secret, b"key", &[], suite.key_len());
        let iv: [u8; 12] = hkdf_expand_label_sha256(secret, b"iv", &[], 12)
            .try_into()
            .unwrap();
        Self {
            suite,
            key,
            iv,
            seq: 0,
        }
    }

    fn next_nonce(&mut self) -> [u8; 12] {
        let mut n = self.iv;
        let sb = self.seq.to_be_bytes();
        for i in 0..8 {
            n[4 + i] ^= sb[i];
        }
        self.seq = self.seq.wrapping_add(1);
        n
    }

    pub(super) fn encrypt_record(&mut self, inner_type: u8, content: &[u8]) -> Vec<u8> {
        let mut inner = Vec::with_capacity(content.len() + 1);
        inner.extend_from_slice(content);
        inner.push(inner_type);
        let enc_len = (inner.len() + 16) as u16;
        let mut aad = [0x17, 0x03, 0x03, 0, 0];
        aad[3..5].copy_from_slice(&enc_len.to_be_bytes());
        let nonce = self.next_nonce();
        let ct = aead_seal(self.suite, &self.key, &nonce, &aad, &inner);
        let mut rec = Vec::with_capacity(5 + ct.len());
        rec.extend_from_slice(&aad);
        rec.extend_from_slice(&ct);
        rec
    }

    fn decrypt_record(&mut self, aad: &[u8; 5], body: &[u8]) -> Result<(u8, Vec<u8>), String> {
        let nonce = self.next_nonce();
        let mut plain = aead_open(self.suite, &self.key, &nonce, aad, body)?;
        while plain.last() == Some(&0) {
            plain.pop();
        }
        let inner_type = plain
            .pop()
            .ok_or_else(|| "TLS 1.3 復号平文に内部 ContentType がありません".to_string())?;
        Ok((inner_type, plain))
    }
}

pub struct Tls13Stream<S> {
    io: S,
    reader_cipher: TrafficCipher,
    writer_cipher: TrafficCipher,
    app_buf: Vec<u8>,
    app_pos: usize,
    eof: bool,
}

impl<S: Read + Write> Tls13Stream<S> {
    pub fn connect_client(
        mut io: S,
        host: &str,
        insecure_skip_verify: bool,
    ) -> Result<Self, String> {
        let mut client_random = [0u8; 32];
        let mut session_id = [0u8; 32];
        let mut x25519_sec = [0u8; 32];
        csprng_fill(&mut client_random)?;
        csprng_fill(&mut session_id)?;
        csprng_fill(&mut x25519_sec)?;
        let x25519_pub = x25519_public(&x25519_sec);

        let (p256_sec, p256_pub) = p256_generate_keypair()?;

        let ch1 = build_client_hello(host, &client_random, &session_id, 0x001d, &x25519_pub);
        write_plain_record(&mut io, 0x16, 0x0301, &ch1)?;

        let mut transcript = Vec::with_capacity(4096);
        transcript.extend_from_slice(&ch1);

        let sh_first = read_plain_handshake(&mut io)?;
        let sh_parsed = parse_server_hello(&sh_first)?;

        let (suite, shared_secret) = if sh_parsed.random == HRR_RANDOM {
            // HelloRetryRequest -> message_hash 置換後に指定グループの KeyShare で再送
            let ch1_hash = sha256(&transcript);
            transcript.clear();
            transcript.extend_from_slice(&[254, 0, 0, 32]);
            transcript.extend_from_slice(&ch1_hash);
            transcript.extend_from_slice(&sh_first);

            let (group, pub_bytes): (u16, &[u8]) = match sh_parsed.selected_group {
                Some(0x0017) => (0x0017, &p256_pub),
                Some(0x001d) => (0x001d, &x25519_pub),
                other => {
                    return Err(format!(
                        "TLS 1.3 HelloRetryRequest の鍵共有グループが未対応です: {other:?}"
                    ));
                }
            };
            let ch2 = build_client_hello(host, &client_random, &session_id, group, pub_bytes);
            write_plain_record(&mut io, 0x14, 0x0303, &[0x01])?;
            write_plain_record(&mut io, 0x16, 0x0303, &ch2)?;
            transcript.extend_from_slice(&ch2);

            let sh2_raw = read_plain_handshake(&mut io)?;
            let sh2 = parse_server_hello(&sh2_raw)?;
            transcript.extend_from_slice(&sh2_raw);
            compute_shared_secret(&sh2, &x25519_sec, &p256_sec)?
        } else {
            transcript.extend_from_slice(&sh_first);
            compute_shared_secret(&sh_parsed, &x25519_sec, &p256_sec)?
        };

        let zeros = [0u8; 32];
        let empty_hash = sha256(&[]);
        let early = hkdf_extract_sha256(&zeros, &zeros);
        let derived1 = derive_secret_sha256(&early, b"derived", &empty_hash);
        let hs_secret = hkdf_extract_sha256(&derived1, &shared_secret);

        let th_ch_sh = sha256(&transcript);
        let c_hs_sec = derive_secret_sha256(&hs_secret, b"c hs traffic", &th_ch_sh);
        let s_hs_sec = derive_secret_sha256(&hs_secret, b"s hs traffic", &th_ch_sh);

        let mut s_hs_cipher = TrafficCipher::from_secret(suite, &s_hs_sec);
        let mut c_hs_cipher = TrafficCipher::from_secret(suite, &c_hs_sec);

        let mut hs_rx_buf = Vec::new();
        let ee_msg = next_encrypted_handshake(&mut io, &mut s_hs_cipher, &mut hs_rx_buf)?;
        if ee_msg[0] != 8 {
            return Err(format!(
                "TLS 1.3 EncryptedExtensions 期待位置に別メッセージ ({}) を受信しました",
                ee_msg[0]
            ));
        }
        transcript.extend_from_slice(&ee_msg);

        // CertificateRequest (13) が挟まる場合は空のクライアント証明書は後段では不要またはスキップ、通常サーバー認証のみ
        let mut next_msg = next_encrypted_handshake(&mut io, &mut s_hs_cipher, &mut hs_rx_buf)?;
        let mut client_cert_requested = false;
        if next_msg[0] == 13 {
            client_cert_requested = true;
            transcript.extend_from_slice(&next_msg);
            next_msg = next_encrypted_handshake(&mut io, &mut s_hs_cipher, &mut hs_rx_buf)?;
        }
        if next_msg[0] != 11 {
            return Err(format!(
                "TLS 1.3 Certificate 期待位置に別メッセージ ({}) を受信しました",
                next_msg[0]
            ));
        }
        let cert_ders = parse_certificate_message(&next_msg[4..])?;
        let leaf_cert = if insecure_skip_verify {
            if cert_ders.is_empty() {
                return Err("サーバーから TLS 証明書が提示されませんでした".into());
            }
            parse_x509_der(&cert_ders[0])?
        } else {
            verify_server_cert_chain(&cert_ders, host)?
        };
        transcript.extend_from_slice(&next_msg);
        let th_at_cert = sha256(&transcript);

        let cv_msg = next_encrypted_handshake(&mut io, &mut s_hs_cipher, &mut hs_rx_buf)?;
        if cv_msg[0] != 15 || cv_msg.len() < 8 {
            return Err("TLS 1.3 CertificateVerify メッセージが不正です".into());
        }
        let cv_scheme = u16::from_be_bytes([cv_msg[4], cv_msg[5]]);
        let cv_sig_len = u16::from_be_bytes([cv_msg[6], cv_msg[7]]) as usize;
        if 8 + cv_sig_len != cv_msg.len() {
            return Err("TLS 1.3 CertificateVerify 署名長が不正です".into());
        }
        let cv_mode = SignatureVerifyMode::from_tls13_scheme(cv_scheme)
            .ok_or_else(|| format!("未対応の TLS 1.3 署名スキームです: 0x{cv_scheme:04x}"))?;
        let cv_payload =
            build_cert_verify_input(b"TLS 1.3, server CertificateVerify\x00", &th_at_cert);
        if !verify_signature_with_key(&leaf_cert.spki, cv_mode, &cv_payload, &cv_msg[8..]) {
            return Err("TLS 1.3 CertificateVerify の署名検証に失敗しました".into());
        }
        transcript.extend_from_slice(&cv_msg);
        let th_before_sf = sha256(&transcript);

        let sf_msg = next_encrypted_handshake(&mut io, &mut s_hs_cipher, &mut hs_rx_buf)?;
        if sf_msg[0] != 20 || sf_msg.len() != 36 {
            return Err("TLS 1.3 Server Finished メッセージが不正です".into());
        }
        let s_fin_key: [u8; 32] = hkdf_expand_label_sha256(&s_hs_sec, b"finished", &[], 32)
            .try_into()
            .unwrap();
        let want_sf = hmac_sha256(&s_fin_key, &th_before_sf);
        if !ct_eq_32(&want_sf, sf_msg[4..36].try_into().unwrap()) {
            return Err("TLS 1.3 Server Finished MAC 検証に失敗しました".into());
        }
        transcript.extend_from_slice(&sf_msg);
        let th_after_sf = sha256(&transcript);

        // Middlebox compatibility dummy CCS
        let _ = write_plain_record(&mut io, 0x14, 0x0303, &[0x01]);

        if client_cert_requested {
            let empty_cert = [11u8, 0, 0, 4, 0, 0, 0, 0];
            let rec = c_hs_cipher.encrypt_record(0x16, &empty_cert);
            io.write_all(&rec)
                .map_err(|e| format!("TLS クライアント証明書送信失敗: {e}"))?;
            transcript.extend_from_slice(&empty_cert);
        }

        let th_for_cf = sha256(&transcript);
        let c_fin_key: [u8; 32] = hkdf_expand_label_sha256(&c_hs_sec, b"finished", &[], 32)
            .try_into()
            .unwrap();
        let cf_mac = hmac_sha256(&c_fin_key, &th_for_cf);
        let mut cf_msg = [0u8; 36];
        cf_msg[0] = 20;
        cf_msg[3] = 32;
        cf_msg[4..36].copy_from_slice(&cf_mac);
        let cf_rec = c_hs_cipher.encrypt_record(0x16, &cf_msg);
        io.write_all(&cf_rec)
            .and_then(|_| io.flush())
            .map_err(|e| format!("TLS Client Finished 送信失敗: {e}"))?;

        let derived2 = derive_secret_sha256(&hs_secret, b"derived", &empty_hash);
        let master = hkdf_extract_sha256(&derived2, &zeros);
        let c_ap_sec = derive_secret_sha256(&master, b"c ap traffic", &th_after_sf);
        let s_ap_sec = derive_secret_sha256(&master, b"s ap traffic", &th_after_sf);

        Ok(Self {
            io,
            reader_cipher: TrafficCipher::from_secret(suite, &s_ap_sec),
            writer_cipher: TrafficCipher::from_secret(suite, &c_ap_sec),
            app_buf: Vec::new(),
            app_pos: 0,
            eof: false,
        })
    }

    pub(super) fn from_parts(
        io: S,
        reader_cipher: TrafficCipher,
        writer_cipher: TrafficCipher,
    ) -> Self {
        Self {
            io,
            reader_cipher,
            writer_cipher,
            app_buf: Vec::new(),
            app_pos: 0,
            eof: false,
        }
    }

    pub fn send_close_notify(&mut self) {
        let rec = self.writer_cipher.encrypt_record(0x15, &[1, 0]);
        let _ = self.io.write_all(&rec);
        let _ = self.io.flush();
    }
}

impl<S: Read + Write> Read for Tls13Stream<S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.app_pos >= self.app_buf.len() {
            if self.eof {
                return Ok(0);
            }
            self.app_buf.clear();
            self.app_pos = 0;

            let mut hdr = [0u8; 5];
            if !read_exact_or_eof(&mut self.io, &mut hdr)? {
                self.eof = true;
                return Ok(0);
            }
            let rlen = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
            if rlen > 16384 + 256 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "TLS レコード長が上限を超えています",
                ));
            }
            let mut body = vec![0u8; rlen];
            self.io.read_exact(&mut body)?;
            if hdr[0] == 0x14 {
                continue;
            }
            if hdr[0] != 0x17 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("予期しない平文 TLS レコード種別: 0x{:02x}", hdr[0]),
                ));
            }
            let (inner_type, plain) = self
                .reader_cipher
                .decrypt_record(&hdr, &body)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            match inner_type {
                0x17 => {
                    self.app_buf = plain;
                }
                0x16 => {
                    // NewSessionTicket 等を透過スキップ
                }
                0x15 => {
                    if plain.len() >= 2 && plain[1] == 0 {
                        self.eof = true;
                        return Ok(0);
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        format!("TLS アラートを受信しました: {plain:?}"),
                    ));
                }
                _ => {}
            }
        }
        let avail = self.app_buf.len() - self.app_pos;
        let take = avail.min(out.len());
        out[..take].copy_from_slice(&self.app_buf[self.app_pos..self.app_pos + take]);
        self.app_pos += take;
        Ok(take)
    }
}

impl<S: Read + Write> Write for Tls13Stream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for chunk in buf.chunks(16384) {
            let rec = self.writer_cipher.encrypt_record(0x17, chunk);
            self.io.write_all(&rec)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.io.flush()
    }
}

pub(super) fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut d = 0u8;
    for i in 0..32 {
        d |= a[i] ^ b[i];
    }
    d == 0
}

pub(super) fn push_u24(buf: &mut Vec<u8>, len: usize) {
    buf.push(((len >> 16) & 0xff) as u8);
    buf.push(((len >> 8) & 0xff) as u8);
    buf.push((len & 0xff) as u8);
}

pub(super) fn build_cert_verify_input(context_label_nul: &[u8], th: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + context_label_nul.len() + 32);
    out.extend_from_slice(&[0x20u8; 64]);
    out.extend_from_slice(context_label_nul);
    out.extend_from_slice(th);
    out
}

pub(super) fn write_plain_record<W: Write>(
    io: &mut W,
    rtype: u8,
    legacy_ver: u16,
    body: &[u8],
) -> Result<(), String> {
    let mut hdr = [0u8; 5];
    hdr[0] = rtype;
    hdr[1..3].copy_from_slice(&legacy_ver.to_be_bytes());
    hdr[3..5].copy_from_slice(&(body.len() as u16).to_be_bytes());
    io.write_all(&hdr)
        .and_then(|_| io.write_all(body))
        .and_then(|_| io.flush())
        .map_err(|e| format!("TLS レコード送信エラー: {e}"))
}

fn read_exact_or_eof<R: Read>(io: &mut R, mut buf: &mut [u8]) -> io::Result<bool> {
    let total = buf.len();
    while !buf.is_empty() {
        match io.read(buf) {
            Ok(0) => {
                if buf.len() == total {
                    return Ok(false);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "TLS レコード途中で EOF に達しました",
                ));
            }
            Ok(n) => buf = &mut buf[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

pub(super) fn read_plain_handshake<R: Read>(io: &mut R) -> Result<Vec<u8>, String> {
    let mut acc = Vec::new();
    loop {
        if acc.len() >= 4 {
            let mlen = ((acc[1] as usize) << 16) | ((acc[2] as usize) << 8) | (acc[3] as usize);
            if acc.len() >= 4 + mlen {
                return Ok(acc[..4 + mlen].to_vec());
            }
        }
        let mut hdr = [0u8; 5];
        io.read_exact(&mut hdr)
            .map_err(|e| format!("TLS ハンドシェイク受信失敗: {e}"))?;
        let rlen = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
        if rlen > 16384 + 256 {
            return Err("TLS 平文レコード長が上限を超えています".into());
        }
        let mut body = vec![0u8; rlen];
        io.read_exact(&mut body)
            .map_err(|e| format!("TLS レコード本体受信失敗: {e}"))?;
        match hdr[0] {
            0x14 => continue,
            0x15 => return Err(format!("TLS 平文アラートを受信しました: {body:?}")),
            0x16 => acc.extend_from_slice(&body),
            other => return Err(format!("予期しない TLS レコード種別: 0x{other:02x}")),
        }
    }
}

pub(super) fn next_encrypted_handshake<R: Read>(
    io: &mut R,
    cipher: &mut TrafficCipher,
    hs_buf: &mut Vec<u8>,
) -> Result<Vec<u8>, String> {
    loop {
        if hs_buf.len() >= 4 {
            let mlen =
                ((hs_buf[1] as usize) << 16) | ((hs_buf[2] as usize) << 8) | (hs_buf[3] as usize);
            if hs_buf.len() >= 4 + mlen {
                let msg = hs_buf[..4 + mlen].to_vec();
                hs_buf.drain(..4 + mlen);
                return Ok(msg);
            }
        }
        let mut hdr = [0u8; 5];
        io.read_exact(&mut hdr)
            .map_err(|e| format!("TLS 暗号化ハンドシェイク受信失敗: {e}"))?;
        let rlen = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
        if rlen > 16384 + 256 {
            return Err("TLS 暗号化レコード長が上限を超えています".into());
        }
        let mut body = vec![0u8; rlen];
        io.read_exact(&mut body)
            .map_err(|e| format!("TLS 暗号化レコード本体受信失敗: {e}"))?;
        if hdr[0] == 0x14 {
            continue;
        }
        if hdr[0] == 0x15 {
            return Err(format!("TLS 平文アラートを受信しました: {body:?}"));
        }
        if hdr[0] != 0x17 {
            return Err(format!("不正な暗号化レコード種別: 0x{:02x}", hdr[0]));
        }
        let (inner_type, plain) = cipher.decrypt_record(&hdr, &body)?;
        match inner_type {
            0x16 => hs_buf.extend_from_slice(&plain),
            0x15 => return Err(format!("TLS 暗号化アラートを受信しました: {plain:?}")),
            _ => {
                return Err(format!(
                    "ハンドシェイク中に予期しない内部種別: 0x{inner_type:02x}"
                ));
            }
        }
    }
}

fn build_client_hello(
    host: &str,
    random: &[u8; 32],
    session_id: &[u8; 32],
    key_group: u16,
    key_pub: &[u8],
) -> Vec<u8> {
    let mut exts = Vec::with_capacity(256);

    // SNI (0x0000) — IP リテラル時は RFC 6066 §3 に従い省略
    let clean_host = host.trim_start_matches('[').trim_end_matches(']');
    if clean_host.parse::<IpAddr>().is_err() && !clean_host.is_empty() {
        let hb = clean_host.as_bytes();
        let mut sni = Vec::with_capacity(5 + hb.len());
        sni.extend_from_slice(&((3 + hb.len()) as u16).to_be_bytes());
        sni.push(0);
        sni.extend_from_slice(&(hb.len() as u16).to_be_bytes());
        sni.extend_from_slice(hb);
        push_ext(&mut exts, 0x0000, &sni);
    }

    // supported_groups (0x000a): x25519 (0x001d), secp256r1 (0x0017)
    push_ext(&mut exts, 0x000a, &[0, 4, 0x00, 0x1d, 0x00, 0x17]);

    // signature_algorithms (0x000d)
    push_ext(
        &mut exts,
        0x000d,
        &[
            0, 14, 0x04, 0x03, 0x05, 0x03, 0x08, 0x04, 0x08, 0x05, 0x08, 0x07, 0x04, 0x01, 0x05,
            0x01,
        ],
    );

    // ALPN (0x0010): "http/1.1"
    push_ext(
        &mut exts,
        0x0010,
        &[0, 9, 8, b'h', b't', b't', b'p', b'/', b'1', b'.', b'1'],
    );

    // supported_versions (0x002b): TLS 1.3 (0x0304)
    push_ext(&mut exts, 0x002b, &[2, 0x03, 0x04]);

    // key_share (0x0033)
    let mut ks = Vec::with_capacity(6 + key_pub.len());
    ks.extend_from_slice(&((4 + key_pub.len()) as u16).to_be_bytes());
    ks.extend_from_slice(&key_group.to_be_bytes());
    ks.extend_from_slice(&(key_pub.len() as u16).to_be_bytes());
    ks.extend_from_slice(key_pub);
    push_ext(&mut exts, 0x0033, &ks);

    let mut body = Vec::with_capacity(128 + exts.len());
    body.extend_from_slice(&0x0303u16.to_be_bytes());
    body.extend_from_slice(random);
    body.push(32);
    body.extend_from_slice(session_id);
    // cipher_suites: TLS_CHACHA20_POLY1305_SHA256 (0x1303), TLS_AES_128_GCM_SHA256 (0x1301)
    body.extend_from_slice(&[0, 4, 0x13, 0x03, 0x13, 0x01]);
    body.extend_from_slice(&[1, 0]); // legacy_compression_methods = [null]
    body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
    body.extend_from_slice(&exts);

    let mut hs = Vec::with_capacity(4 + body.len());
    hs.push(1); // ClientHello
    push_u24(&mut hs, body.len());
    hs.extend_from_slice(&body);
    hs
}

pub(super) fn push_ext(out: &mut Vec<u8>, ext_type: u16, data: &[u8]) {
    out.extend_from_slice(&ext_type.to_be_bytes());
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(data);
}

struct ParsedServerHello {
    random: [u8; 32],
    suite: TlsCipherSuite,
    selected_group: Option<u16>,
    peer_key: Vec<u8>,
}

fn parse_server_hello(hs: &[u8]) -> Result<ParsedServerHello, String> {
    if hs.len() < 4 || hs[0] != 2 {
        return Err("TLS ServerHello ではありません".into());
    }
    let b = &hs[4..];
    if b.len() < 38 {
        return Err("TLS ServerHello が短すぎます".into());
    }
    let random: [u8; 32] = b[2..34].try_into().unwrap();
    let sid_len = b[34] as usize;
    let mut p = 35 + sid_len;
    if p + 5 > b.len() {
        return Err("TLS ServerHello フィールド長が不正です".into());
    }
    let cs = u16::from_be_bytes([b[p], b[p + 1]]);
    let suite = TlsCipherSuite::from_u16(cs)
        .ok_or_else(|| format!("サーバーが未対応の暗号スイートを選択しました: 0x{cs:04x}"))?;
    p += 3; // suite(2) + comp(1)
    let exts_len = u16::from_be_bytes([b[p], b[p + 1]]) as usize;
    p += 2;
    if p + exts_len > b.len() {
        return Err("TLS ServerHello 拡張長が不正です".into());
    }
    let mut has_tls13 = false;
    let mut selected_group = None;
    let mut peer_key = Vec::new();
    let end = p + exts_len;
    while p + 4 <= end {
        let et = u16::from_be_bytes([b[p], b[p + 1]]);
        let el = u16::from_be_bytes([b[p + 2], b[p + 3]]) as usize;
        p += 4;
        if p + el > end {
            return Err("TLS ServerHello 拡張が破損しています".into());
        }
        let ed = &b[p..p + el];
        p += el;
        if et == 0x002b && ed == [0x03, 0x04] {
            has_tls13 = true;
        } else if et == 0x0033 {
            if el == 2 {
                selected_group = Some(u16::from_be_bytes([ed[0], ed[1]]));
            } else if el >= 4 {
                let grp = u16::from_be_bytes([ed[0], ed[1]]);
                let klen = u16::from_be_bytes([ed[2], ed[3]]) as usize;
                if 4 + klen != el {
                    return Err("TLS key_share 拡張長が不正です".into());
                }
                selected_group = Some(grp);
                peer_key = ed[4..].to_vec();
            }
        }
    }
    if !has_tls13 {
        return Err("接続先サーバーが TLS 1.3 を選択しませんでした".into());
    }
    Ok(ParsedServerHello {
        random,
        suite,
        selected_group,
        peer_key,
    })
}

fn compute_shared_secret(
    sh: &ParsedServerHello,
    x25519_sec: &[u8; 32],
    p256_sec: &BigUint,
) -> Result<(TlsCipherSuite, Vec<u8>), String> {
    match sh.selected_group {
        Some(0x001d) => {
            let peer: [u8; 32] = sh
                .peer_key
                .as_slice()
                .try_into()
                .map_err(|_| "X25519 サーバー公開鍵長が不正です".to_string())?;
            let ss =
                x25519(x25519_sec, &peer).ok_or_else(|| "X25519 共有秘密が無効です".to_string())?;
            Ok((sh.suite, ss.to_vec()))
        }
        Some(0x0017) => {
            let ss = WeierstrassCurve::p256()
                .ecdh_shared(p256_sec, &sh.peer_key)
                .ok_or_else(|| "P-256 共有秘密が無効です".to_string())?;
            Ok((sh.suite, ss))
        }
        other => Err(format!("未対応の TLS 1.3 鍵共有グループです: {other:?}")),
    }
}

fn parse_certificate_message(body: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    if body.len() < 4 {
        return Err("TLS Certificate メッセージが短すぎます".into());
    }
    let ctx_len = body[0] as usize;
    let mut p = 1 + ctx_len;
    if p + 3 > body.len() {
        return Err("TLS Certificate リスト長が欠落しています".into());
    }
    let list_len =
        ((body[p] as usize) << 16) | ((body[p + 1] as usize) << 8) | (body[p + 2] as usize);
    p += 3;
    if p + list_len > body.len() {
        return Err("TLS Certificate リストが破損しています".into());
    }
    let end = p + list_len;
    let mut certs = Vec::new();
    while p < end {
        if p + 3 > end {
            return Err("TLS Certificate エントリが破損しています".into());
        }
        let clen =
            ((body[p] as usize) << 16) | ((body[p + 1] as usize) << 8) | (body[p + 2] as usize);
        p += 3;
        if p + clen + 2 > end {
            return Err("TLS Certificate DER 長が範囲外です".into());
        }
        certs.push(body[p..p + clen].to_vec());
        p += clen;
        let ext_len = u16::from_be_bytes([body[p], body[p + 1]]) as usize;
        p += 2 + ext_len;
    }
    Ok(certs)
}
