//! Linux 静的 ELF64 用内蔵ランタイム Part 4: ASN.1 DER / X.509v3 証明書チェーン・SAN ホスト名・OS ルート CA バンドル検証。

pub const LINUX_RT_X509: &str = r#"
struct DerTlv {
    tag: int,
    val_start: int,
    val_end: int,
    tlv_start: int,
    next_off: int,
}

fn der_read_tlv(bs: Vec<Byte>, off: int, limit: int) -> Option<DerTlv> {
    if off + 2 > limit || limit > len(bs) {
        return None
    }
    let tag = __vec_u8_at(bs, off)
    let b1 = __vec_u8_at(bs, off + 1)
    let mut vlen = 0
    let mut hdr_end = off + 2
    if b1 < 0x80 {
        vlen = b1
    } else {
        let nbytes = b1.bit_and(0x7f)
        if nbytes == 0 || nbytes > 4 || off + 2 + nbytes > limit {
            return None
        }
        let mut k = 0
        while k < nbytes {
            vlen = vlen.bit_shl(8).bit_or(__vec_u8_at(bs, off + 2 + k))
            k = k + 1
        }
        hdr_end = off + 2 + nbytes
    }
    let vend = hdr_end + vlen
    if vend > limit {
        return None
    }
    Some(DerTlv {
        tag: tag,
        val_start: hdr_end,
        val_end: vend,
        tlv_start: off,
        next_off: vend,
    })
}

fn der_strip_leading_zero(bs: Vec<Byte>) -> Vec<Byte> {
    let mut i = 0
    while i + 1 < len(bs) && __vec_u8_at(bs, i) == 0 {
        i = i + 1
    }
    __vec_u8_slice(bs, i, len(bs))
}

fn parse_ecdsa_sig_der(sig_der: Vec<Byte>) -> Option<Pair<int, int>> {
    let seq = match der_read_tlv(sig_der, 0, len(sig_der)) {
        Some(t) -> t,
        None -> return None,
    }
    if seq.tag != 0x30 || seq.next_off != len(sig_der) {
        return None
    }
    let r_tlv = match der_read_tlv(sig_der, seq.val_start, seq.val_end) {
        Some(t) -> t,
        None -> return None,
    }
    if r_tlv.tag != 0x02 {
        return None
    }
    let s_tlv = match der_read_tlv(sig_der, r_tlv.next_off, seq.val_end) {
        Some(t) -> t,
        None -> return None,
    }
    if s_tlv.tag != 0x02 || s_tlv.next_off != seq.val_end {
        return None
    }
    let r_raw = der_strip_leading_zero(__vec_u8_slice(sig_der, r_tlv.val_start, r_tlv.val_end))
    let s_raw = der_strip_leading_zero(__vec_u8_slice(sig_der, s_tlv.val_start, s_tlv.val_end))
    Some(Pair { first: bn_from_be(r_raw), second: bn_from_be(s_raw) })
}

fn parse_rsa_pubkey_der(spki_bits: Vec<Byte>) -> Option<Pair<Vec<Byte>, Vec<Byte>>> {
    let seq = match der_read_tlv(spki_bits, 0, len(spki_bits)) {
        Some(t) -> t,
        None -> return None,
    }
    if seq.tag != 0x30 {
        return None
    }
    let n_tlv = match der_read_tlv(spki_bits, seq.val_start, seq.val_end) {
        Some(t) -> t,
        None -> return None,
    }
    let e_tlv = match der_read_tlv(spki_bits, n_tlv.next_off, seq.val_end) {
        Some(t) -> t,
        None -> return None,
    }
    if n_tlv.tag != 0x02 || e_tlv.tag != 0x02 {
        return None
    }
    let n_raw = der_strip_leading_zero(__vec_u8_slice(spki_bits, n_tlv.val_start, n_tlv.val_end))
    let e_raw = der_strip_leading_zero(__vec_u8_slice(spki_bits, e_tlv.val_start, e_tlv.val_end))
    Some(Pair { first: n_raw, second: e_raw })
}

