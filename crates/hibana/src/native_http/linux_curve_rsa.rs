//! Linux 静的 ELF64 用内蔵ランタイム Part 3a: X25519 鍵共有・28bit リム多倍長整数 (`BigUint`)・RSA (PKCS#1 v1.5 & PSS) 署名検証。

pub const LINUX_RT_CURVE_RSA: &str = r#"
// ---- X25519 (RFC 7748, 16 x 16-bit signed limbs) ----

fn xfe_new() -> int {
    let p = __buf_u64_new(16)
    let mut i = 0
    while i < 16 {
        __buf_u64_set(p, i, 0)
        i = i + 1
    }
    p
}

fn xfe_copy(dst: int, src: int) {
    let mut i = 0
    while i < 16 {
        __buf_u64_set(dst, i, __buf_u64_get(src, i))
        i = i + 1
    }
}

fn xfe_cswap(p: int, q: int, b: int) {
    let mask = if b != 0 { -1 } else { 0 }
    let mut i = 0
    while i < 16 {
        let pi = __buf_u64_get(p, i)
        let qi = __buf_u64_get(q, i)
        let t = mask.bit_and(pi.bit_xor(qi))
        __buf_u64_set(p, i, pi.bit_xor(t))
        __buf_u64_set(q, i, qi.bit_xor(t))
        i = i + 1
    }
}

fn xfe_carry(o: int) {
    let mut i = 0
    while i < 16 {
        let v = __buf_u64_get(o, i) + 65536
        let c = v.bit_sar(16)
        if i < 15 {
            __buf_u64_set(o, i + 1, __buf_u64_get(o, i + 1) + c - 1)
        } else {
            __buf_u64_set(o, 0, __buf_u64_get(o, 0) + 38 * (c - 1))
        }
        __buf_u64_set(o, i, v - c.bit_shl(16))
        i = i + 1
    }
}

fn xfe_add(o: int, a: int, b: int) {
    let mut i = 0
    while i < 16 {
        __buf_u64_set(o, i, __buf_u64_get(a, i) + __buf_u64_get(b, i))
        i = i + 1
    }
}

fn xfe_sub(o: int, a: int, b: int) {
    let mut i = 0
    while i < 16 {
        __buf_u64_set(o, i, __buf_u64_get(a, i) - __buf_u64_get(b, i))
        i = i + 1
    }
}

fn xfe_mul(o: int, a: int, b: int) {
    let t = __buf_u64_new(31)
    let mut z = 0
    while z < 31 {
        __buf_u64_set(t, z, 0)
        z = z + 1
    }
    let mut i = 0
    while i < 16 {
        let ai = __buf_u64_get(a, i)
        let mut j = 0
        while j < 16 {
            let idx = i + j
            __buf_u64_set(t, idx, __buf_u64_get(t, idx) + ai * __buf_u64_get(b, j))
            j = j + 1
        }
        i = i + 1
    }
    let mut k = 0
    while k < 15 {
        __buf_u64_set(t, k, __buf_u64_get(t, k) + 38 * __buf_u64_get(t, k + 16))
        k = k + 1
    }
    let mut m = 0
    while m < 16 {
        __buf_u64_set(o, m, __buf_u64_get(t, m))
        m = m + 1
    }
    xfe_carry(o)
    xfe_carry(o)
}

fn xfe_sq(o: int, a: int) {
    xfe_mul(o, a, a)
}

fn xfe_inv(o: int, inp: int) {
    let c = xfe_new()
    xfe_copy(c, inp)
    let mut a = 253
    while a >= 0 {
        xfe_sq(c, c)
        if a != 2 && a != 4 {
            xfe_mul(c, c, inp)
        }
        a = a - 1
    }
    xfe_copy(o, c)
}

fn xfe_unpack(o: int, bs: Vec<Byte>) {
    let mut i = 0
    while i < 16 {
        __buf_u64_set(o, i, __vec_u8_at(bs, i * 2).bit_or(__vec_u8_at(bs, i * 2 + 1).bit_shl(8)))
        i = i + 1
    }
    __buf_u64_set(o, 15, __buf_u64_get(o, 15).bit_and(0x7fff))
}

