//! 純 Rust X.509 (ASN.1 DER / PEM) 解析・RFC 6125 ホスト名照合・OS CA チェーン検証・テスト用 PKI 生成。
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::manual_div_ceil
)]

use super::curve::{WeierstrassCurve, ed25519_verify};
use super::rsa::{BigUint, verify_rsa_pkcs1_v15, verify_rsa_pss};
use super::sha2::HashAlg;
use std::net::IpAddr;
use std::time::{SystemTime, UNIX_EPOCH};

const OID_RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_RSASSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
const OID_RSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const OID_RSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_SECP256R1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_SECP384R1: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];
const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
const OID_SAN: &[u8] = &[0x55, 0x1d, 0x11];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];

#[derive(Debug, Clone)]
pub enum CertPublicKey {
    Rsa { n: Vec<u8>, e: Vec<u8> },
    P256(Vec<u8>),
    P384(Vec<u8>),
    Ed25519([u8; 32]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertSigAlg {
    RsaPkcs1Sha256,
    RsaPkcs1Sha384,
    RsaPssSha256,
    RsaPssSha384,
    EcdsaSha256,
    EcdsaSha384,
    Ed25519,
}

#[derive(Debug, Clone)]
pub struct ParsedCert {
    pub tbs_raw: Vec<u8>,
    pub issuer_raw: Vec<u8>,
    pub subject_raw: Vec<u8>,
    pub not_before: i64,
    pub not_after: i64,
    pub spki: CertPublicKey,
    pub dns_sans: Vec<String>,
    pub ip_sans: Vec<Vec<u8>>,
    pub subject_cn: Option<String>,
    pub is_ca: bool,
    pub sig_alg: CertSigAlg,
    pub sig_bytes: Vec<u8>,
}

#[derive(Clone, Copy)]
struct DerReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> DerReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn peek_tag(&self) -> Option<u8> {
        self.buf.get(self.pos).copied()
    }

    fn next_tlv(&mut self) -> Result<(u8, &'a [u8], &'a [u8]), String> {
        let start = self.pos;
        let &tag = self
            .buf
            .get(self.pos)
            .ok_or_else(|| "DER 末尾に達しました".to_string())?;
        self.pos += 1;
        let &len0 = self
            .buf
            .get(self.pos)
            .ok_or_else(|| "DER 長さバイトが欠落しています".to_string())?;
        self.pos += 1;
        let len = if (len0 & 0x80) == 0 {
            len0 as usize
        } else {
            let nbytes = (len0 & 0x7f) as usize;
            if nbytes == 0 || nbytes > 4 || self.pos + nbytes > self.buf.len() {
                return Err("不正な DER 長さエンコーディングです".into());
            }
            let mut acc = 0usize;
            for _ in 0..nbytes {
                acc = (acc << 8) | (self.buf[self.pos] as usize);
                self.pos += 1;
            }
            acc
        };
        if self.pos + len > self.buf.len() {
            return Err("DER 要素がバッファ境界を超えています".into());
        }
        let val = &self.buf[self.pos..self.pos + len];
        self.pos += len;
        let raw = &self.buf[start..self.pos];
        Ok((tag, raw, val))
    }

    fn expect_tag(&mut self, want: u8) -> Result<(&'a [u8], &'a [u8]), String> {
        let (tag, raw, val) = self.next_tlv()?;
        if tag != want {
            return Err(format!(
                "DER タグ不一致: 期待 0x{want:02x}, 実際 0x{tag:02x}"
            ));
        }
        Ok((raw, val))
    }
}

pub fn parse_x509_der(der: &[u8]) -> Result<ParsedCert, String> {
    let mut top = DerReader::new(der);
    let (_, cert_val) = top.expect_tag(0x30)?;
    let mut cert_r = DerReader::new(cert_val);

    let (tbs_raw, tbs_val) = cert_r.expect_tag(0x30)?;
    let (_, sig_alg_val) = cert_r.expect_tag(0x30)?;
    let (_, sig_bit_val) = cert_r.expect_tag(0x03)?;
    if sig_bit_val.is_empty() || sig_bit_val[0] != 0 {
        return Err("X.509 署名 BIT STRING が不正です".into());
    }
    let sig_bytes = sig_bit_val[1..].to_vec();
    let sig_alg = parse_sig_alg(sig_alg_val)?;

    let mut tbs = DerReader::new(tbs_val);
    if tbs.peek_tag() == Some(0xa0) {
        let _ = tbs.next_tlv()?; // version [0] EXPLICIT
    }
    let _ = tbs.expect_tag(0x02)?; // serialNumber
    let _ = tbs.expect_tag(0x30)?; // signature
    let (issuer_raw, _) = tbs.expect_tag(0x30)?;
    let (_, validity_val) = tbs.expect_tag(0x30)?;
    let (not_before, not_after) = parse_validity(validity_val)?;
    let (subject_raw, subject_val) = tbs.expect_tag(0x30)?;
    let subject_cn = extract_cn(subject_val);
    let (_, spki_val) = tbs.expect_tag(0x30)?;
    let spki = parse_spki(spki_val)?;

    let mut dns_sans = Vec::new();
    let mut ip_sans = Vec::new();
    let mut is_ca = false;

    while !tbs.is_empty() {
        let (tag, _, val) = tbs.next_tlv()?;
        if tag == 0xa3 {
            let mut ext_wrap = DerReader::new(val);
            let (_, exts_seq) = ext_wrap.expect_tag(0x30)?;
            let mut exts = DerReader::new(exts_seq);
            while !exts.is_empty() {
                let (_, ext_val) = exts.expect_tag(0x30)?;
                let mut er = DerReader::new(ext_val);
                let (_, oid) = er.expect_tag(0x06)?;
                if er.peek_tag() == Some(0x01) {
                    let _ = er.next_tlv()?; // critical BOOLEAN
                }
                let (_, octets) = er.expect_tag(0x04)?;
                if oid == OID_SAN {
                    parse_san_ext(octets, &mut dns_sans, &mut ip_sans)?;
                } else if oid == OID_BASIC_CONSTRAINTS {
                    is_ca = parse_basic_constraints(octets);
                }
            }
        }
    }

    Ok(ParsedCert {
        tbs_raw: tbs_raw.to_vec(),
        issuer_raw: issuer_raw.to_vec(),
        subject_raw: subject_raw.to_vec(),
        not_before,
        not_after,
        spki,
        dns_sans,
        ip_sans,
        subject_cn,
        is_ca,
        sig_alg,
        sig_bytes,
    })
}

fn parse_sig_alg(alg_seq: &[u8]) -> Result<CertSigAlg, String> {
    let mut r = DerReader::new(alg_seq);
    let (_, oid) = r.expect_tag(0x06)?;
    if oid == OID_RSA_SHA256 {
        Ok(CertSigAlg::RsaPkcs1Sha256)
    } else if oid == OID_RSA_SHA384 {
        Ok(CertSigAlg::RsaPkcs1Sha384)
    } else if oid == OID_ECDSA_SHA256 {
        Ok(CertSigAlg::EcdsaSha256)
    } else if oid == OID_ECDSA_SHA384 {
        Ok(CertSigAlg::EcdsaSha384)
    } else if oid == OID_ED25519 {
        Ok(CertSigAlg::Ed25519)
    } else if oid == OID_RSASSA_PSS {
        let mut hash_alg = CertSigAlg::RsaPssSha256;
        if !r.is_empty() && r.peek_tag() == Some(0x30) {
            let (_, params) = r.expect_tag(0x30)?;
            let mut pr = DerReader::new(params);
            while !pr.is_empty() {
                let (ptag, _, pval) = pr.next_tlv()?;
                if ptag == 0xa0 {
                    let mut hr = DerReader::new(pval);
                    if let Ok((_, hseq)) = hr.expect_tag(0x30) {
                        let mut ho = DerReader::new(hseq);
                        if let Ok((_, hoid)) = ho.expect_tag(0x06) {
                            if hoid == OID_SHA384 {
                                hash_alg = CertSigAlg::RsaPssSha384;
                            } else if hoid == OID_SHA256 {
                                hash_alg = CertSigAlg::RsaPssSha256;
                            }
                        }
                    }
                }
            }
        }
        Ok(hash_alg)
    } else {
        Err("未対応の X.509 署名アルゴリズム OID です".into())
    }
}

fn parse_spki(spki_val: &[u8]) -> Result<CertPublicKey, String> {
    let mut r = DerReader::new(spki_val);
    let (_, alg_val) = r.expect_tag(0x30)?;
    let (_, bit_val) = r.expect_tag(0x03)?;
    if bit_val.is_empty() || bit_val[0] != 0 {
        return Err("SPKI BIT STRING が不正です".into());
    }
    let key_bits = &bit_val[1..];

    let mut ar = DerReader::new(alg_val);
    let (_, oid) = ar.expect_tag(0x06)?;
    if oid == OID_RSA_ENCRYPTION || oid == OID_RSASSA_PSS {
        let mut kr = DerReader::new(key_bits);
        let (_, seq) = kr.expect_tag(0x30)?;
        let mut sr = DerReader::new(seq);
        let (_, n_raw) = sr.expect_tag(0x02)?;
        let (_, e_raw) = sr.expect_tag(0x02)?;
        Ok(CertPublicKey::Rsa {
            n: strip_leading_zero(n_raw).to_vec(),
            e: strip_leading_zero(e_raw).to_vec(),
        })
    } else if oid == OID_EC_PUBLIC_KEY {
        let (_, curve_oid) = ar.expect_tag(0x06)?;
        if curve_oid == OID_SECP256R1 {
            Ok(CertPublicKey::P256(key_bits.to_vec()))
        } else if curve_oid == OID_SECP384R1 {
            Ok(CertPublicKey::P384(key_bits.to_vec()))
        } else {
            Err("未対応の EC 曲線 OID です".into())
        }
    } else if oid == OID_ED25519 {
        let pk: [u8; 32] = key_bits
            .try_into()
            .map_err(|_| "Ed25519 公開鍵長が不正です".to_string())?;
        Ok(CertPublicKey::Ed25519(pk))
    } else {
        Err("未対応の公開鍵アルゴリズム OID です".into())
    }
}

fn strip_leading_zero(mut s: &[u8]) -> &[u8] {
    while s.len() > 1 && s[0] == 0 {
        s = &s[1..];
    }
    s
}

fn parse_san_ext(
    octets: &[u8],
    dns_out: &mut Vec<String>,
    ip_out: &mut Vec<Vec<u8>>,
) -> Result<(), String> {
    let mut r = DerReader::new(octets);
    let (_, seq) = r.expect_tag(0x30)?;
    let mut sr = DerReader::new(seq);
    while !sr.is_empty() {
        let (tag, _, val) = sr.next_tlv()?;
        if tag == 0x82 {
            if let Ok(s) = std::str::from_utf8(val) {
                dns_out.push(s.to_ascii_lowercase());
            }
        } else if tag == 0x87 && (val.len() == 4 || val.len() == 16) {
            ip_out.push(val.to_vec());
        }
    }
    Ok(())
}

fn parse_basic_constraints(octets: &[u8]) -> bool {
    let mut r = DerReader::new(octets);
    let Ok((_, seq)) = r.expect_tag(0x30) else {
        return false;
    };
    let mut sr = DerReader::new(seq);
    if sr.peek_tag() == Some(0x01)
        && let Ok((_, bval)) = sr.expect_tag(0x01)
    {
        return bval.first().is_some_and(|&v| v != 0);
    }
    false
}

fn extract_cn(name_seq: &[u8]) -> Option<String> {
    let mut r = DerReader::new(name_seq);
    while !r.is_empty() {
        let (_, set_val) = r.expect_tag(0x31).ok()?;
        let mut set_r = DerReader::new(set_val);
        while !set_r.is_empty() {
            let (_, atv_val) = set_r.expect_tag(0x30).ok()?;
            let mut atv = DerReader::new(atv_val);
            let (_, oid) = atv.expect_tag(0x06).ok()?;
            let (_, _, v) = atv.next_tlv().ok()?;
            if oid == OID_COMMON_NAME {
                return std::str::from_utf8(v).ok().map(|s| s.to_ascii_lowercase());
            }
        }
    }
    None
}

fn parse_validity(val: &[u8]) -> Result<(i64, i64), String> {
    let mut r = DerReader::new(val);
    let (t1, _, v1) = r.next_tlv()?;
    let (t2, _, v2) = r.next_tlv()?;
    Ok((parse_asn1_time(t1, v1)?, parse_asn1_time(t2, v2)?))
}

fn parse_asn1_time(tag: u8, bytes: &[u8]) -> Result<i64, String> {
    let s = std::str::from_utf8(bytes).map_err(|_| "ASN.1 時刻が UTF-8 ではありません")?;
    let (year, rest) = match tag {
        0x17 => {
            if s.len() < 13 {
                return Err("UTCTime が短すぎます".into());
            }
            let yy: i64 = s[0..2].parse().map_err(|_| "UTCTime 年が不正です")?;
            let y = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            (y, &s[2..])
        }
        0x18 => {
            if s.len() < 15 {
                return Err("GeneralizedTime が短すぎます".into());
            }
            let y: i64 = s[0..4]
                .parse()
                .map_err(|_| "GeneralizedTime 年が不正です")?;
            (y, &s[4..])
        }
        _ => return Err("未知の ASN.1 時刻タグです".into()),
    };
    let month: i64 = rest[0..2].parse().map_err(|_| "時刻の月が不正です")?;
    let day: i64 = rest[2..4].parse().map_err(|_| "時刻の日が不正です")?;
    let hour: i64 = rest[4..6].parse().map_err(|_| "時刻の時が不正です")?;
    let min: i64 = rest[6..8].parse().map_err(|_| "時刻の分が不正です")?;
    let sec: i64 = rest[8..10].parse().map_err(|_| "時刻の秒が不正です")?;
    Ok(days_from_civil(year, month, day) * 86_400 + hour * 3600 + min * 60 + sec)
}

fn days_from_civil(mut y: i64, m: i64, d: i64) -> i64 {
    if m <= 2 {
        y -= 1;
    }
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_ecdsa_der_sig(sig: &[u8]) -> Option<(BigUint, BigUint)> {
    let mut r = DerReader::new(sig);
    let (_, seq) = r.expect_tag(0x30).ok()?;
    let mut sr = DerReader::new(seq);
    let (_, r_bytes) = sr.expect_tag(0x02).ok()?;
    let (_, s_bytes) = sr.expect_tag(0x02).ok()?;
    if !sr.is_empty() || r_bytes.is_empty() || s_bytes.is_empty() {
        return None;
    }
    if (r_bytes[0] & 0x80) != 0 || (s_bytes[0] & 0x80) != 0 {
        return None;
    }
    Some((
        BigUint::from_be_bytes(strip_leading_zero(r_bytes)),
        BigUint::from_be_bytes(strip_leading_zero(s_bytes)),
    ))
}

pub fn verify_signature_with_key(
    key: &CertPublicKey,
    scheme_or_alg: SignatureVerifyMode,
    msg: &[u8],
    sig: &[u8],
) -> bool {
    match (key, scheme_or_alg) {
        (CertPublicKey::Rsa { n, e }, SignatureVerifyMode::RsaPkcs1(alg)) => {
            verify_rsa_pkcs1_v15(n, e, alg, msg, sig)
        }
        (CertPublicKey::Rsa { n, e }, SignatureVerifyMode::RsaPss(alg)) => {
            verify_rsa_pss(n, e, alg, msg, sig)
        }
        (CertPublicKey::P256(pub_sec1), SignatureVerifyMode::Ecdsa(alg)) => {
            let Some((r, s)) = parse_ecdsa_der_sig(sig) else {
                return false;
            };
            WeierstrassCurve::p256().verify_ecdsa(pub_sec1, alg, msg, &r, &s)
        }
        (CertPublicKey::P384(pub_sec1), SignatureVerifyMode::Ecdsa(alg)) => {
            let Some((r, s)) = parse_ecdsa_der_sig(sig) else {
                return false;
            };
            WeierstrassCurve::p384().verify_ecdsa(pub_sec1, alg, msg, &r, &s)
        }
        (CertPublicKey::Ed25519(pk), SignatureVerifyMode::Ed25519) => ed25519_verify(pk, msg, sig),
        _ => false,
    }
}

#[derive(Debug, Clone, Copy)]
pub enum SignatureVerifyMode {
    RsaPkcs1(HashAlg),
    RsaPss(HashAlg),
    Ecdsa(HashAlg),
    Ed25519,
}

impl SignatureVerifyMode {
    pub fn from_cert_alg(alg: CertSigAlg) -> Self {
        match alg {
            CertSigAlg::RsaPkcs1Sha256 => Self::RsaPkcs1(HashAlg::Sha256),
            CertSigAlg::RsaPkcs1Sha384 => Self::RsaPkcs1(HashAlg::Sha384),
            CertSigAlg::RsaPssSha256 => Self::RsaPss(HashAlg::Sha256),
            CertSigAlg::RsaPssSha384 => Self::RsaPss(HashAlg::Sha384),
            CertSigAlg::EcdsaSha256 => Self::Ecdsa(HashAlg::Sha256),
            CertSigAlg::EcdsaSha384 => Self::Ecdsa(HashAlg::Sha384),
            CertSigAlg::Ed25519 => Self::Ed25519,
        }
    }

    pub fn from_tls13_scheme(scheme: u16) -> Option<Self> {
        match scheme {
            0x0403 => Some(Self::Ecdsa(HashAlg::Sha256)),
            0x0503 => Some(Self::Ecdsa(HashAlg::Sha384)),
            0x0804 => Some(Self::RsaPss(HashAlg::Sha256)),
            0x0805 => Some(Self::RsaPss(HashAlg::Sha384)),
            0x0807 => Some(Self::Ed25519),
            0x0401 => Some(Self::RsaPkcs1(HashAlg::Sha256)),
            0x0501 => Some(Self::RsaPkcs1(HashAlg::Sha384)),
            _ => None,
        }
    }
}

pub fn verify_hostname(cert: &ParsedCert, host: &str) -> bool {
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        let want: Vec<u8> = match ip {
            IpAddr::V4(v4) => v4.octets().to_vec(),
            IpAddr::V6(v6) => v6.octets().to_vec(),
        };
        return cert.ip_sans.contains(&want);
    }
    let host_low = trimmed.trim_end_matches('.').to_ascii_lowercase();
    if !cert.dns_sans.is_empty() {
        return cert
            .dns_sans
            .iter()
            .any(|pat| dns_pattern_matches(pat.trim_end_matches('.'), &host_low));
    }
    cert.subject_cn
        .as_deref()
        .is_some_and(|cn| dns_pattern_matches(cn.trim_end_matches('.'), &host_low))
}

fn dns_pattern_matches(pattern: &str, host: &str) -> bool {
    if pattern == host {
        return true;
    }
    if let Some(suffix) = pattern.strip_prefix("*.") {
        if !suffix.contains('.') || host.len() <= suffix.len() + 1 {
            return false;
        }
        if let Some(prefix) = host.strip_suffix(suffix)
            && let Some(first_label) = prefix.strip_suffix('.')
        {
            return !first_label.is_empty() && !first_label.contains('.');
        }
    }
    false
}

pub fn decode_pem_certs(pem_text: &str) -> Vec<Vec<u8>> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut out = Vec::new();
    let mut rest = pem_text;
    while let Some(s) = rest.find(BEGIN) {
        let after = &rest[s + BEGIN.len()..];
        let Some(e) = after.find(END) else {
            break;
        };
        if let Some(der) = b64_decode_pem(&after[..e]) {
            out.push(der);
        }
        rest = &after[e + END.len()..];
    }
    out
}