fn parse_2dig(bs: Vec<Byte>, off: int) -> int {
    let a = __vec_u8_at(bs, off) - 48
    let b = __vec_u8_at(bs, off + 1) - 48
    if a < 0 || a > 9 || b < 0 || b > 9 {
        return -1
    }
    a * 10 + b
}

// Howard Hinnant days_from_civil(y, m, d) -> Unix epoch seconds
fn asn1_time_to_unix(tag: int, raw: Vec<Byte>) -> Option<int> {
    let mut year = 0
    let mut p = 0
    if tag == 0x17 {
        if len(raw) < 13 {
            return None
        }
        let yy = parse_2dig(raw, 0)
        if yy < 0 {
            return None
        }
        year = if yy >= 50 { 1900 + yy } else { 2000 + yy }
        p = 2
    } else if tag == 0x18 {
        if len(raw) < 15 {
            return None
        }
        let c1 = parse_2dig(raw, 0)
        let c2 = parse_2dig(raw, 2)
        if c1 < 0 || c2 < 0 {
            return None
        }
        year = c1 * 100 + c2
        p = 4
    } else {
        return None
    }
    let mon = parse_2dig(raw, p)
    let day = parse_2dig(raw, p + 2)
    let hr = parse_2dig(raw, p + 4)
    let mn = parse_2dig(raw, p + 6)
    let sc = parse_2dig(raw, p + 8)
    if mon < 1 || mon > 12 || day < 1 || day > 31 || hr < 0 || hr > 23 || mn < 0 || mn > 59 || sc < 0 || sc > 60 {
        return None
    }
    let y_adj = if mon <= 2 { year - 1 } else { year }
    let era = if y_adj >= 0 { y_adj / 400 } else { (y_adj - 399) / 400 }
    let yoe = y_adj - era * 400
    let m_adj = if mon > 2 { mon - 3 } else { mon + 9 }
    let doy = (153 * m_adj + 2) / 5 + day - 1
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy
    let days = era * 146097 + doe - 719468
    Some(days * 86400 + hr * 3600 + mn * 60 + sc)
}

// key_kind: 1 = RSA, 2 = P256, 3 = P384, 4 = Ed25519
// sig_mode: 1 = RSA-PKCS1-256, 2 = RSA-PKCS1-384, 3 = RSA-PSS-256, 4 = RSA-PSS-384, 5 = ECDSA-256, 6 = ECDSA-384, 7 = Ed25519
struct X509Cert {
    tbs_raw: Vec<Byte>,
    issuer_raw: Vec<Byte>,
    subject_raw: Vec<Byte>,
    subject_cn: Option<String>,
    not_before: int,
    not_after: int,
    key_kind: int,
    pub_key_bytes: Vec<Byte>,
    dns_sans: Vec<String>,
    ip_sans: Vec<Vec<Byte>>,
    is_ca: bool,
    sig_mode: int,
    sig_bytes: Vec<Byte>,
}

fn classify_sig_alg_seq(der: Vec<Byte>, seq: DerTlv) -> int {
    let oid_tlv = match der_read_tlv(der, seq.val_start, seq.val_end) {
        Some(t) -> t,
        None -> return 0,
    }
    if oid_tlv.tag != 0x06 {
        return 0
    }
    let oid = __vec_u8_slice(der, oid_tlv.val_start, oid_tlv.val_end)
    if bytes_eq(oid, [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]) {
        return 5
    }
    if bytes_eq(oid, [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03]) {
        return 6
    }
    if bytes_eq(oid, [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b]) {
        return 1
    }
    if bytes_eq(oid, [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c]) {
        return 2
    }
    if bytes_eq(oid, [0x2b, 0x65, 0x70]) {
        return 7
    }
    if bytes_eq(oid, [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a]) {
        let params_raw = __vec_u8_slice(der, oid_tlv.next_off, seq.val_end)
        if bytes_contains(params_raw, [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02]) {
            return 4
        }
        return 3
    }
    0
}

