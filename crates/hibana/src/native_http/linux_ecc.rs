//! Linux 静的 ELF64 用内蔵ランタイム Part 3b: NIST P-256 / P-384 ECDSA & Ed25519 署名検証。

pub const LINUX_RT_ECC: &str = r#"
struct EccCurve {
    p: int,
    n: int,
    b: int,
    gx: int,
    gy: int,
    coord_len: int,
    order_bits: int,
}

struct JacPt {
    x: int,
    y: int,
    z: int,
    inf: bool,
}

fn hex_to_bn(s: String) -> int {
    match hex_decode(s) {
        Ok(bs) -> bn_from_be(bs),
        Err(_) -> bn_alloc(1),
    }
}

fn curve_p256() -> EccCurve {
    EccCurve {
        p: hex_to_bn('ffffffff00000001000000000000000000000000ffffffffffffffffffffffff'),
        n: hex_to_bn('ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551'),
        b: hex_to_bn('5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b'),
        gx: hex_to_bn('6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296'),
        gy: hex_to_bn('4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5'),
        coord_len: 32,
        order_bits: 256,
    }
}

fn curve_p384() -> EccCurve {
    EccCurve {
        p: hex_to_bn('fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff'),
        n: hex_to_bn('ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973'),
        b: hex_to_bn('b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef'),
        gx: hex_to_bn('aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7'),
        gy: hex_to_bn('3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f'),
        coord_len: 48,
        order_bits: 384,
    }
}

fn jac_inf() -> JacPt {
    JacPt { x: bn_alloc(1), y: bn_alloc(1), z: bn_alloc(1), inf: true }
}

fn jac_double(cv: EccCurve, pt: JacPt) -> JacPt {
    if pt.inf || bn_is_zero(pt.y) || bn_is_zero(pt.z) {
        return jac_inf()
    }
    let p = cv.p
    let z2 = bn_mod_mul(pt.z, pt.z, p)
    let x_sub = bn_mod_sub(pt.x, z2, p)
    let x_add = bn_mod_add(pt.x, z2, p)
    let m_tmp = bn_mod_mul(x_sub, x_add, p)
    let m = bn_mod_add(bn_mod_add(m_tmp, m_tmp, p), m_tmp, p)
    let y2 = bn_mod_mul(pt.y, pt.y, p)
    let xy2 = bn_mod_mul(pt.x, y2, p)
    let xy2_2 = bn_mod_add(xy2, xy2, p)
    let s = bn_mod_add(xy2_2, xy2_2, p)
    let m2 = bn_mod_mul(m, m, p)
    let s2 = bn_mod_add(s, s, p)
    let x3 = bn_mod_sub(m2, s2, p)
    let y4 = bn_mod_mul(y2, y2, p)
    let y4_2 = bn_mod_add(y4, y4, p)
    let y4_4 = bn_mod_add(y4_2, y4_2, p)
    let y4_8 = bn_mod_add(y4_4, y4_4, p)
    let y3 = bn_mod_sub(bn_mod_mul(m, bn_mod_sub(s, x3, p), p), y4_8, p)
    let yz = bn_mod_mul(pt.y, pt.z, p)
    let z3 = bn_mod_add(yz, yz, p)
    JacPt { x: x3, y: y3, z: z3, inf: false }
}

fn jac_add(cv: EccCurve, p1: JacPt, p2: JacPt) -> JacPt {
    if p1.inf {
        return p2
    }
    if p2.inf {
        return p1
    }
    let p = cv.p
    let z1z1 = bn_mod_mul(p1.z, p1.z, p)
    let z2z2 = bn_mod_mul(p2.z, p2.z, p)
    let u1 = bn_mod_mul(p1.x, z2z2, p)
    let u2 = bn_mod_mul(p2.x, z1z1, p)
    let s1 = bn_mod_mul(p1.y, bn_mod_mul(p2.z, z2z2, p), p)
    let s2 = bn_mod_mul(p2.y, bn_mod_mul(p1.z, z1z1, p), p)
    if bn_cmp(u1, u2) == 0 {
        if bn_cmp(s1, s2) == 0 {
            return jac_double(cv, p1)
        } else {
            return jac_inf()
        }
    }
    let h = bn_mod_sub(u2, u1, p)
    let r = bn_mod_sub(s2, s1, p)
    let hh = bn_mod_mul(h, h, p)
    let hhh = bn_mod_mul(h, hh, p)
    let v = bn_mod_mul(u1, hh, p)
    let r2 = bn_mod_mul(r, r, p)
    let v2 = bn_mod_add(v, v, p)
    let x3 = bn_mod_sub(bn_mod_sub(r2, hhh, p), v2, p)
    let y3 = bn_mod_sub(bn_mod_mul(r, bn_mod_sub(v, x3, p), p), bn_mod_mul(s1, hhh, p), p)
    let z3 = bn_mod_mul(h, bn_mod_mul(p1.z, p2.z, p), p)
    JacPt { x: x3, y: y3, z: z3, inf: false }
}

