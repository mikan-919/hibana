//! ローカルループバック HTTPS E2E テスト用のインプロセス RFC 8446 TLS 1.3 サーバーハンドシェイク。
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::manual_div_ceil
)]

use super::aead::TlsCipherSuite;
use super::curve::{WeierstrassCurve, x25519, x25519_public};
use super::rsa::BigUint;
use super::sha2::{
    HashAlg, csprng_fill, derive_secret_sha256, hkdf_expand_label_sha256, hkdf_extract_sha256,
    hmac_sha256, sha256,
};
use super::tls13::{
    Tls13Stream, TrafficCipher, build_cert_verify_input, ct_eq_32, next_encrypted_handshake,
    push_ext, push_u24, read_plain_handshake, write_plain_record,
};
use std::io::{Read, Write};

impl<S: Read + Write> Tls13Stream<S> {
    /// テスト用の最小 RFC 8446 TLS 1.3 サーバーハンドシェイク（X25519 + P-256 証明書署名）。
    pub fn accept_test_server(
        mut io: S,
        cert_der: &[u8],
        server_secret_p256: &BigUint,
    ) -> Result<Self, String> {
        let ch_msg = read_plain_handshake(&mut io)?;
        if ch_msg.is_empty() || ch_msg[0] != 1 {
            return Err("TLS 1.3 ClientHello ではありません".into());
        }
        let ch = parse_client_hello_for_server(&ch_msg[4..])?;

        let mut srv_random = [0u8; 32];
        let mut srv_x_sec = [0u8; 32];
        csprng_fill(&mut srv_random)?;
        csprng_fill(&mut srv_x_sec)?;
        let srv_x_pub = x25519_public(&srv_x_sec);
        let shared = x25519(&srv_x_sec, &ch.x25519_peer)
            .ok_or_else(|| "TLS サーバー X25519 共有鍵計算に失敗しました".to_string())?;

        let sh_msg = build_server_hello(&srv_random, &ch.session_id, ch.suite, &srv_x_pub);
        write_plain_record(&mut io, 0x16, 0x0303, &sh_msg)?;
        if !ch.session_id.is_empty() {
            write_plain_record(&mut io, 0x14, 0x0303, &[0x01])?;
        }

        let mut transcript = Vec::with_capacity(2048);
        transcript.extend_from_slice(&ch_msg);
        transcript.extend_from_slice(&sh_msg);

        let zeros = [0u8; 32];
        let empty_hash = sha256(&[]);
        let early = hkdf_extract_sha256(&zeros, &zeros);
        let derived1 = derive_secret_sha256(&early, b"derived", &empty_hash);
        let hs_secret = hkdf_extract_sha256(&derived1, &shared);
        let th_ch_sh = sha256(&transcript);
        let c_hs_sec = derive_secret_sha256(&hs_secret, b"c hs traffic", &th_ch_sh);
        let s_hs_sec = derive_secret_sha256(&hs_secret, b"s hs traffic", &th_ch_sh);

        let mut s_hs_cipher = TrafficCipher::from_secret(ch.suite, &s_hs_sec);
        let mut c_hs_cipher = TrafficCipher::from_secret(ch.suite, &c_hs_sec);

        let mut ee_exts = Vec::new();
        if ch.offered_http11_alpn {
            push_ext(
                &mut ee_exts,
                0x0010,
                &[0, 9, 8, b'h', b't', b't', b'p', b'/', b'1', b'.', b'1'],
            );
        }
        let mut ee_msg = Vec::with_capacity(6 + ee_exts.len());
        ee_msg.push(8);
        push_u24(&mut ee_msg, 2 + ee_exts.len());
        ee_msg.extend_from_slice(&(ee_exts.len() as u16).to_be_bytes());
        ee_msg.extend_from_slice(&ee_exts);
        io.write_all(&s_hs_cipher.encrypt_record(0x16, &ee_msg))
            .map_err(|e| format!("EE 送信失敗: {e}"))?;
        transcript.extend_from_slice(&ee_msg);

        let entry_len = cert_der.len() + 2;
        let list_len = entry_len + 3;
        let body_len = 1 + 3 + list_len;
        let mut cert_msg = Vec::with_capacity(4 + body_len);
        cert_msg.push(11);
        push_u24(&mut cert_msg, body_len);
        cert_msg.push(0);
        push_u24(&mut cert_msg, list_len);
        push_u24(&mut cert_msg, cert_der.len());
        cert_msg.extend_from_slice(cert_der);
        cert_msg.extend_from_slice(&[0, 0]);
        io.write_all(&s_hs_cipher.encrypt_record(0x16, &cert_msg))
            .map_err(|e| format!("Cert 送信失敗: {e}"))?;
        transcript.extend_from_slice(&cert_msg);

        let th_at_cert = sha256(&transcript);
        let cv_in = build_cert_verify_input(b"TLS 1.3, server CertificateVerify\x00", &th_at_cert);
        let sig =
            WeierstrassCurve::p256().sign_ecdsa_der(server_secret_p256, HashAlg::Sha256, &cv_in)?;
        let cv_body_len = 4 + sig.len();
        let mut cv_msg = Vec::with_capacity(4 + cv_body_len);
        cv_msg.push(15);
        push_u24(&mut cv_msg, cv_body_len);
        cv_msg.extend_from_slice(&0x0403u16.to_be_bytes());
        cv_msg.extend_from_slice(&(sig.len() as u16).to_be_bytes());
        cv_msg.extend_from_slice(&sig);
        io.write_all(&s_hs_cipher.encrypt_record(0x16, &cv_msg))
            .map_err(|e| format!("CV 送信失敗: {e}"))?;
        transcript.extend_from_slice(&cv_msg);

        let th_before_sf = sha256(&transcript);
        let s_fin_key: [u8; 32] = hkdf_expand_label_sha256(&s_hs_sec, b"finished", &[], 32)
            .try_into()
            .unwrap();
        let sf_mac = hmac_sha256(&s_fin_key, &th_before_sf);
        let mut sf_msg = [0u8; 36];
        sf_msg[0] = 20;
        sf_msg[3] = 32;
        sf_msg[4..36].copy_from_slice(&sf_mac);
        io.write_all(&s_hs_cipher.encrypt_record(0x16, &sf_msg))
            .and_then(|_| io.flush())
            .map_err(|e| format!("SF 送信失敗: {e}"))?;
        transcript.extend_from_slice(&sf_msg);
        let th_after_sf = sha256(&transcript);

        let mut hs_rx = Vec::new();
        let cf_msg = next_encrypted_handshake(&mut io, &mut c_hs_cipher, &mut hs_rx)?;
        if cf_msg[0] != 20 || cf_msg.len() != 36 {
            return Err("TLS 1.3 Client Finished が不正です".into());
        }
        let c_fin_key: [u8; 32] = hkdf_expand_label_sha256(&c_hs_sec, b"finished", &[], 32)
            .try_into()
            .unwrap();
        let want_cf = hmac_sha256(&c_fin_key, &th_after_sf);
        if !ct_eq_32(&want_cf, cf_msg[4..36].try_into().unwrap()) {
            return Err("TLS 1.3 Client Finished MAC 不一致".into());
        }

        let derived2 = derive_secret_sha256(&hs_secret, b"derived", &empty_hash);
        let master = hkdf_extract_sha256(&derived2, &zeros);
        let c_ap_sec = derive_secret_sha256(&master, b"c ap traffic", &th_after_sf);
        let s_ap_sec = derive_secret_sha256(&master, b"s ap traffic", &th_after_sf);

        Ok(Self::from_parts(
            io,
            TrafficCipher::from_secret(ch.suite, &c_ap_sec),
            TrafficCipher::from_secret(ch.suite, &s_ap_sec),
        ))
    }
}

