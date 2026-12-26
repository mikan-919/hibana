//! ローカル HTTPS E2E テスト用の X.509 v3 Root CA + サーバー証明書 DER/PEM 生成器（Node OpenSSL 3 互換）。

use super::curve::{WeierstrassCurve, p256_generate_keypair};
use super::rsa::BigUint;
use super::sha2::{HashAlg, csprng_fill};

const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_SECP256R1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
const OID_SAN: &[u8] = &[0x55, 0x1d, 0x11];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
const OID_EXT_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
const OID_KP_SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];

pub struct TestServerPki {
    pub ca_pem: String,
    pub server_cert_der: Vec<u8>,
    pub server_secret_p256: BigUint,
}

pub fn generate_test_ca_and_server_cert(
    dns_names: &[&str],
    ipv4s: &[[u8; 4]],
) -> Result<TestServerPki, String> {
    let curve = WeierstrassCurve::p256();
    let (ca_sec, ca_pub) = p256_generate_keypair()?;
    let (srv_sec, srv_pub) = p256_generate_keypair()?;

    let ca_name = der_cn_name("Hibana Test Root CA");
    let srv_name = der_cn_name(dns_names.first().copied().unwrap_or("localhost"));

    // BasicConstraints(CA=TRUE, critical) + KeyUsage(keyCertSign|cRLSign, critical)
    let ca_bc = der_ext(
        OID_BASIC_CONSTRAINTS,
        true,
        &der_tlv(0x30, &der_tlv(0x01, &[0xff])),
    );
    let ca_ku = der_ext(OID_KEY_USAGE, true, &der_tlv(0x03, &[0x01, 0x06]));
    let mut ca_exts_inner = Vec::new();
    ca_exts_inner.extend_from_slice(&ca_bc);
    ca_exts_inner.extend_from_slice(&ca_ku);
    let ca_der =
        build_signed_p256_cert(&curve, &ca_name, &ca_name, &ca_pub, &ca_exts_inner, &ca_sec)?;

    // Server: BasicConstraints(CA=FALSE, critical) + KeyUsage(digitalSignature, critical) + ExtKeyUsage(serverAuth) + SAN
    let srv_bc = der_ext(OID_BASIC_CONSTRAINTS, true, &der_tlv(0x30, &[]));
    let srv_ku = der_ext(OID_KEY_USAGE, true, &der_tlv(0x03, &[0x07, 0x80]));
    let srv_eku = der_ext(
        OID_EXT_KEY_USAGE,
        false,
        &der_tlv(0x30, &der_tlv(0x06, OID_KP_SERVER_AUTH)),
    );
    let mut san_items = Vec::new();
    for &d in dns_names {
        san_items.extend_from_slice(&der_tlv(0x82, d.as_bytes()));
    }
    for ip in ipv4s {
        san_items.extend_from_slice(&der_tlv(0x87, ip));
    }
    let srv_san = der_ext(OID_SAN, false, &der_tlv(0x30, &san_items));
    let mut srv_exts_inner = Vec::new();
    srv_exts_inner.extend_from_slice(&srv_bc);
    srv_exts_inner.extend_from_slice(&srv_ku);
    srv_exts_inner.extend_from_slice(&srv_eku);
    srv_exts_inner.extend_from_slice(&srv_san);
    let srv_der = build_signed_p256_cert(
        &curve,
        &ca_name,
        &srv_name,
        &srv_pub,
        &srv_exts_inner,
        &ca_sec,
    )?;

    Ok(TestServerPki {
        ca_pem: encode_pem_cert(&ca_der),
        server_cert_der: srv_der,
        server_secret_p256: srv_sec,
    })
}