// Shamir's trick: u1 * G + u2 * Q in single simultaneous double-and-add walk
fn jac_shamir_mul(cv: EccCurve, u1: int, g: JacPt, u2: int, q: JacPt) -> JacPt {
    let gpq = jac_add(cv, g, q)
    let b1 = bn_bit_len(u1)
    let b2 = bn_bit_len(u2)
    let mut bit = (if b1 > b2 { b1 } else { b2 }) - 1
    let mut acc = jac_inf()
    while bit >= 0 {
        acc = jac_double(cv, acc)
        let k1 = bn_get_bit(u1, bit)
        let k2 = bn_get_bit(u2, bit)
        if k1 != 0 && k2 != 0 {
            acc = jac_add(cv, acc, gpq)
        } else if k1 != 0 {
            acc = jac_add(cv, acc, g)
        } else if k2 != 0 {
            acc = jac_add(cv, acc, q)
        }
        bit = bit - 1
    }
    acc
}

fn verify_ecdsa_der_with_curve(
    cv: EccCurve,
    pub_sec1: Vec<Byte>,
    hash_id: int,
    msg: Vec<Byte>,
    sig_der: Vec<Byte>,
    r_bn: int,
    s_bn: int,
) -> bool {
    let _ = sig_der
    let clen = cv.coord_len
    if len(pub_sec1) != 1 + 2 * clen || __vec_u8_at(pub_sec1, 0) != 0x04 {
        return false
    }
    let qx = bn_from_be(__vec_u8_slice(pub_sec1, 1, 1 + clen))
    let qy = bn_from_be(__vec_u8_slice(pub_sec1, 1 + clen, 1 + 2 * clen))
    let p = cv.p
    if bn_cmp(qx, p) >= 0 || bn_cmp(qy, p) >= 0 {
        return false
    }
    // Check point on curve: y^2 == x^3 - 3x + b (mod p)
    let lhs = bn_mod_mul(qy, qy, p)
    let x2 = bn_mod_mul(qx, qx, p)
    let x3 = bn_mod_mul(x2, qx, p)
    let three_x = bn_mod_add(bn_mod_add(qx, qx, p), qx, p)
    let rhs = bn_mod_add(bn_mod_sub(x3, three_x, p), cv.b, p)
    if bn_cmp(lhs, rhs) != 0 {
        return false
    }
    if bn_is_zero(r_bn) || bn_is_zero(s_bn) || bn_cmp(r_bn, cv.n) >= 0 || bn_cmp(s_bn, cv.n) >= 0 {
        return false
    }
    let digest = hash_by_id(hash_id, msg)
    let take_bytes = cv.order_bits / 8
    let z_slice = if len(digest) > take_bytes {
        __vec_u8_slice(digest, 0, take_bytes)
    } else {
        digest
    }
    let z = bn_mod(bn_from_be(z_slice), cv.n)
    let w = bn_mod_inv_prime(s_bn, cv.n)
    let u1 = bn_mod_mul(z, w, cv.n)
    let u2 = bn_mod_mul(r_bn, w, cv.n)
    let one = bn_from_int(1)
    let g_pt = JacPt { x: cv.gx, y: cv.gy, z: one, inf: false }
    let q_pt = JacPt { x: qx, y: qy, z: bn_from_int(1), inf: false }
    let res = jac_shamir_mul(cv, u1, g_pt, u2, q_pt)
    if res.inf || bn_is_zero(res.z) {
        return false
    }
    let z_inv = bn_mod_inv_prime(res.z, p)
    let z_inv2 = bn_mod_mul(z_inv, z_inv, p)
    let rx = bn_mod_mul(res.x, z_inv2, p)
    bn_cmp(bn_mod(rx, cv.n), r_bn) == 0
}

// ---- Ed25519 (RFC 8032, TLS SignatureScheme 0x0807) ----

struct EdPt {
    x: int,
    y: int,
    z: int,
    t: int,
}

fn ed_p() -> int {
    hex_to_bn('7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffed')
}

fn ed_l() -> int {
    hex_to_bn('1000000000000000000000000000000014def9dea2f79cd65812631a5cf5d3ed')
}

fn ed_d() -> int {
    hex_to_bn('52036cee2b6ffe738cc740797779e89800700a4d4141d8ab75eb4dca135978a3')
}

fn ed_add(p: int, d: int, p1: EdPt, p2: EdPt) -> EdPt {
    let a = bn_mod_mul(bn_mod_sub(p1.y, p1.x, p), bn_mod_sub(p2.y, p2.x, p), p)
    let b = bn_mod_mul(bn_mod_add(p1.y, p1.x, p), bn_mod_add(p2.y, p2.x, p), p)
    let two_d = bn_mod_add(d, d, p)
    let c = bn_mod_mul(two_d, bn_mod_mul(p1.t, p2.t, p), p)
    let zz = bn_mod_mul(p1.z, p2.z, p)
    let d2 = bn_mod_add(zz, zz, p)
    let e = bn_mod_sub(b, a, p)
    let f = bn_mod_sub(d2, c, p)
    let g = bn_mod_add(d2, c, p)
    let h = bn_mod_add(b, a, p)
    EdPt {
        x: bn_mod_mul(e, f, p),
        y: bn_mod_mul(g, h, p),
        z: bn_mod_mul(f, g, p),
        t: bn_mod_mul(e, h, p),
    }
}

