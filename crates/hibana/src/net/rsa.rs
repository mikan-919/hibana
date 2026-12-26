//! 純 Rust 任意精度非負整数 `BigUint` および RSA (`PKCS#1 v1.5` / `RSA-PSS`) 署名検証。
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::manual_div_ceil
)]

use super::sha2::HashAlg;
use std::cmp::Ordering;

/// 下位ワード先頭（little-endian `u64` limb）の任意精度非負整数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BigUint {
    pub limbs: Vec<u64>,
}

impl BigUint {
    pub fn zero() -> Self {
        Self { limbs: Vec::new() }
    }

    pub fn one() -> Self {
        Self { limbs: vec![1] }
    }

    pub fn from_u64(v: u64) -> Self {
        if v == 0 {
            Self::zero()
        } else {
            Self { limbs: vec![v] }
        }
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    pub fn is_odd(&self) -> bool {
        self.limbs.first().is_some_and(|w| (w & 1) == 1)
    }

    fn trim(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
    }

    pub fn from_be_bytes(bytes: &[u8]) -> Self {
        let mut s = 0usize;
        while s < bytes.len() && bytes[s] == 0 {
            s += 1;
        }
        let rem = &bytes[s..];
        if rem.is_empty() {
            return Self::zero();
        }
        let mut limbs = Vec::with_capacity(rem.len().div_ceil(8));
        let mut end = rem.len();
        while end > 0 {
            let start = end.saturating_sub(8);
            let mut buf = [0u8; 8];
            let slice = &rem[start..end];
            buf[8 - slice.len()..].copy_from_slice(slice);
            limbs.push(u64::from_be_bytes(buf));
            end = start;
        }
        let mut out = Self { limbs };
        out.trim();
        out
    }

    pub fn from_le_bytes(bytes: &[u8]) -> Self {
        let mut limbs = Vec::with_capacity(bytes.len().div_ceil(8));
        for chunk in bytes.chunks(8) {
            let mut buf = [0u8; 8];
            buf[..chunk.len()].copy_from_slice(chunk);
            limbs.push(u64::from_le_bytes(buf));
        }
        let mut out = Self { limbs };
        out.trim();
        out
    }

    pub fn from_hex(hex: &str) -> Self {
        let clean: Vec<u8> = hex
            .bytes()
            .filter(|b| !b.is_ascii_whitespace() && *b != b'_')
            .collect();
        let mut bytes = Vec::with_capacity(clean.len().div_ceil(2));
        let mut i = 0;
        if clean.len() % 2 == 1 {
            bytes.push(hex_nib(clean[0]));
            i = 1;
        }
        while i + 1 < clean.len() {
            bytes.push((hex_nib(clean[i]) << 4) | hex_nib(clean[i + 1]));
            i += 2;
        }
        Self::from_be_bytes(&bytes)
    }

    pub fn to_be_bytes_padded(&self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for (i, &w) in self.limbs.iter().enumerate() {
            let wb = w.to_le_bytes();
            for (j, &b) in wb.iter().enumerate() {
                let pos = i * 8 + j;
                if pos < len {
                    out[len - 1 - pos] = b;
                }
            }
        }
        out
    }

    pub fn to_le_bytes_padded(&self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for (i, &w) in self.limbs.iter().enumerate() {
            let wb = w.to_le_bytes();
            for (j, &b) in wb.iter().enumerate() {
                let pos = i * 8 + j;
                if pos < len {
                    out[pos] = b;
                }
            }
        }
        out
    }

    pub fn bit_len(&self) -> usize {
        let Some(&top) = self.limbs.last() else {
            return 0;
        };
        (self.limbs.len() - 1) * 64 + (64 - top.leading_zeros() as usize)
    }

    pub fn bit(&self, idx: usize) -> bool {
        let w = idx / 64;
        let b = idx % 64;
        self.limbs.get(w).is_some_and(|&v| ((v >> b) & 1) != 0)
    }

    pub fn cmp_val(&self, other: &Self) -> Ordering {
        match self.limbs.len().cmp(&other.limbs.len()) {
            Ordering::Equal => {
                for (a, b) in self.limbs.iter().rev().zip(other.limbs.iter().rev()) {
                    match a.cmp(b) {
                        Ordering::Equal => {}
                        ord => return ord,
                    }
                }
                Ordering::Equal
            }
            ord => ord,
        }
    }

    pub fn add(&self, other: &Self) -> Self {
        let n = self.limbs.len().max(other.limbs.len());
        let mut out = Vec::with_capacity(n + 1);
        let mut carry = 0u128;
        for i in 0..n {
            let a = u128::from(self.limbs.get(i).copied().unwrap_or(0));
            let b = u128::from(other.limbs.get(i).copied().unwrap_or(0));
            let s = a + b + carry;
            out.push(s as u64);
            carry = s >> 64;
        }
        if carry != 0 {
            out.push(carry as u64);
        }
        let mut r = Self { limbs: out };
        r.trim();
        r
    }

    /// `self >= other` を前提とした減算。
    pub fn sub(&self, other: &Self) -> Self {
        let mut out = Vec::with_capacity(self.limbs.len());
        let mut borrow = 0i128;
        for i in 0..self.limbs.len() {
            let a = i128::from(self.limbs[i]);
            let b = i128::from(other.limbs.get(i).copied().unwrap_or(0));
            let d = a - b - borrow;
            if d < 0 {
                out.push((d + (1i128 << 64)) as u64);
                borrow = 1;
            } else {
                out.push(d as u64);
                borrow = 0;
            }
        }
        let mut r = Self { limbs: out };
        r.trim();
        r
    }

    pub fn mul(&self, other: &Self) -> Self {
        if self.is_zero() || other.is_zero() {
            return Self::zero();
        }
        let mut out = vec![0u64; self.limbs.len() + other.limbs.len()];
        for (i, &a) in self.limbs.iter().enumerate() {
            let mut carry = 0u128;
            for (j, &b) in other.limbs.iter().enumerate() {
                let acc = u128::from(out[i + j]) + u128::from(a) * u128::from(b) + carry;
                out[i + j] = acc as u64;
                carry = acc >> 64;
            }
            out[i + other.limbs.len()] = carry as u64;
        }
        let mut r = Self { limbs: out };
        r.trim();
        r
    }

    fn shl1_in_place(&mut self, low_bit: bool) {
        let mut carry = u64::from(low_bit);
        for w in &mut self.limbs {
            let next = *w >> 63;
            *w = (*w << 1) | carry;
            carry = next;
        }
        if carry != 0 {
            self.limbs.push(carry);
        }
    }

    pub fn rem_mod(&self, m: &Self) -> Self {
        if self.cmp_val(m) == Ordering::Less {
            return self.clone();
        }
        let mut rem = Self::zero();
        for bit_idx in (0..self.bit_len()).rev() {
            rem.shl1_in_place(self.bit(bit_idx));
            if rem.cmp_val(m) != Ordering::Less {
                rem = rem.sub(m);
            }
        }
        rem
    }

    pub fn mod_add(&self, other: &Self, m: &Self) -> Self {
        let s = self.add(other);
        if s.cmp_val(m) != Ordering::Less {
            s.sub(m)
        } else {
            s
        }
    }

    pub fn mod_sub(&self, other: &Self, m: &Self) -> Self {
        if self.cmp_val(other) != Ordering::Less {
            self.sub(other)
        } else {
            self.add(m).sub(other)
        }
    }

    pub fn mod_mul(&self, other: &Self, m: &Self) -> Self {
        self.mul(other).rem_mod(m)
    }

    pub fn mod_pow(&self, exp: &Self, m: &Self) -> Self {
        if m.is_zero() {
            return Self::zero();
        }
        let mut acc = Self::one().rem_mod(m);
        let mut base = self.rem_mod(m);
        let bits = exp.bit_len();
        for i in 0..bits {
            if exp.bit(i) {
                acc = acc.mod_mul(&base, m);
            }
            if i + 1 < bits {
                base = base.mod_mul(&base, m);
            }
        }
        acc
    }

    /// 素数法 `p` におけるフェルマー逆元 `self^(p - 2) mod p`。
    pub fn mod_inv_prime(&self, p: &Self) -> Self {
        let exp = p.sub(&Self::from_u64(2));
        self.mod_pow(&exp, p)
    }
}

fn hex_nib(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => 0,
    }
}

