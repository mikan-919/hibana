//! 楕円曲線暗号プリミティブ（`X25519`・`Ed25519`・NIST `P-256` / `P-384` ECDHE & ECDSA）。
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::manual_div_ceil
)]

use super::rsa::BigUint;
use super::sha2::{HashAlg, csprng_fill, sha512};
use std::cmp::Ordering;

// ---------------------------------------------------------------------------
// X25519 (RFC 7748) & Ed25519 (RFC 8032) over GF(2^255 - 19)
// ---------------------------------------------------------------------------

fn p25519() -> BigUint {
    // 2^255 - 19
    let mut bytes = [0xffu8; 32];
    bytes[0] = 0x7f;
    bytes[31] = 0xed;
    BigUint::from_be_bytes(&bytes)
}

fn clamp_x25519(raw: &[u8; 32]) -> [u8; 32] {
    let mut k = *raw;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    k
}

pub fn x25519(scalar_raw: &[u8; 32], u_raw: &[u8; 32]) -> Option<[u8; 32]> {
    let p = p25519();
    let k = clamp_x25519(scalar_raw);
    let mut u_bytes = *u_raw;
    u_bytes[31] &= 127;
    let x1 = BigUint::from_le_bytes(&u_bytes).rem_mod(&p);
    let a24 = BigUint::from_u64(121_665);

    let mut x2 = BigUint::one();
    let mut z2 = BigUint::zero();
    let mut x3 = x1.clone();
    let mut z3 = BigUint::one();
    let mut swap = false;

    for t in (0..255).rev() {
        let kt = ((k[t / 8] >> (t % 8)) & 1) != 0;
        if swap ^ kt {
            std::mem::swap(&mut x2, &mut x3);
            std::mem::swap(&mut z2, &mut z3);
        }
        swap = kt;

        let a = x2.mod_add(&z2, &p);
        let aa = a.mod_mul(&a, &p);
        let b = x2.mod_sub(&z2, &p);
        let bb = b.mod_mul(&b, &p);
        let e = aa.mod_sub(&bb, &p);
        let c = x3.mod_add(&z3, &p);
        let d = x3.mod_sub(&z3, &p);
        let da = d.mod_mul(&a, &p);
        let cb = c.mod_mul(&b, &p);
        let sum = da.mod_add(&cb, &p);
        let diff = da.mod_sub(&cb, &p);
        x3 = sum.mod_mul(&sum, &p);
        z3 = x1.mod_mul(&diff.mod_mul(&diff, &p), &p);
        x2 = aa.mod_mul(&bb, &p);
        let a24_e = a24.mod_mul(&e, &p);
        z2 = e.mod_mul(&aa.mod_add(&a24_e, &p), &p);
    }
    if swap {
        std::mem::swap(&mut x2, &mut x3);
        std::mem::swap(&mut z2, &mut z3);
    }

    let z_inv = z2.mod_inv_prime(&p);
    let out_val = x2.mod_mul(&z_inv, &p);
    let out: [u8; 32] = out_val.to_le_bytes_padded(32).try_into().unwrap();
    if out.iter().all(|&b| b == 0) {
        None
    } else {
        Some(out)
    }
}

pub fn x25519_public(secret: &[u8; 32]) -> [u8; 32] {
    let mut base = [0u8; 32];
    base[0] = 9;
    x25519(secret, &base).expect("x25519 basepoint non-zero")
}

// Ed25519 (RFC 8032) 署名検証
#[derive(Clone)]
struct EdPoint {
    x: BigUint,
    y: BigUint,
    z: BigUint,
    t: BigUint,
}

fn ed_d(p: &BigUint) -> BigUint {
    let num = p.sub(&BigUint::from_u64(121_665));
    let den = BigUint::from_u64(121_666).mod_inv_prime(p);
    num.mod_mul(&den, p)
}

fn ed_add(a: &EdPoint, b: &EdPoint, d: &BigUint, p: &BigUint) -> EdPoint {
    let a_term = a.y.mod_sub(&a.x, p).mod_mul(&b.y.mod_sub(&b.x, p), p);
    let b_term = a.y.mod_add(&a.x, p).mod_mul(&b.y.mod_add(&b.x, p), p);
    let two_d = d.mod_add(d, p);
    let c_term = a.t.mod_mul(&two_d, p).mod_mul(&b.t, p);
    let d_term = a.z.mod_add(&a.z, p).mod_mul(&b.z, p);
    let e = b_term.mod_sub(&a_term, p);
    let f = d_term.mod_sub(&c_term, p);
    let g = d_term.mod_add(&c_term, p);
    let h = b_term.mod_add(&a_term, p);
    EdPoint {
        x: e.mod_mul(&f, p),
        y: g.mod_mul(&h, p),
        t: e.mod_mul(&h, p),
        z: f.mod_mul(&g, p),
    }
}