fn b64_decode_pem(s: &str) -> Option<Vec<u8>> {
    let mut sextets = Vec::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        sextets.push(v);
    }
    if sextets.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(sextets.len() * 3 / 4);
    let mut i = 0;
    while i + 4 <= sextets.len() {
        let t = (u32::from(sextets[i]) << 18)
            | (u32::from(sextets[i + 1]) << 12)
            | (u32::from(sextets[i + 2]) << 6)
            | u32::from(sextets[i + 3]);
        out.push((t >> 16) as u8);
        out.push((t >> 8) as u8);
        out.push(t as u8);
        i += 4;
    }
    let rem = sextets.len() - i;
    if rem == 2 {
        let t = (u32::from(sextets[i]) << 2) | (u32::from(sextets[i + 1]) >> 4);
        out.push(t as u8);
    } else if rem == 3 {
        let t = (u32::from(sextets[i]) << 12)
            | (u32::from(sextets[i + 1]) << 6)
            | u32::from(sextets[i + 2]);
        out.push((t >> 10) as u8);
        out.push((t >> 2) as u8);
    }
    Some(out)
}

fn load_system_ca_ders() -> Result<Vec<Vec<u8>>, String> {
    for env_key in ["SSL_CERT_FILE", "CURL_CA_BUNDLE"] {
        if let Ok(custom) = std::env::var(env_key)
            && !custom.is_empty()
        {
            let pem = std::fs::read_to_string(&custom)
                .map_err(|e| format!("{env_key} ({custom}) を読めません: {e}"))?;
            let ders = decode_pem_certs(&pem);
            if ders.is_empty() {
                return Err(format!("{env_key} ({custom}) に有効な証明書がありません"));
            }
            return Ok(ders);
        }
    }
    const CANDIDATES: &[&str] = &[
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/cert.pem",
        "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
        "/etc/ssl/ca-bundle.pem",
        r"C:\Program Files\Git\mingw64\etc\ssl\certs\ca-bundle.crt",
        r"C:\Program Files\Git\usr\ssl\certs\ca-bundle.crt",
    ];
    for path in CANDIDATES {
        if let Ok(pem) = std::fs::read_to_string(path) {
            let ders = decode_pem_certs(&pem);
            if !ders.is_empty() {
                return Ok(ders);
            }
        }
    }
    Err(
        "システムのルート CA 証明書バンドルが見つかりません（SSL_CERT_FILE を指定してください）"
            .into(),
    )
}