fn xfe_pack(n: int) -> Vec<Byte> {
    let t = xfe_new()
    let m = xfe_new()
    xfe_copy(t, n)
    xfe_carry(t)
    xfe_carry(t)
    xfe_carry(t)
    let mut pass = 0
    while pass < 2 {
        __buf_u64_set(m, 0, __buf_u64_get(t, 0) - 0xffed)
        let mut i = 1
        while i < 15 {
            let prev_m = __buf_u64_get(m, i - 1)
            let borrow = prev_m.bit_shr(16).bit_and(1)
            __buf_u64_set(m, i, __buf_u64_get(t, i) - 0xffff - borrow)
            __buf_u64_set(m, i - 1, prev_m.bit_and(0xffff))
            i = i + 1
        }
        let prev14 = __buf_u64_get(m, 14)
        let borrow14 = prev14.bit_shr(16).bit_and(1)
        __buf_u64_set(m, 15, __buf_u64_get(t, 15) - 0x7fff - borrow14)
        __buf_u64_set(m, 14, prev14.bit_and(0xffff))
        let b = __buf_u64_get(m, 15).bit_shr(16).bit_and(1)
        xfe_cswap(t, m, 1 - b)
        pass = pass + 1
    }
    let out = __buf_u8_new(32)
    let mut k = 0
    while k < 16 {
        let limb = __buf_u64_get(t, k)
        __buf_u8_set(out, k * 2, limb.bit_and(0xff))
        __buf_u8_set(out, k * 2 + 1, limb.bit_shr(8).bit_and(0xff))
        k = k + 1
    }
    __buf_u8_to_vec(out, 32)
}

fn x25519_scalarmult(scalar: Vec<Byte>, point: Vec<Byte>) -> Vec<Byte> {
    let z = __buf_u8_new(32)
    let mut i = 0
    while i < 32 {
        __buf_u8_set(z, i, __vec_u8_at(scalar, i))
        i = i + 1
    }
    __buf_u8_set(z, 0, __buf_u8_get(z, 0).bit_and(248))
    __buf_u8_set(z, 31, __buf_u8_get(z, 31).bit_and(127).bit_or(64))

    let x = xfe_new()
    xfe_unpack(x, point)
    let a = xfe_new()
    let b = xfe_new()
    let c = xfe_new()
    let d = xfe_new()
    let e = xfe_new()
    let f = xfe_new()
    let a24 = xfe_new()
    __buf_u64_set(a, 0, 1)
    xfe_copy(b, x)
    __buf_u64_set(d, 0, 1)
    __buf_u64_set(a24, 0, 0xdb41)
    __buf_u64_set(a24, 1, 1)

    let mut pos = 254
    while pos >= 0 {
        let r = __buf_u8_get(z, pos.bit_shr(3)).bit_shr(pos.bit_and(7)).bit_and(1)
        xfe_cswap(a, b, r)
        xfe_cswap(c, d, r)
        xfe_add(e, a, c)
        xfe_sub(a, a, c)
        xfe_add(c, b, d)
        xfe_sub(b, b, d)
        xfe_sq(d, e)
        xfe_sq(f, a)
        xfe_mul(a, c, a)
        xfe_mul(c, b, e)
        xfe_add(e, a, c)
        xfe_sub(a, a, c)
        xfe_sq(b, a)
        xfe_sub(c, d, f)
        xfe_mul(a, c, a24)
        xfe_add(a, a, d)
        xfe_mul(c, c, a)
        xfe_mul(a, d, f)
        xfe_mul(d, b, x)
        xfe_sq(b, e)
        xfe_cswap(a, b, r)
        xfe_cswap(c, d, r)
        pos = pos - 1
    }
    xfe_inv(c, c)
    xfe_mul(a, a, c)
    xfe_pack(a)
}

fn x25519_public_key(secret: Vec<Byte>) -> Vec<Byte> {
    let base = __buf_u8_new(32)
    __buf_u8_set(base, 0, 9)
    let mut i = 1
    while i < 32 {
        __buf_u8_set(base, i, 0)
        i = i + 1
    }
    x25519_scalarmult(secret, __buf_u8_to_vec(base, 32))
}