fn extract_cn_from_name(der: Vec<Byte>, name_tlv: DerTlv) -> Option<String> {
    let mut p = name_tlv.val_start
    while p < name_tlv.val_end {
        let rdn = match der_read_tlv(der, p, name_tlv.val_end) {
            Some(t) -> t,
            None -> break,
        }
        let mut q = rdn.val_start
        while q < rdn.val_end {
            let atv = match der_read_tlv(der, q, rdn.val_end) {
                Some(t) -> t,
                None -> break,
            }
            if atv.tag == 0x30 {
                match der_read_tlv(der, atv.val_start, atv.val_end) {
                    Some(ot) -> {
                        let oid = __vec_u8_slice(der, ot.val_start, ot.val_end)
                        if ot.tag == 0x06 && bytes_eq(oid, [0x55, 0x04, 0x03]) {
                            match der_read_tlv(der, ot.next_off, atv.val_end) {
                                Some(vt) -> {
                                    let s = from_utf8_bytes(__vec_u8_slice(der, vt.val_start, vt.val_end)).unwrap_or('')
                                    if len(s) > 0 {
                                        return Some(s)
                                    }
                                },
                                None -> {},
                            }
                        }
                    },
                    None -> {},
                }
            }
            q = atv.next_off
        }
        p = rdn.next_off
    }
    None
}