fn ed_scalar_mul(pt: &EdPoint, scalar: &BigUint, d: &BigUint, p: &BigUint) -> EdPoint {
    let mut acc = EdPoint {
        x: BigUint::zero(),
        y: BigUint::one(),
        z: BigUint::one(),
        t: BigUint::zero(),
    };
    let mut cur = pt.clone();
    let bits = scalar.bit_len();
    for i in 0..bits {
        if scalar.bit(i) {
            acc = ed_add(&acc, &cur, d, p);
        }
        if i + 1 < bits {
            cur = ed_add(&cur, &cur, d, p);
        }
    }
    acc
}

fn ed_decode_point(enc: &[u8; 32], d: &BigUint, p: &BigUint) -> Option<EdPoint> {
    let x_sign = (enc[31] >> 7) & 1;
    let mut y_le = *enc;
    y_le[31] &= 0x7f;
    let y = BigUint::from_le_bytes(&y_le);
    if y.cmp_val(p) != Ordering::Less {
        return None;
    }
    let y2 = y.mod_mul(&y, p);
    let u = y2.mod_sub(&BigUint::one(), p);
    let v = d.mod_mul(&y2, p).mod_add(&BigUint::one(), p);
    let v3 = v.mod_mul(&v, p).mod_mul(&v, p);
    let v7 = v3.mod_mul(&v3, p).mod_mul(&v, p);
    // (p - 5) / 8
    let exp = p
        .sub(&BigUint::from_u64(5))
        .mod_mul(&BigUint::from_u64(8).mod_inv_prime(p), p);
    let mut x = u
        .mod_mul(&v3, p)
        .mod_mul(&u.mod_mul(&v7, p).mod_pow(&exp, p), p);
    let vx2 = v.mod_mul(&x.mod_mul(&x, p), p);
    if vx2 == u {
    } else if vx2 == p.mod_sub(&u, p) {
        // sqrt(-1) = 2^((p-1)/4) mod p
        let exp_i = p
            .sub(&BigUint::one())
            .mod_mul(&BigUint::from_u64(4).mod_inv_prime(p), p);
        let sqrt_m1 = BigUint::from_u64(2).mod_pow(&exp_i, p);
        x = x.mod_mul(&sqrt_m1, p);
    } else {
        return None;
    }
    if x.is_zero() && x_sign == 1 {
        return None;
    }
    if u8::from(x.is_odd()) != x_sign {
        x = p.sub(&x);
    }
    let t = x.mod_mul(&y, p);
    Some(EdPoint {
        x,
        y,
        z: BigUint::one(),
        t,
    })
}

fn ed_encode_point(pt: &EdPoint, p: &BigUint) -> [u8; 32] {
    let zi = pt.z.mod_inv_prime(p);
    let x = pt.x.mod_mul(&zi, p);
    let y = pt.y.mod_mul(&zi, p);
    let mut out: [u8; 32] = y.to_le_bytes_padded(32).try_into().unwrap();
    if x.is_odd() {
        out[31] |= 0x80;
    }
    out
}

pub fn ed25519_verify(pub_key: &[u8; 32], msg: &[u8], sig: &[u8]) -> bool {
    if sig.len() != 64 {
        return false;
    }
    let p = p25519();
    let d = ed_d(&p);
    let l = BigUint::from_hex("1000000000000000000000000000000014def9dea2f79cd65812631a5cf5d3ed");
    let r_enc: [u8; 32] = sig[0..32].try_into().unwrap();
    let s = BigUint::from_le_bytes(&sig[32..64]);
    if s.cmp_val(&l) != Ordering::Less {
        return false;
    }
    let Some(a_pt) = ed_decode_point(pub_key, &d, &p) else {
        return false;
    };
    let Some(r_pt) = ed_decode_point(&r_enc, &d, &p) else {
        return false;
    };
    let by_enc: [u8; 32] = [
        0x58, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66,
        0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66,
        0x66, 0x66,
    ];
    let b_pt = ed_decode_point(&by_enc, &d, &p).expect("ed25519 basepoint");

    let mut h_in = Vec::with_capacity(64 + msg.len());
    h_in.extend_from_slice(&r_enc);
    h_in.extend_from_slice(pub_key);
    h_in.extend_from_slice(msg);
    let k = BigUint::from_le_bytes(&sha512(&h_in)).rem_mod(&l);

    let lhs = ed_scalar_mul(&b_pt, &s, &d, &p);
    let rhs = ed_add(&r_pt, &ed_scalar_mul(&a_pt, &k, &d, &p), &d, &p);
    ed_encode_point(&lhs, &p) == ed_encode_point(&rhs, &p)
}