fn x25519_shared_secret(secret: Vec<Byte>, peer_pub: Vec<Byte>) -> Result<Vec<Byte>, String> {
    if len(peer_pub) != 32 {
        return Err('X25519 公開鍵長が不正です')
    }
    let ss = x25519_scalarmult(secret, peer_pub)
    let mut acc = 0
    let mut i = 0
    while i < 32 {
        acc = acc.bit_or(__vec_u8_at(ss, i))
        i = i + 1
    }
    if acc == 0 {
        return Err('X25519 共有秘密がゼロ点になりました')
    }
    Ok(ss)
}

// ---- BigUint (2^28 base limbs; buf[0] = limb_len, buf[1..=limb_len] = little-endian 28-bit limbs) ----

fn bn_alloc(cap_limbs: int) -> int {
    let p = __buf_u64_new(cap_limbs + 2)
    __buf_u64_set(p, 0, 0)
    p
}

fn bn_len(a: int) -> int {
    __buf_u64_get(a, 0)
}

fn bn_get(a: int, idx: int) -> int {
    if idx < __buf_u64_get(a, 0) {
        __buf_u64_get(a, idx + 1)
    } else {
        0
    }
}

fn bn_trim(a: int) {
    let mut n = __buf_u64_get(a, 0)
    while n > 0 && __buf_u64_get(a, n) == 0 {
        n = n - 1
    }
    __buf_u64_set(a, 0, n)
}

fn bn_from_int(v: int) -> int {
    let r = bn_alloc(3)
    if v <= 0 {
        return r
    }
    __buf_u64_set(r, 1, v.bit_and(0x0fffffff))
    let hi = v.bit_shr(28)
    if hi > 0 {
        __buf_u64_set(r, 2, hi.bit_and(0x0fffffff))
        __buf_u64_set(r, 0, 2)
    } else {
        __buf_u64_set(r, 0, 1)
    }
    r
}

fn bn_clone(a: int) -> int {
    let n = bn_len(a)
    let r = bn_alloc(n + 2)
    __buf_u64_set(r, 0, n)
    let mut i = 1
    while i <= n {
        __buf_u64_set(r, i, __buf_u64_get(a, i))
        i = i + 1
    }
    r
}

fn bn_is_zero(a: int) -> bool {
    bn_len(a) == 0
}

fn bn_from_be(bs: Vec<Byte>) -> int {
    let blen = len(bs)
    let max_limbs = blen * 8 / 28 + 3
    let r = bn_alloc(max_limbs)
    let mut limb_idx = 0
    let mut acc = 0
    let mut bits = 0
    let mut i = blen - 1
    while i >= 0 {
        let b = __vec_u8_at(bs, i)
        acc = acc.bit_or(b.bit_shl(bits))
        bits = bits + 8
        if bits >= 28 {
            limb_idx = limb_idx + 1
            __buf_u64_set(r, limb_idx, acc.bit_and(0x0fffffff))
            acc = acc.bit_shr(28)
            bits = bits - 28
        }
        i = i - 1
    }
    if bits > 0 || acc > 0 {
        limb_idx = limb_idx + 1
        __buf_u64_set(r, limb_idx, acc.bit_and(0x0fffffff))
    }
    __buf_u64_set(r, 0, limb_idx)
    bn_trim(r)
    r
}

fn bn_from_le(bs: Vec<Byte>) -> int {
    let n = len(bs)
    let rev = __buf_u8_new(n + 1)
    let mut i = 0
    while i < n {
        __buf_u8_set(rev, i, __vec_u8_at(bs, n - 1 - i))
        i = i + 1
    }
    bn_from_be(__buf_u8_to_vec(rev, n))
}

fn bn_to_be_padded(a: int, out_len: int) -> Vec<Byte> {
    let out = __buf_u8_new(out_len + 1)
    let mut i = 0
    while i < out_len {
        let byte_idx = out_len - 1 - i
        let bit_pos = i * 8
        let l0 = bit_pos / 28
        let sh = bit_pos % 28
        let mut v = bn_get(a, l0).bit_shr(sh)
        if sh > 20 {
            v = v.bit_or(bn_get(a, l0 + 1).bit_shl(28 - sh))
        }
        __buf_u8_set(out, byte_idx, v.bit_and(0xff))
        i = i + 1
    }
    __buf_u8_to_vec(out, out_len)
}