fn parse_x509_der(der: Vec<Byte>) -> Result<X509Cert, String> {
    let root = match der_read_tlv(der, 0, len(der)) {
        Some(t) -> t,
        None -> return Err('X.509 DER 先頭 SEQUENCE が不正です'),
    }
    if root.tag != 0x30 {
        return Err('X.509 証明書が SEQUENCE ではありません')
    }
    let tbs = match der_read_tlv(der, root.val_start, root.val_end) {
        Some(t) -> t,
        None -> return Err('X.509 TBSCertificate が欠落しています'),
    }
    let outer_alg = match der_read_tlv(der, tbs.next_off, root.val_end) {
        Some(t) -> t,
        None -> return Err('X.509 署名アルゴリズムが欠落しています'),
    }
    let sig_tlv = match der_read_tlv(der, outer_alg.next_off, root.val_end) {
        Some(t) -> t,
        None -> return Err('X.509 署名 BIT STRING が欠落しています'),
    }
    if tbs.tag != 0x30 || outer_alg.tag != 0x30 || sig_tlv.tag != 0x03 || sig_tlv.val_start >= sig_tlv.val_end {
        return Err('X.509 外枠フィールドが不正です')
    }
    if __vec_u8_at(der, sig_tlv.val_start) != 0 {
        return Err('X.509 署名 BIT STRING の未使用ビット数が 0 ではありません')
    }
    let sig_bytes = __vec_u8_slice(der, sig_tlv.val_start + 1, sig_tlv.val_end)
    let sig_mode = classify_sig_alg_seq(der, outer_alg)
    let tbs_raw = __vec_u8_slice(der, tbs.tlv_start, tbs.next_off)

    let mut tp = tbs.val_start
    let first_f = match der_read_tlv(der, tp, tbs.val_end) {
        Some(t) -> t,
        None -> return Err('TBSCertificate が空です'),
    }
    let serial_tlv = if first_f.tag == 0xa0 {
        match der_read_tlv(der, first_f.next_off, tbs.val_end) {
            Some(t) -> t,
            None -> return Err('X.509 シリアル番号が欠落しています'),
        }
    } else {
        first_f
    }
    let inner_alg = match der_read_tlv(der, serial_tlv.next_off, tbs.val_end) {
        Some(t) -> t,
        None -> return Err('TBS 署名アルゴリズムが欠落しています'),
    }
    let issuer_tlv = match der_read_tlv(der, inner_alg.next_off, tbs.val_end) {
        Some(t) -> t,
        None -> return Err('X.509 Issuer が欠落しています'),
    }
    let valid_tlv = match der_read_tlv(der, issuer_tlv.next_off, tbs.val_end) {
        Some(t) -> t,
        None -> return Err('X.509 Validity が欠落しています'),
    }
    let subject_tlv = match der_read_tlv(der, valid_tlv.next_off, tbs.val_end) {
        Some(t) -> t,
        None -> return Err('X.509 Subject が欠落しています'),
    }
    let spki_tlv = match der_read_tlv(der, subject_tlv.next_off, tbs.val_end) {
        Some(t) -> t,
        None -> return Err('X.509 SubjectPublicKeyInfo が欠落しています'),
    }

    let nb_tlv = match der_read_tlv(der, valid_tlv.val_start, valid_tlv.val_end) {
        Some(t) -> t,
        None -> return Err('X.509 notBefore が不正です'),
    }
    let na_tlv = match der_read_tlv(der, nb_tlv.next_off, valid_tlv.val_end) {
        Some(t) -> t,
        None -> return Err('X.509 notAfter が不正です'),
    }
    let not_before = match asn1_time_to_unix(nb_tlv.tag, __vec_u8_slice(der, nb_tlv.val_start, nb_tlv.val_end)) {
        Some(v) -> v,
        None -> return Err('X.509 notBefore 時刻を解釈できません'),
    }
    let not_after = match asn1_time_to_unix(na_tlv.tag, __vec_u8_slice(der, na_tlv.val_start, na_tlv.val_end)) {
        Some(v) -> v,
        None -> return Err('X.509 notAfter 時刻を解釈できません'),
    }

    let spki_alg = match der_read_tlv(der, spki_tlv.val_start, spki_tlv.val_end) {
        Some(t) -> t,
        None -> return Err('SPKI アルゴリズムが欠落しています'),
    }
    let spki_bits_tlv = match der_read_tlv(der, spki_alg.next_off, spki_tlv.val_end) {
        Some(t) -> t,
        None -> return Err('SPKI 公開鍵 BIT STRING が欠落しています'),
    }
    if spki_bits_tlv.tag != 0x03 || spki_bits_tlv.val_start >= spki_bits_tlv.val_end {
        return Err('SPKI BIT STRING が不正です')
    }
    let pub_key_bytes = __vec_u8_slice(der, spki_bits_tlv.val_start + 1, spki_bits_tlv.val_end)
    let pk_oid_tlv = match der_read_tlv(der, spki_alg.val_start, spki_alg.val_end) {
        Some(t) -> t,
        None -> return Err('SPKI OID が欠落しています'),
    }
    let pk_oid = __vec_u8_slice(der, pk_oid_tlv.val_start, pk_oid_tlv.val_end)
    let mut key_kind = 0
    if bytes_eq(pk_oid, [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01]) || bytes_eq(pk_oid, [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a]) {
        key_kind = 1
    } else if bytes_eq(pk_oid, [0x2b, 0x65, 0x70]) {
        key_kind = 4
    } else if bytes_eq(pk_oid, [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]) {
        match der_read_tlv(der, pk_oid_tlv.next_off, spki_alg.val_end) {
            Some(ct) -> {
                let c_oid = __vec_u8_slice(der, ct.val_start, ct.val_end)
                if bytes_eq(c_oid, [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]) {
                    key_kind = 2
                } else if bytes_eq(c_oid, [0x2b, 0x81, 0x04, 0x00, 0x22]) {
                    key_kind = 3
                }
            },
            None -> {},
        }
    }

    let mut dns_sans: Vec<String> = []
    let mut ip_sans: Vec<Vec<Byte>> = []
    let mut is_ca = false
    tp = spki_tlv.next_off
    while tp < tbs.val_end {
        let opt_tlv = match der_read_tlv(der, tp, tbs.val_end) {
            Some(t) -> t,
            None -> break,
        }
        if opt_tlv.tag == 0xa3 {
            match der_read_tlv(der, opt_tlv.val_start, opt_tlv.val_end) {
                Some(exts_seq) -> {
                    let mut ep = exts_seq.val_start
                    while ep < exts_seq.val_end {
                        let ext = match der_read_tlv(der, ep, exts_seq.val_end) {
                            Some(t) -> t,
                            None -> break,
                        }
                        if ext.tag == 0x30 {
                            match der_read_tlv(der, ext.val_start, ext.val_end) {
                                Some(eoid_t) -> {
                                    let eoid = __vec_u8_slice(der, eoid_t.val_start, eoid_t.val_end)
                                    let mut vp = eoid_t.next_off
                                    match der_read_tlv(der, vp, ext.val_end) {
                                        Some(f1) -> {
                                            let oct_opt = if f1.tag == 0x01 {
                                                der_read_tlv(der, f1.next_off, ext.val_end)
                                            } else {
                                                Some(f1)
                                            }
                                            match oct_opt {
                                                Some(oct) -> {
                                                    if oct.tag == 0x04 {
                                                        if bytes_eq(eoid, [0x55, 0x1d, 0x13]) {
                                                            match der_read_tlv(der, oct.val_start, oct.val_end) {
                                                                Some(bc_seq) -> {
                                                                    match der_read_tlv(der, bc_seq.val_start, bc_seq.val_end) {
                                                                        Some(ca_b) -> {
                                                                            if ca_b.tag == 0x01 && ca_b.val_start < ca_b.val_end && __vec_u8_at(der, ca_b.val_start) != 0 {
                                                                                is_ca = true
                                                                            }
                                                                        },
                                                                        None -> {},
                                                                    }
                                                                },
                                                                None -> {},
                                                            }
                                                        } else if bytes_eq(eoid, [0x55, 0x1d, 0x11]) {
                                                            match der_read_tlv(der, oct.val_start, oct.val_end) {
                                                                Some(san_seq) -> {
                                                                    let mut sp = san_seq.val_start
                                                                    while sp < san_seq.val_end {
                                                                        let gn = match der_read_tlv(der, sp, san_seq.val_end) {
                                                                            Some(t) -> t,
                                                                            None -> break,
                                                                        }
                                                                        if gn.tag == 0x82 {
                                                                            let ds = ascii_lower(from_utf8_bytes(__vec_u8_slice(der, gn.val_start, gn.val_end)).unwrap_or(''))
                                                                            if len(ds) > 0 {
                                                                                dns_sans = push(dns_sans, ds)
                                                                            }
                                                                        } else if gn.tag == 0x87 {
                                                                            let ilen = gn.val_end - gn.val_start
                                                                            if ilen == 4 || ilen == 16 {
                                                                                ip_sans = push(ip_sans, __vec_u8_slice(der, gn.val_start, gn.val_end))
                                                                            }
                                                                        }
                                                                        sp = gn.next_off
                                                                    }
                                                                },
                                                                None -> {},
                                                            }
                                                        }
                                                    }
                                                },
                                                None -> {},
                                            }
                                        },
                                        None -> {},
                                    }
                                },
                                None -> {},
                            }
                        }
                        ep = ext.next_off
                    }
                },
                None -> {},
            }
        }
        tp = opt_tlv.next_off
    }

    Ok(X509Cert {
        tbs_raw: tbs_raw,
        issuer_raw: __vec_u8_slice(der, issuer_tlv.tlv_start, issuer_tlv.next_off),
        subject_raw: __vec_u8_slice(der, subject_tlv.tlv_start, subject_tlv.next_off),
        subject_cn: extract_cn_from_name(der, subject_tlv),
        not_before: not_before,
        not_after: not_after,
        key_kind: key_kind,
        pub_key_bytes: pub_key_bytes,
        dns_sans: dns_sans,
        ip_sans: ip_sans,
        is_ca: is_ca,
        sig_mode: sig_mode,
        sig_bytes: sig_bytes,
    })
}