struct ServerParsedCh {
    session_id: Vec<u8>,
    suite: TlsCipherSuite,
    x25519_peer: [u8; 32],
    offered_http11_alpn: bool,
}

fn parse_client_hello_for_server(b: &[u8]) -> Result<ServerParsedCh, String> {
    if b.len() < 38 {
        return Err("ClientHello が短すぎます".into());
    }
    let sid_len = b[34] as usize;
    let mut p = 35 + sid_len;
    if p + 2 > b.len() {
        return Err("ClientHello session_id が不正です".into());
    }
    let session_id = b[35..35 + sid_len].to_vec();
    let cs_len = u16::from_be_bytes([b[p], b[p + 1]]) as usize;
    p += 2;
    if p + cs_len + 1 > b.len() {
        return Err("ClientHello cipher_suites が不正です".into());
    }
    let mut chosen_suite = None;
    for &[c0, c1] in b[p..p + cs_len].as_chunks::<2>().0 {
        let code = u16::from_be_bytes([c0, c1]);
        if let Some(s) = TlsCipherSuite::from_u16(code) {
            chosen_suite = Some(s);
            break;
        }
    }
    let suite =
        chosen_suite.ok_or_else(|| "共通の TLS 1.3 暗号スイートがありません".to_string())?;
    p += cs_len;
    let comp_len = b[p] as usize;
    p += 1 + comp_len;
    if p + 2 > b.len() {
        return Err("ClientHello 拡張長が欠落しています".into());
    }
    let exts_len = u16::from_be_bytes([b[p], b[p + 1]]) as usize;
    p += 2;
    let end = (p + exts_len).min(b.len());
    let mut x25519_peer = None;
    let mut offered_http11_alpn = false;
    while p + 4 <= end {
        let et = u16::from_be_bytes([b[p], b[p + 1]]);
        let el = u16::from_be_bytes([b[p + 2], b[p + 3]]) as usize;
        p += 4;
        if p + el > end {
            break;
        }
        let ed = &b[p..p + el];
        p += el;
        if et == 0x0033 && el >= 2 {
            let mut kp = 2usize;
            while kp + 4 <= ed.len() {
                let grp = u16::from_be_bytes([ed[kp], ed[kp + 1]]);
                let kl = u16::from_be_bytes([ed[kp + 2], ed[kp + 3]]) as usize;
                kp += 4;
                if kp + kl > ed.len() {
                    break;
                }
                if grp == 0x001d && kl == 32 {
                    x25519_peer = Some(ed[kp..kp + 32].try_into().unwrap());
                }
                kp += kl;
            }
        } else if et == 0x0010 && ed.windows(8).any(|w| w == b"http/1.1") {
            offered_http11_alpn = true;
        }
    }
    Ok(ServerParsedCh {
        session_id,
        suite,
        x25519_peer: x25519_peer
            .ok_or_else(|| "ClientHello に X25519 key_share がありません".to_string())?,
        offered_http11_alpn,
    })
}

fn build_server_hello(
    random: &[u8; 32],
    session_id: &[u8],
    suite: TlsCipherSuite,
    x25519_pub: &[u8; 32],
) -> Vec<u8> {
    let mut exts = Vec::with_capacity(64);
    push_ext(&mut exts, 0x002b, &[0x03, 0x04]);
    let mut ks = Vec::with_capacity(36);
    ks.extend_from_slice(&0x001du16.to_be_bytes());
    ks.extend_from_slice(&32u16.to_be_bytes());
    ks.extend_from_slice(x25519_pub);
    push_ext(&mut exts, 0x0033, &ks);

    let mut body = Vec::with_capacity(80 + session_id.len() + exts.len());
    body.extend_from_slice(&0x0303u16.to_be_bytes());
    body.extend_from_slice(random);
    body.push(session_id.len() as u8);
    body.extend_from_slice(session_id);
    body.extend_from_slice(&suite.code().to_be_bytes());
    body.push(0);
    body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
    body.extend_from_slice(&exts);

    let mut hs = Vec::with_capacity(4 + body.len());
    hs.push(2);
    push_u24(&mut hs, body.len());
    hs.extend_from_slice(&body);
    hs
}