// ---------------------------------------------------------------------------
// NIST P-256 (secp256r1) & P-384 (secp384r1) Jacobian Weierstrass Engine
// ---------------------------------------------------------------------------

pub struct WeierstrassCurve {
    pub p: BigUint,
    pub b: BigUint,
    pub n: BigUint,
    pub gx: BigUint,
    pub gy: BigUint,
    pub coord_bytes: usize,
}

#[derive(Clone)]
struct JacPoint {
    x: BigUint,
    y: BigUint,
    z: BigUint,
}

impl JacPoint {
    fn infinity() -> Self {
        Self {
            x: BigUint::one(),
            y: BigUint::one(),
            z: BigUint::zero(),
        }
    }

    fn is_infinity(&self) -> bool {
        self.z.is_zero()
    }
}

impl WeierstrassCurve {
    pub fn p256() -> Self {
        Self {
            p: BigUint::from_hex(
                "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
            ),
            b: BigUint::from_hex(
                "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
            ),
            n: BigUint::from_hex(
                "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
            ),
            gx: BigUint::from_hex(
                "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
            ),
            gy: BigUint::from_hex(
                "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
            ),
            coord_bytes: 32,
        }
    }

    pub fn p384() -> Self {
        Self {
            p: BigUint::from_hex(
                "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
            ),
            b: BigUint::from_hex(
                "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
            ),
            n: BigUint::from_hex(
                "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
            ),
            gx: BigUint::from_hex(
                "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
            ),
            gy: BigUint::from_hex(
                "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
            ),
            coord_bytes: 48,
        }
    }

    fn is_on_curve(&self, x: &BigUint, y: &BigUint) -> bool {
        if x.cmp_val(&self.p) != Ordering::Less || y.cmp_val(&self.p) != Ordering::Less {
            return false;
        }
        // y^2 == x^3 - 3x + b (mod p)
        let p = &self.p;
        let lhs = y.mod_mul(y, p);
        let x2 = x.mod_mul(x, p);
        let x3 = x2.mod_mul(x, p);
        let three_x = x.mod_add(x, p).mod_add(x, p);
        let rhs = x3.mod_sub(&three_x, p).mod_add(&self.b, p);
        lhs == rhs
    }