fn verify_sig_by_mode(key_kind: int, pub_key_bytes: Vec<Byte>, sig_mode: int, msg: Vec<Byte>, sig: Vec<Byte>) -> bool {
    if key_kind == 1 {
        let pair = match parse_rsa_pubkey_der(pub_key_bytes) {
            Some(ne) -> ne,
            None -> return false,
        }
        if sig_mode == 1 {
            return verify_rsa_pkcs1(pair.first, pair.second, 256, msg, sig)
        }
        if sig_mode == 2 {
            return verify_rsa_pkcs1(pair.first, pair.second, 384, msg, sig)
        }
        if sig_mode == 3 {
            return verify_rsa_pss(pair.first, pair.second, 256, msg, sig)
        }
        if sig_mode == 4 {
            return verify_rsa_pss(pair.first, pair.second, 384, msg, sig)
        }
        false
    } else if key_kind == 2 || key_kind == 3 {
        if sig_mode != 5 && sig_mode != 6 {
            return false
        }
        let rs = match parse_ecdsa_sig_der(sig) {
            Some(v) -> v,
            None -> return false,
        }
        let hash_id = if sig_mode == 6 { 384 } else { 256 }
        let cv = if key_kind == 3 { curve_p384() } else { curve_p256() }
        verify_ecdsa_der_with_curve(cv, pub_key_bytes, hash_id, msg, sig, rs.first, rs.second)
    } else if key_kind == 4 {
        if sig_mode != 7 {
            return false
        }
        verify_ed25519(pub_key_bytes, msg, sig)
    } else {
        false
    }
}