fn ed_mul(p: int, d: int, scalar: int, base: EdPt) -> EdPt {
    let mut acc = EdPt { x: bn_alloc(1), y: bn_from_int(1), z: bn_from_int(1), t: bn_alloc(1) }
    let mut cur = base
    let nbits = bn_bit_len(scalar)
    let mut i = 0
    while i < nbits {
        if bn_get_bit(scalar, i) != 0 {
            acc = ed_add(p, d, acc, cur)
        }
        if i + 1 < nbits {
            cur = ed_add(p, d, cur, cur)
        }
        i = i + 1
    }
    acc
}

fn ed_decode_point(enc: Vec<Byte>, p: int, d: int) -> Option<EdPt> {
    if len(enc) != 32 {
        return None
    }
    let top_b = __vec_u8_at(enc, 31)
    let x_sign = top_b.bit_shr(7).bit_and(1)
    let y_buf = __buf_u8_new(32)
    let mut i = 0
    while i < 31 {
        __buf_u8_set(y_buf, i, __vec_u8_at(enc, i))
        i = i + 1
    }
    __buf_u8_set(y_buf, 31, top_b.bit_and(0x7f))
    let y = bn_from_le(__buf_u8_to_vec(y_buf, 32))
    if bn_cmp(y, p) >= 0 {
        return None
    }
    let y2 = bn_mod_mul(y, y, p)
    let one = bn_from_int(1)
    let u = bn_mod_sub(y2, one, p)
    let v = bn_mod_add(bn_mod_mul(d, y2, p), one, p)
    let v_inv = bn_mod_inv_prime(v, p)
    let x2 = bn_mod_mul(u, v_inv, p)
    // p = 5 (mod 8): candidate root x = x2^((p+3)/8) mod p
    let exp = hex_to_bn('0ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffe')
    let mut x = bn_mod_pow(x2, exp, p)
    if bn_cmp(bn_mod_mul(x, x, p), x2) != 0 {
        let sqrt_m1 = hex_to_bn('2b8324804fc1df0b2b4d00993dfbd7a72f431806ad2fe478c4ee1b274a0ea0b0')
        x = bn_mod_mul(x, sqrt_m1, p)
        if bn_cmp(bn_mod_mul(x, x, p), x2) != 0 {
            return None
        }
    }
    if bn_is_zero(x) && x_sign == 1 {
        return None
    }
    if bn_get_bit(x, 0) != x_sign {
        x = bn_sub(p, x)
    }
    Some(EdPt { x: x, y: y, z: one, t: bn_mod_mul(x, y, p) })
}

fn verify_ed25519(pub_key: Vec<Byte>, msg: Vec<Byte>, sig: Vec<Byte>) -> bool {
    if len(pub_key) != 32 || len(sig) != 64 {
        return false
    }
    let p = ed_p()
    let d = ed_d()
    let l = ed_l()
    let r_enc = __vec_u8_slice(sig, 0, 32)
    let s_enc = __vec_u8_slice(sig, 32, 64)
    let s = bn_from_le(s_enc)
    if bn_cmp(s, l) >= 0 {
        return false
    }
    let a_pt = match ed_decode_point(pub_key, p, d) {
        Some(pt) -> pt,
        None -> return false,
    }
    let r_pt = match ed_decode_point(r_enc, p, d) {
        Some(pt) -> pt,
        None -> return false,
    }
    let h_in = __vec_u8_concat(__vec_u8_concat(r_enc, pub_key), msg)
    let k = bn_mod(bn_from_le(sha512(h_in)), l)
    let bx = hex_to_bn('216936d3cd6e53fec0a4e231fdd6dc5c692cc7609525a7b2c9562d608f25d51a')
    let by = hex_to_bn('6666666666666666666666666666666666666666666666666666666666666658')
    let b_pt = EdPt { x: bx, y: by, z: bn_from_int(1), t: bn_mod_mul(bx, by, p) }
    let lhs = ed_mul(p, d, s, b_pt)
    let rhs = ed_add(p, d, r_pt, ed_mul(p, d, k, a_pt))
    let lx = bn_mod_mul(lhs.x, rhs.z, p)
    let rx = bn_mod_mul(rhs.x, lhs.z, p)
    let ly = bn_mod_mul(lhs.y, rhs.z, p)
    let ry = bn_mod_mul(rhs.y, lhs.z, p)
    bn_cmp(lx, rx) == 0 && bn_cmp(ly, ry) == 0
}
"#;