fn build_signed_p256_cert(
    curve: &WeierstrassCurve,
    issuer_tlv: &[u8],
    subject_tlv: &[u8],
    pub_sec1: &[u8],
    exts_seq_body: &[u8],
    signer_sec: &BigUint,
) -> Result<Vec<u8>, String> {
    let mut serial = [0u8; 16];
    csprng_fill(&mut serial)?;
    serial[0] &= 0x7f;
    serial[0] |= 0x01;

    let sig_alg = der_tlv(0x30, &der_tlv(0x06, OID_ECDSA_SHA256));
    let mut valid_body = Vec::new();
    valid_body.extend_from_slice(&der_tlv(0x18, b"20240101000000Z"));
    valid_body.extend_from_slice(&der_tlv(0x18, b"20350101000000Z"));
    let validity = der_tlv(0x30, &valid_body);

    let mut spki_alg = Vec::new();
    spki_alg.extend_from_slice(&der_tlv(0x06, OID_EC_PUBLIC_KEY));
    spki_alg.extend_from_slice(&der_tlv(0x06, OID_SECP256R1));
    let mut spki_bits = Vec::with_capacity(1 + pub_sec1.len());
    spki_bits.push(0x00);
    spki_bits.extend_from_slice(pub_sec1);
    let mut spki_body = Vec::new();
    spki_body.extend_from_slice(&der_tlv(0x30, &spki_alg));
    spki_body.extend_from_slice(&der_tlv(0x03, &spki_bits));
    let spki = der_tlv(0x30, &spki_body);

    let mut tbs_body = Vec::new();
    tbs_body.extend_from_slice(&der_tlv(0xa0, &der_tlv(0x02, &[0x02])));
    tbs_body.extend_from_slice(&der_tlv(0x02, &serial));
    tbs_body.extend_from_slice(&sig_alg);
    tbs_body.extend_from_slice(issuer_tlv);
    tbs_body.extend_from_slice(&validity);
    tbs_body.extend_from_slice(subject_tlv);
    tbs_body.extend_from_slice(&spki);
    tbs_body.extend_from_slice(&der_tlv(0xa3, &der_tlv(0x30, exts_seq_body)));
    let tbs = der_tlv(0x30, &tbs_body);

    let sig = curve.sign_ecdsa_der(signer_sec, HashAlg::Sha256, &tbs)?;
    let mut sig_bits = Vec::with_capacity(1 + sig.len());
    sig_bits.push(0x00);
    sig_bits.extend_from_slice(&sig);

    let mut cert_body = Vec::new();
    cert_body.extend_from_slice(&tbs);
    cert_body.extend_from_slice(&sig_alg);
    cert_body.extend_from_slice(&der_tlv(0x03, &sig_bits));
    Ok(der_tlv(0x30, &cert_body))
}

fn der_cn_name(cn: &str) -> Vec<u8> {
    let mut atv = Vec::new();
    atv.extend_from_slice(&der_tlv(0x06, OID_COMMON_NAME));
    atv.extend_from_slice(&der_tlv(0x0c, cn.as_bytes()));
    der_tlv(0x30, &der_tlv(0x31, &der_tlv(0x30, &atv)))
}

fn der_ext(oid: &[u8], critical: bool, val_der: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&der_tlv(0x06, oid));
    if critical {
        body.extend_from_slice(&der_tlv(0x01, &[0xff]));
    }
    body.extend_from_slice(&der_tlv(0x04, val_der));
    der_tlv(0x30, &body)
}

fn der_tlv(tag: u8, val: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + val.len());
    out.push(tag);
    let n = val.len();
    if n < 0x80 {
        out.push(n as u8);
    } else if n <= 0xff {
        out.push(0x81);
        out.push(n as u8);
    } else {
        out.push(0x82);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    }
    out.extend_from_slice(val);
    out
}

fn encode_pem_cert(der: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::with_capacity(der.len() * 4 / 3 + 32);
    let mut col = 0usize;
    let mut push_ch = |ch: char| {
        b64.push(ch);
        col += 1;
        if col == 64 {
            b64.push('\n');
            col = 0;
        }
    };
    let mut i = 0;
    while i + 3 <= der.len() {
        let t = (u32::from(der[i]) << 16) | (u32::from(der[i + 1]) << 8) | u32::from(der[i + 2]);
        push_ch(TABLE[((t >> 18) & 63) as usize] as char);
        push_ch(TABLE[((t >> 12) & 63) as usize] as char);
        push_ch(TABLE[((t >> 6) & 63) as usize] as char);
        push_ch(TABLE[(t & 63) as usize] as char);
        i += 3;
    }
    let rem = der.len() - i;
    if rem == 1 {
        let b0 = der[i];
        push_ch(TABLE[(b0 >> 2) as usize] as char);
        push_ch(TABLE[((b0 & 3) << 4) as usize] as char);
        push_ch('=');
        push_ch('=');
    } else if rem == 2 {
        let p = (u32::from(der[i]) << 8) | u32::from(der[i + 1]);
        push_ch(TABLE[((p >> 10) & 63) as usize] as char);
        push_ch(TABLE[((p >> 4) & 63) as usize] as char);
        push_ch(TABLE[((p << 2) & 63) as usize] as char);
        push_ch('=');
    }
    if !b64.ends_with('\n') {
        b64.push('\n');
    }
    format!("-----BEGIN CERTIFICATE-----\n{b64}-----END CERTIFICATE-----\n")
}