fn tls13_scheme_to_sig_mode(scheme: int) -> int {
    if scheme == 0x0403 {
        5
    } else if scheme == 0x0503 {
        6
    } else if scheme == 0x0804 {
        3
    } else if scheme == 0x0805 {
        4
    } else if scheme == 0x0807 {
        7
    } else if scheme == 0x0401 {
        1
    } else if scheme == 0x0501 {
        2
    } else {
        0
    }
}

fn strip_trailing_dot(s: String) -> String {
    if len(s) > 1 && slice(s, len(s) - 1, len(s)) == '.' {
        slice(s, 0, len(s) - 1)
    } else {
        s
    }
}

fn dns_wildcard_match(pat_in: String, host_low: String) -> bool {
    let pat = strip_trailing_dot(ascii_lower(pat_in))
    if pat == host_low {
        return true
    }
    if len(pat) > 2 && slice(pat, 0, 2) == '*.' {
        let suffix = slice(pat, 1, len(pat))
        if !str_contains(slice(suffix, 1, len(suffix)), '.') || len(host_low) <= len(suffix) {
            return false
        }
        let tail = slice(host_low, len(host_low) - len(suffix), len(host_low))
        if tail == suffix {
            let first_lbl = slice(host_low, 0, len(host_low) - len(suffix))
            return len(first_lbl) > 0 && !str_contains(first_lbl, '.')
        }
    }
    false
}

fn verify_cert_hostname(cert: X509Cert, host_in: String) -> bool {
    let mut clean = trim(host_in)
    if len(clean) >= 2 && slice(clean, 0, 1) == '[' && slice(clean, len(clean) - 1, len(clean)) == ']' {
        clean = slice(clean, 1, len(clean) - 1)
    }
    match parse_ip_literal(clean) {
        Some(want_ip) -> {
            let mut i = 0
            while 0 <= i && i < len(cert.ip_sans) {
                if bytes_eq(cert.ip_sans[i], want_ip) {
                    return true
                }
                i = i + 1
            }
            return false
        },
        None -> {},
    }
    let host_low = strip_trailing_dot(ascii_lower(clean))
    if len(cert.dns_sans) > 0 {
        let mut i = 0
        while 0 <= i && i < len(cert.dns_sans) {
            if dns_wildcard_match(cert.dns_sans[i], host_low) {
                return true
            }
            i = i + 1
        }
        return false
    }
    match cert.subject_cn {
        Some(cn) -> dns_wildcard_match(cn, host_low),
        None -> false,
    }
}

fn load_os_ca_pem_text() -> Result<String, String> {
    match __linux_env_opt('SSL_CERT_FILE') {
        Some(p) -> {
            if len(p) > 0 {
                match __linux_read_file_opt(p) {
                    Some(bs) -> return Ok(from_utf8_bytes(bs).unwrap_or('')),
                    None -> return Err(`SSL_CERT_FILE を読めません: {p}`),
                }
            }
        },
        None -> {},
    }
    let paths = [
        '/etc/ssl/certs/ca-certificates.crt',
        '/etc/pki/tls/certs/ca-bundle.crt',
        '/etc/ssl/ca-bundle.pem',
        '/etc/ssl/cert.pem',
    ]
    let mut i = 0
    while 0 <= i && i < len(paths) {
        match __linux_read_file_opt(paths[i]) {
            Some(bs) -> {
                if len(bs) > 0 {
                    return Ok(from_utf8_bytes(bs).unwrap_or(''))
                }
            },
            None -> {},
        }
        i = i + 1
    }
    Err('OS のルート CA 証明書ストアが見つかりません')
}