fn bn_bit_len(a: int) -> int {
    let n = bn_len(a)
    if n == 0 {
        return 0
    }
    let mut top = __buf_u64_get(a, n)
    let mut bits = (n - 1) * 28
    while top > 0 {
        bits = bits + 1
        top = top.bit_shr(1)
    }
    bits
}

fn bn_get_bit(a: int, bit_idx: int) -> int {
    let limb_idx = bit_idx / 28
    let off = bit_idx % 28
    bn_get(a, limb_idx).bit_shr(off).bit_and(1)
}

fn bn_cmp(a: int, b: int) -> int {
    let la = bn_len(a)
    let lb = bn_len(b)
    if la != lb {
        return if la < lb { -1 } else { 1 }
    }
    let mut i = la
    while i >= 1 {
        let va = __buf_u64_get(a, i)
        let vb = __buf_u64_get(b, i)
        if va != vb {
            return if va < vb { -1 } else { 1 }
        }
        i = i - 1
    }
    0
}

fn bn_add(a: int, b: int) -> int {
    let la = bn_len(a)
    let lb = bn_len(b)
    let mx = if la > lb { la } else { lb }
    let r = bn_alloc(mx + 2)
    let mut carry = 0
    let mut i = 0
    while i < mx {
        let s = bn_get(a, i) + bn_get(b, i) + carry
        __buf_u64_set(r, i + 1, s.bit_and(0x0fffffff))
        carry = s.bit_shr(28)
        i = i + 1
    }
    if carry > 0 {
        __buf_u64_set(r, mx + 1, carry)
        __buf_u64_set(r, 0, mx + 1)
    } else {
        __buf_u64_set(r, 0, mx)
    }
    bn_trim(r)
    r
}

fn bn_sub_in_place(a: int, b: int) {
    let la = bn_len(a)
    let mut borrow = 0
    let mut i = 0
    while i < la {
        let d = __buf_u64_get(a, i + 1) - bn_get(b, i) - borrow
        if d < 0 {
            __buf_u64_set(a, i + 1, d + 0x10000000)
            borrow = 1
        } else {
            __buf_u64_set(a, i + 1, d)
            borrow = 0
        }
        i = i + 1
    }
    bn_trim(a)
}

fn bn_sub(a: int, b: int) -> int {
    let r = bn_clone(a)
    bn_sub_in_place(r, b)
    r
}

// r -= q * m * BASE^shift (guaranteed non-negative by ceil-divisor quotient estimation)
fn bn_sub_mul_shifted(r: int, m: int, q: int, shift: int) {
    let ml = bn_len(m)
    let rl = bn_len(r)
    let mut carry = 0
    let mut borrow = 0
    let mut i = 0
    while i < ml || carry > 0 || borrow > 0 {
        let idx = shift + i
        if idx >= rl {
            break
        }
        let prod = (if i < ml { __buf_u64_get(m, i + 1) * q } else { 0 }) + carry
        carry = prod.bit_shr(28)
        let sub_limb = prod.bit_and(0x0fffffff)
        let d = __buf_u64_get(r, idx + 1) - sub_limb - borrow
        if d < 0 {
            __buf_u64_set(r, idx + 1, d + 0x10000000)
            borrow = 1
        } else {
            __buf_u64_set(r, idx + 1, d)
            borrow = 0
        }
        i = i + 1
    }
    bn_trim(r)
}

fn bn_mod_in_place(r: int, m: int) {
    let ml = bn_len(m)
    if ml == 0 {
        return
    }
    let m_top_plus1 = __buf_u64_get(m, ml) + 1
    if m_top_plus1 <= 0 {
        return
    }
    while bn_cmp(r, m) >= 0 {
        let rl = bn_len(r)
        if rl > ml {
            let r_top = __buf_u64_get(r, rl)
            if r_top >= m_top_plus1 {
                let q_hi = r_top / m_top_plus1
                bn_sub_mul_shifted(r, m, q_hi, rl - ml)
            } else {
                let top2 = r_top.bit_shl(28) + __buf_u64_get(r, rl - 1)
                let mut q = top2 / m_top_plus1
                if q <= 0 {
                    q = 1
                }
                bn_sub_mul_shifted(r, m, q, rl - ml - 1)
            }
        } else {
            let q = __buf_u64_get(r, ml) / m_top_plus1
            if q > 1 {
                bn_sub_mul_shifted(r, m, q, 0)
            } else {
                bn_sub_in_place(r, m)
            }
        }
    }
}