/// DER 証明書から `subject` TLV のみ高速抽出する（140 枚のルート CA を全パースせずに照合するため）。
fn quick_extract_subject_raw(der: &[u8]) -> Option<&[u8]> {
    let mut top = DerReader::new(der);
    let (_, cert_val) = top.expect_tag(0x30).ok()?;
    let mut cert_r = DerReader::new(cert_val);
    let (_, tbs_val) = cert_r.expect_tag(0x30).ok()?;
    let mut tbs = DerReader::new(tbs_val);
    if tbs.peek_tag() == Some(0xa0) {
        let _ = tbs.next_tlv().ok()?;
    }
    let _ = tbs.expect_tag(0x02).ok()?;
    let _ = tbs.expect_tag(0x30).ok()?;
    let _ = tbs.expect_tag(0x30).ok()?;
    let _ = tbs.expect_tag(0x30).ok()?;
    let (subj_raw, _) = tbs.expect_tag(0x30).ok()?;
    Some(subj_raw)
}

pub fn verify_server_cert_chain(chain_ders: &[Vec<u8>], host: &str) -> Result<ParsedCert, String> {
    if chain_ders.is_empty() {
        return Err("サーバーから TLS 証明書が提示されませんでした".into());
    }
    let mut chain = Vec::with_capacity(chain_ders.len());
    for raw in chain_ders {
        chain.push(parse_x509_der(raw)?);
    }
    let leaf = &chain[0];
    if !verify_hostname(leaf, host) {
        return Err(format!(
            "TLS 証明書のホスト名が一致しません (接続先: {host})"
        ));
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    for c in &chain {
        if now < c.not_before || now > c.not_after {
            return Err("TLS 証明書の有効期限外です".into());
        }
    }

    let root_ders = load_system_ca_ders()?;

    // 各リンクを検証し、任意の段階で信頼済みルート CA に到達すれば成功（クロス署名中間 CA 対応）
    let mut cur = &chain[0];
    for hop in 0..8 {
        if try_verify_against_roots(cur, &root_ders, now) {
            return Ok(chain.into_iter().next().unwrap());
        }
        let next_opt = if hop + 1 < chain.len() && chain[hop + 1].subject_raw == cur.issuer_raw {
            Some(&chain[hop + 1])
        } else {
            chain.iter().skip(1).find(|cand| {
                cand.subject_raw == cur.issuer_raw && cand.subject_raw != cur.subject_raw
            })
        };
        let Some(issuer) = next_opt else {
            break;
        };
        if !issuer.is_ca {
            return Err("TLS 中間証明書に CA 権限 (BasicConstraints) がありません".into());
        }
        if !verify_signature_with_key(
            &issuer.spki,
            SignatureVerifyMode::from_cert_alg(cur.sig_alg),
            &cur.tbs_raw,
            &cur.sig_bytes,
        ) {
            return Err("TLS 中間証明書の署名検証に失敗しました".into());
        }
        cur = issuer;
    }

    Err("信頼されたルート CA への TLS 証明書チェーン検証に失敗しました".into())
}

fn try_verify_against_roots(target: &ParsedCert, root_ders: &[Vec<u8>], now: i64) -> bool {
    for rder in root_ders {
        if quick_extract_subject_raw(rder) != Some(target.issuer_raw.as_slice()) {
            continue;
        }
        let Ok(root) = parse_x509_der(rder) else {
            continue;
        };
        if now < root.not_before || now > root.not_after {
            continue;
        }
        // 自己署名ルート自身と完全一致する場合、またはルート公開鍵で target の署名が通る場合
        if verify_signature_with_key(
            &root.spki,
            SignatureVerifyMode::from_cert_alg(target.sig_alg),
            &target.tbs_raw,
            &target.sig_bytes,
        ) {
            return true;
        }
    }
    false
}

pub use super::x509_test_pki::{TestServerPki, generate_test_ca_and_server_cert};