const DIGEST_INFO_SHA256: &[u8] = &[
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

const DIGEST_INFO_SHA384: &[u8] = &[
    0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02, 0x05,
    0x00, 0x04, 0x30,
];

pub fn verify_rsa_pkcs1_v15(
    n_bytes: &[u8],
    e_bytes: &[u8],
    alg: HashAlg,
    msg: &[u8],
    sig: &[u8],
) -> bool {
    let n = BigUint::from_be_bytes(n_bytes);
    let e = BigUint::from_be_bytes(e_bytes);
    let k = n.bit_len().div_ceil(8);
    if k < 64 || sig.len() != k || e.is_zero() || !n.is_odd() {
        return false;
    }
    let s = BigUint::from_be_bytes(sig);
    if s.cmp_val(&n) != Ordering::Less {
        return false;
    }
    let m = s.mod_pow(&e, &n);
    let em = m.to_be_bytes_padded(k);

    let prefix = match alg {
        HashAlg::Sha256 => DIGEST_INFO_SHA256,
        HashAlg::Sha384 => DIGEST_INFO_SHA384,
    };
    let digest = alg.digest(msg);
    let t_len = prefix.len() + digest.len();
    if k < t_len + 11 {
        return false;
    }
    if em[0] != 0x00 || em[1] != 0x01 {
        return false;
    }
    let ps_len = k - t_len - 3;
    for &b in &em[2..2 + ps_len] {
        if b != 0xff {
            return false;
        }
    }
    if em[2 + ps_len] != 0x00 {
        return false;
    }
    let tail = &em[3 + ps_len..];
    tail[..prefix.len()] == *prefix && tail[prefix.len()..] == *digest
}

fn mgf1(alg: HashAlg, seed: &[u8], out_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(out_len);
    let mut counter = 0u32;
    let mut buf = Vec::with_capacity(seed.len() + 4);
    while out.len() < out_len {
        buf.clear();
        buf.extend_from_slice(seed);
        buf.extend_from_slice(&counter.to_be_bytes());
        let h = alg.digest(&buf);
        let take = (out_len - out.len()).min(h.len());
        out.extend_from_slice(&h[..take]);
        counter += 1;
    }
    out
}

pub fn verify_rsa_pss(
    n_bytes: &[u8],
    e_bytes: &[u8],
    alg: HashAlg,
    msg: &[u8],
    sig: &[u8],
) -> bool {
    let n = BigUint::from_be_bytes(n_bytes);
    let e = BigUint::from_be_bytes(e_bytes);
    let mod_bits = n.bit_len();
    if mod_bits < 512 || e.is_zero() || !n.is_odd() {
        return false;
    }
    let k = mod_bits.div_ceil(8);
    if sig.len() != k {
        return false;
    }
    let s = BigUint::from_be_bytes(sig);
    if s.cmp_val(&n) != Ordering::Less {
        return false;
    }
    let m = s.mod_pow(&e, &n);
    let em_bits = mod_bits - 1;
    let em_len = em_bits.div_ceil(8);
    let full_em = m.to_be_bytes_padded(k);
    if k > em_len && full_em[..k - em_len].iter().any(|&b| b != 0) {
        return false;
    }
    let em = &full_em[k - em_len..];

    let h_len = alg.output_len();
    let s_len = h_len;
    if em_len < h_len + s_len + 2 {
        return false;
    }
    if em[em_len - 1] != 0xbc {
        return false;
    }
    let db_len = em_len - h_len - 1;
    let masked_db = &em[..db_len];
    let h = &em[db_len..db_len + h_len];
    let unused_bits = 8 * em_len - em_bits;
    if unused_bits > 0 && (masked_db[0] >> (8 - unused_bits)) != 0 {
        return false;
    }
    let db_mask = mgf1(alg, h, db_len);
    let mut db = vec![0u8; db_len];
    for i in 0..db_len {
        db[i] = masked_db[i] ^ db_mask[i];
    }
    if unused_bits > 0 {
        db[0] &= 0xff >> unused_bits;
    }
    let zero_pad = db_len - s_len - 1;
    if db[..zero_pad].iter().any(|&b| b != 0) || db[zero_pad] != 0x01 {
        return false;
    }
    let salt = &db[zero_pad + 1..];
    let m_hash = alg.digest(msg);
    let mut m_prime = Vec::with_capacity(8 + h_len + s_len);
    m_prime.extend_from_slice(&[0u8; 8]);
    m_prime.extend_from_slice(&m_hash);
    m_prime.extend_from_slice(salt);
    let h_prime = alg.digest(&m_prime);
    h_prime.as_slice() == h
}