fn bn_mod(a: int, m: int) -> int {
    let r = bn_clone(a)
    bn_mod_in_place(r, m)
    r
}

fn bn_mod_add(a: int, b: int, m: int) -> int {
    let r = bn_add(a, b)
    if bn_cmp(r, m) >= 0 {
        bn_sub_in_place(r, m)
    }
    r
}

fn bn_mod_sub(a: int, b: int, m: int) -> int {
    if bn_cmp(a, b) >= 0 {
        bn_sub(a, b)
    } else {
        let diff = bn_sub(b, a)
        bn_sub(m, diff)
    }
}

fn bn_mod_mul(a: int, b: int, m: int) -> int {
    let la = bn_len(a)
    let lb = bn_len(b)
    if la == 0 || lb == 0 {
        return bn_alloc(1)
    }
    let tot = la + lb
    let r = bn_alloc(tot + 2)
    let mut z = 1
    while z <= tot + 1 {
        __buf_u64_set(r, z, 0)
        z = z + 1
    }
    let mut i = 0
    while i < la {
        let ai = __buf_u64_get(a, i + 1)
        let mut carry = 0
        let mut j = 0
        while j < lb {
            let pos = i + j + 1
            let p = ai * __buf_u64_get(b, j + 1) + __buf_u64_get(r, pos) + carry
            __buf_u64_set(r, pos, p.bit_and(0x0fffffff))
            carry = p.bit_shr(28)
            j = j + 1
        }
        let tail_pos = i + lb + 1
        __buf_u64_set(r, tail_pos, __buf_u64_get(r, tail_pos) + carry)
        i = i + 1
    }
    __buf_u64_set(r, 0, tot + 1)
    bn_trim(r)
    bn_mod_in_place(r, m)
    r
}

fn bn_mod_pow(base_in: int, exp: int, m: int) -> int {
    let mut acc = bn_from_int(1)
    let mut cur = bn_mod(base_in, m)
    let nbits = bn_bit_len(exp)
    let mut i = 0
    while i < nbits {
        if bn_get_bit(exp, i) != 0 {
            acc = bn_mod_mul(acc, cur, m)
        }
        if i + 1 < nbits {
            cur = bn_mod_mul(cur, cur, m)
        }
        i = i + 1
    }
    acc
}

fn bn_mod_inv_prime(a: int, p: int) -> int {
    let two = bn_from_int(2)
    let exp = bn_sub(p, two)
    bn_mod_pow(a, exp, p)
}

// ---- RSA PKCS#1 v1.5 & RSA-PSS (SHA-256 / SHA-384) ----

fn hash_by_id(hash_id: int, msg: Vec<Byte>) -> Vec<Byte> {
    if hash_id == 384 {
        sha384(msg)
    } else if hash_id == 512 {
        sha512(msg)
    } else {
        sha256(msg)
    }
}

fn mgf1_mask(hash_id: int, seed: Vec<Byte>, mask_len: int) -> Vec<Byte> {
    let mut out: Vec<Byte> = []
    let mut ctr = 0
    while len(out) < mask_len {
        let c4 = vec_u8_4(
            ctr.bit_shr(24).bit_and(0xff),
            ctr.bit_shr(16).bit_and(0xff),
            ctr.bit_shr(8).bit_and(0xff),
            ctr.bit_and(0xff),
        )
        out = __vec_u8_concat(out, hash_by_id(hash_id, __vec_u8_concat(seed, c4)))
        ctr = ctr + 1
    }
    __vec_u8_slice(out, 0, mask_len)
}