    /// `a = -3` の Jacobian 2倍算。
    fn double(&self, pt: &JacPoint) -> JacPoint {
        if pt.is_infinity() || pt.y.is_zero() {
            return JacPoint::infinity();
        }
        let p = &self.p;
        let z2 = pt.z.mod_mul(&pt.z, p);
        let m1 = pt.x.mod_sub(&z2, p);
        let m2 = pt.x.mod_add(&z2, p);
        let t = m1.mod_mul(&m2, p);
        let m = t.mod_add(&t, p).mod_add(&t, p); // 3 * (X - Z^2)(X + Z^2)
        let y2 = pt.y.mod_mul(&pt.y, p);
        let xy2 = pt.x.mod_mul(&y2, p);
        let s = xy2.mod_add(&xy2, p).mod_add(&xy2, p).mod_add(&xy2, p); // 4 * X * Y^2
        let x3 = m.mod_mul(&m, p).mod_sub(&s.mod_add(&s, p), p);
        let y4 = y2.mod_mul(&y2, p);
        let two_y4 = y4.mod_add(&y4, p);
        let four_y4 = two_y4.mod_add(&two_y4, p);
        let eight_y4 = four_y4.mod_add(&four_y4, p);
        let y3 = m.mod_mul(&s.mod_sub(&x3, p), p).mod_sub(&eight_y4, p);
        let yz = pt.y.mod_mul(&pt.z, p);
        let z3 = yz.mod_add(&yz, p);
        JacPoint {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    fn add(&self, p1: &JacPoint, p2: &JacPoint) -> JacPoint {
        if p1.is_infinity() {
            return p2.clone();
        }
        if p2.is_infinity() {
            return p1.clone();
        }
        let p = &self.p;
        let z1z1 = p1.z.mod_mul(&p1.z, p);
        let z2z2 = p2.z.mod_mul(&p2.z, p);
        let u1 = p1.x.mod_mul(&z2z2, p);
        let u2 = p2.x.mod_mul(&z1z1, p);
        let s1 = p1.y.mod_mul(&z2z2, p).mod_mul(&p2.z, p);
        let s2 = p2.y.mod_mul(&z1z1, p).mod_mul(&p1.z, p);
        if u1 == u2 {
            if s1 == s2 {
                return self.double(p1);
            }
            return JacPoint::infinity();
        }
        let h = u2.mod_sub(&u1, p);
        let r = s2.mod_sub(&s1, p);
        let hh = h.mod_mul(&h, p);
        let hhh = h.mod_mul(&hh, p);
        let v = u1.mod_mul(&hh, p);
        let x3 = r
            .mod_mul(&r, p)
            .mod_sub(&hhh, p)
            .mod_sub(&v.mod_add(&v, p), p);
        let y3 = r
            .mod_mul(&v.mod_sub(&x3, p), p)
            .mod_sub(&s1.mod_mul(&hhh, p), p);
        let z3 = p1.z.mod_mul(&p2.z, p).mod_mul(&h, p);
        JacPoint {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    fn scalar_mul(&self, pt: &JacPoint, k: &BigUint) -> JacPoint {
        let mut acc = JacPoint::infinity();
        let mut cur = pt.clone();
        let bits = k.bit_len();
        for i in 0..bits {
            if k.bit(i) {
                acc = self.add(&acc, &cur);
            }
            if i + 1 < bits {
                cur = self.double(&cur);
            }
        }
        acc
    }

    fn to_affine(&self, pt: &JacPoint) -> Option<(BigUint, BigUint)> {
        if pt.is_infinity() {
            return None;
        }
        let zi = pt.z.mod_inv_prime(&self.p);
        let zi2 = zi.mod_mul(&zi, &self.p);
        let zi3 = zi2.mod_mul(&zi, &self.p);
        Some((pt.x.mod_mul(&zi2, &self.p), pt.y.mod_mul(&zi3, &self.p)))
    }

    pub fn decode_uncompressed(&self, bytes: &[u8]) -> Option<(BigUint, BigUint)> {
        if bytes.len() != 1 + 2 * self.coord_bytes || bytes[0] != 0x04 {
            return None;
        }
        let x = BigUint::from_be_bytes(&bytes[1..1 + self.coord_bytes]);
        let y = BigUint::from_be_bytes(&bytes[1 + self.coord_bytes..]);
        if x.is_zero() && y.is_zero() {
            return None;
        }
        self.is_on_curve(&x, &y).then_some((x, y))
    }

    pub fn verify_ecdsa(
        &self,
        pub_sec1: &[u8],
        alg: HashAlg,
        msg: &[u8],
        r: &BigUint,
        s: &BigUint,
    ) -> bool {
        if r.is_zero()
            || s.is_zero()
            || r.cmp_val(&self.n) != Ordering::Less
            || s.cmp_val(&self.n) != Ordering::Less
        {
            return false;
        }
        let Some((qx, qy)) = self.decode_uncompressed(pub_sec1) else {
            return false;
        };
        let digest = alg.digest(msg);
        let take = digest.len().min(self.coord_bytes);
        let z = BigUint::from_be_bytes(&digest[..take]).rem_mod(&self.n);
        let s_inv = s.mod_inv_prime(&self.n);
        let u1 = z.mod_mul(&s_inv, &self.n);
        let u2 = r.mod_mul(&s_inv, &self.n);

        let g = JacPoint {
            x: self.gx.clone(),
            y: self.gy.clone(),
            z: BigUint::one(),
        };
        let q = JacPoint {
            x: qx,
            y: qy,
            z: BigUint::one(),
        };
        let sum = self.add(&self.scalar_mul(&g, &u1), &self.scalar_mul(&q, &u2));
        let Some((rx, _)) = self.to_affine(&sum) else {
            return false;
        };
        rx.rem_mod(&self.n) == *r
    }

    pub fn public_from_secret(&self, secret: &BigUint) -> Vec<u8> {
        let g = JacPoint {
            x: self.gx.clone(),
            y: self.gy.clone(),
            z: BigUint::one(),
        };
        let (qx, qy) = self
            .to_affine(&self.scalar_mul(&g, secret))
            .expect("valid secret key");
        let mut out = Vec::with_capacity(1 + 2 * self.coord_bytes);
        out.push(0x04);
        out.extend_from_slice(&qx.to_be_bytes_padded(self.coord_bytes));
        out.extend_from_slice(&qy.to_be_bytes_padded(self.coord_bytes));
        out
    }

    pub fn ecdh_shared(&self, secret: &BigUint, peer_sec1: &[u8]) -> Option<Vec<u8>> {
        let (px, py) = self.decode_uncompressed(peer_sec1)?;
        let peer = JacPoint {
            x: px,
            y: py,
            z: BigUint::one(),
        };
        let (sx, _) = self.to_affine(&self.scalar_mul(&peer, secret))?;
        Some(sx.to_be_bytes_padded(self.coord_bytes))
    }

    pub fn sign_ecdsa_der(
        &self,
        secret: &BigUint,
        alg: HashAlg,
        msg: &[u8],
    ) -> Result<Vec<u8>, String> {
        let digest = alg.digest(msg);
        let take = digest.len().min(self.coord_bytes);
        let z = BigUint::from_be_bytes(&digest[..take]).rem_mod(&self.n);
        let g = JacPoint {
            x: self.gx.clone(),
            y: self.gy.clone(),
            z: BigUint::one(),
        };
        for _ in 0..32 {
            let mut k_raw = vec![0u8; self.coord_bytes];
            csprng_fill(&mut k_raw)?;
            let k = BigUint::from_be_bytes(&k_raw).rem_mod(&self.n);
            if k.is_zero() {
                continue;
            }
            let Some((rx, _)) = self.to_affine(&self.scalar_mul(&g, &k)) else {
                continue;
            };
            let r = rx.rem_mod(&self.n);
            if r.is_zero() {
                continue;
            }
            let k_inv = k.mod_inv_prime(&self.n);
            let rd = r.mod_mul(secret, &self.n);
            let s = k_inv.mod_mul(&z.mod_add(&rd, &self.n), &self.n);
            if s.is_zero() {
                continue;
            }
            return Ok(encode_ecdsa_sig_der(&r, &s, self.coord_bytes));
        }
        Err("ECDSA 署名生成に失敗しました".into())
    }
}

pub fn p256_generate_keypair() -> Result<(BigUint, Vec<u8>), String> {
    let curve = WeierstrassCurve::p256();
    for _ in 0..32 {
        let mut raw = [0u8; 32];
        csprng_fill(&mut raw)?;
        let d = BigUint::from_be_bytes(&raw).rem_mod(&curve.n);
        if !d.is_zero() {
            let pub_sec1 = curve.public_from_secret(&d);
            return Ok((d, pub_sec1));
        }
    }
    Err("P-256 鍵ペア生成に失敗しました".into())
}

fn encode_der_uint(bytes: &[u8]) -> Vec<u8> {
    let mut s = 0usize;
    while s + 1 < bytes.len() && bytes[s] == 0 {
        s += 1;
    }
    let trimmed = &bytes[s..];
    let need_zero = (trimmed[0] & 0x80) != 0;
    let len = trimmed.len() + usize::from(need_zero);
    let mut out = Vec::with_capacity(2 + len);
    out.push(0x02);
    out.push(len as u8);
    if need_zero {
        out.push(0x00);
    }
    out.extend_from_slice(trimmed);
    out
}

fn encode_ecdsa_sig_der(r: &BigUint, s: &BigUint, coord_bytes: usize) -> Vec<u8> {
    let rb = encode_der_uint(&r.to_be_bytes_padded(coord_bytes));
    let sb = encode_der_uint(&s.to_be_bytes_padded(coord_bytes));
    let total = rb.len() + sb.len();
    let mut out = Vec::with_capacity(2 + total);
    out.push(0x30);
    out.push(total as u8);
    out.extend_from_slice(&rb);
    out.extend_from_slice(&sb);
    out
}