fn strip_ascii_ws(s: String) -> String {
    let bs = to_utf8_bytes(s)
    let buf = __buf_u8_new(len(bs) + 1)
    let mut o = 0
    let mut i = 0
    while i < len(bs) {
        let b = __vec_u8_at(bs, i)
        if b > 32 {
            __buf_u8_set(buf, o, b)
            o = o + 1
        }
        i = i + 1
    }
    from_utf8_bytes(__buf_u8_to_vec(buf, o)).unwrap_or('')
}

fn verify_signed_by_os_ca(target_cert: X509Cert, now_sec: int, ca_pem: String) -> bool {
    let begin_marker = '-----BEGIN CERTIFICATE-----'
    let end_marker = '-----END CERTIFICATE-----'
    let chunks = split(ca_pem, begin_marker)
    let mut i = 1
    while 0 <= i && i < len(chunks) {
        let part = chunks[i]
        match index_of(part, end_marker) {
            Some(ei) -> {
                let b64 = strip_ascii_ws(slice(part, 0, ei))
                match base64_decode(b64) {
                    Ok(ca_der) -> {
                        // Fast raw-DER subject filter: checks only matching issuer CA(s) out of ~140 roots!
                        if bytes_contains(ca_der, target_cert.issuer_raw) {
                            match parse_x509_der(ca_der) {
                                Ok(ca) -> {
                                    let time_ok = ca.not_before - 300 <= now_sec && now_sec <= ca.not_after + 300
                                    if time_ok && bytes_eq(ca.subject_raw, target_cert.issuer_raw) {
                                        if verify_sig_by_mode(
                                            ca.key_kind,
                                            ca.pub_key_bytes,
                                            target_cert.sig_mode,
                                            target_cert.tbs_raw,
                                            target_cert.sig_bytes,
                                        ) {
                                            return true
                                        }
                                    }
                                },
                                Err(_) -> {},
                            }
                        }
                    },
                    Err(_) -> {},
                }
            },
            None -> {},
        }
        i = i + 1
    }
    false
}

fn verify_x509_chain(cert_ders: Vec<Vec<Byte>>, host: String) -> Result<X509Cert, String> {
    if len(cert_ders) == 0 {
        return Err('サーバー証明書が提示されませんでした')
    }
    let mut certs: Vec<X509Cert> = []
    let mut i = 0
    while 0 <= i && i < len(cert_ders) {
        certs = push(certs, parse_x509_der(cert_ders[i])?)
        i = i + 1
    }
    if len(certs) == 0 {
        return Err('サーバー証明書が提示されませんでした')
    }
    let now_sec = __linux_unix_time()
    let leaf = certs[0]
    if !verify_cert_hostname(leaf, host) {
        return Err(`サーバー証明書の SAN / ホスト名が一致しません: {host}`)
    }
    let mut k = 0
    while 0 <= k && k < len(certs) {
        let c = certs[k]
        if now_sec < c.not_before - 300 || now_sec > c.not_after + 300 {
            return Err('サーバー証明書チェーンの有効期限外です')
        }
        k = k + 1
    }
    let ca_pem = load_os_ca_pem_text()?
    let mut idx = 0
    while 0 <= idx && idx < len(certs) {
        let cur = certs[idx]
        if verify_signed_by_os_ca(cur, now_sec, ca_pem) {
            return Ok(leaf)
        }
        if idx + 1 >= len(certs) {
            break
        }
        let next = certs[idx + 1]
        if !next.is_ca || !bytes_eq(cur.issuer_raw, next.subject_raw) {
            return Err('中間 CA 証明書チェーンの Issuer/Subject または CA フラグが不正です')
        }
        if !verify_sig_by_mode(next.key_kind, next.pub_key_bytes, cur.sig_mode, cur.tbs_raw, cur.sig_bytes) {
            return Err('中間 CA 証明書の署名検証に失敗しました')
        }
        idx = idx + 1
    }
    Err('信頼されたルート CA に到達できない証明書です')
}
"#;