fn rsa_public_op(n_bytes: Vec<Byte>, e_bytes: Vec<Byte>, sig: Vec<Byte>) -> Option<Vec<Byte>> {
    let k = len(n_bytes)
    if k < 64 || len(sig) != k {
        return None
    }
    let n = bn_from_be(n_bytes)
    let e = bn_from_be(e_bytes)
    let s = bn_from_be(sig)
    if bn_is_zero(n) || bn_is_zero(e) || bn_cmp(s, n) >= 0 {
        return None
    }
    let m = bn_mod_pow(s, e, n)
    Some(bn_to_be_padded(m, k))
}

fn verify_rsa_pkcs1(n_bytes: Vec<Byte>, e_bytes: Vec<Byte>, hash_id: int, msg: Vec<Byte>, sig: Vec<Byte>) -> bool {
    let em = match rsa_public_op(n_bytes, e_bytes, sig) {
        Some(b) -> b,
        None -> return false,
    }
    let digest = hash_by_id(hash_id, msg)
    let prefix: Vec<Byte> = if hash_id == 384 {
        [0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02, 0x05, 0x00, 0x04, 0x30]
    } else {
        [0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20]
    }
    let t = __vec_u8_concat(prefix, digest)
    let k = len(em)
    if k < len(t) + 11 {
        return false
    }
    let ps_len = k - len(t) - 3
    let want = __vec_u8_concat(
        __vec_u8_concat(vec_u8_2(0x00, 0x01), vec_u8_fill(ps_len, 0xff)),
        __vec_u8_concat(vec_u8_1(0x00), t),
    )
    constant_time_eq(em, want)
}

fn verify_rsa_pss(n_bytes: Vec<Byte>, e_bytes: Vec<Byte>, hash_id: int, msg: Vec<Byte>, sig: Vec<Byte>) -> bool {
    let k = len(n_bytes)
    if k < 64 || len(sig) != k {
        return false
    }
    let n = bn_from_be(n_bytes)
    let e = bn_from_be(e_bytes)
    let s = bn_from_be(sig)
    if bn_is_zero(n) || bn_is_zero(e) || bn_cmp(s, n) >= 0 {
        return false
    }
    let mod_bits = bn_bit_len(n)
    if mod_bits < 512 {
        return false
    }
    let em_bits = mod_bits - 1
    let em_len = (em_bits + 7) / 8
    let full = bn_to_be_padded(bn_mod_pow(s, e, n), k)
    if em_len < k && __vec_u8_at(full, 0) != 0 {
        return false
    }
    let em = __vec_u8_slice(full, k - em_len, k)
    let h_len = if hash_id == 384 { 48 } else { 32 }
    let s_len = h_len
    if em_len < h_len + s_len + 2 || __vec_u8_at(em, em_len - 1) != 0xbc {
        return false
    }
    let db_len = em_len - h_len - 1
    let masked_db = __vec_u8_slice(em, 0, db_len)
    let h = __vec_u8_slice(em, db_len, db_len + h_len)
    let top_zero_bits = 8 * em_len - em_bits
    let top_mask = 0xff.bit_shr(top_zero_bits)
    if __vec_u8_at(masked_db, 0).bit_and(0xff.bit_xor(top_mask)) != 0 {
        return false
    }
    let db_mask = mgf1_mask(hash_id, h, db_len)
    let db = __buf_u8_new(db_len + 1)
    let mut i = 0
    while i < db_len {
        let mut v = __vec_u8_at(masked_db, i).bit_xor(__vec_u8_at(db_mask, i))
        if i == 0 {
            v = v.bit_and(top_mask)
        }
        __buf_u8_set(db, i, v)
        i = i + 1
    }
    let pad_zeros = db_len - s_len - 1
    let mut z = 0
    while z < pad_zeros {
        if __buf_u8_get(db, z) != 0 {
            return false
        }
        z = z + 1
    }
    if __buf_u8_get(db, pad_zeros) != 0x01 {
        return false
    }
    let db_vec = __buf_u8_to_vec(db, db_len)
    let salt = __vec_u8_slice(db_vec, db_len - s_len, db_len)
    let m_hash = hash_by_id(hash_id, msg)
    let m_prime = __vec_u8_concat(__vec_u8_concat(vec_u8_zeros(8), m_hash), salt)
    constant_time_eq(hash_by_id(hash_id, m_prime), h)
}
"#;
