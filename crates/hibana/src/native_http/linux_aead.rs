//! Linux 静的 ELF64 用内蔵ランタイム Part 2: TLS 1.3 HKDF-Expand-Label・ChaCha20-Poly1305 (`0x1303`)・AES-128-GCM (`0x1301`)。

pub const LINUX_RT_AEAD: &str = r#"
fn tls_hkdf_extract_256(salt: Vec<Byte>, ikm: Vec<Byte>) -> Vec<Byte> {
    hmac_sha256(salt, ikm)
}

fn tls_hkdf_expand_256(prk: Vec<Byte>, info: Vec<Byte>, out_len: int) -> Vec<Byte> {
    let mut out: Vec<Byte> = []
    let mut prev: Vec<Byte> = []
    let mut ctr = 1
    while len(out) < out_len {
        let msg = __vec_u8_concat(__vec_u8_concat(prev, info), vec_u8_1(ctr))
        prev = hmac_sha256(prk, msg)
        out = __vec_u8_concat(out, prev)
        ctr = ctr + 1
    }
    __vec_u8_slice(out, 0, out_len)
}

fn tls_hkdf_expand_label_256(secret: Vec<Byte>, label: String, context: Vec<Byte>, out_len: int) -> Vec<Byte> {
    let full_lbl = to_utf8_bytes(`tls13 {label}`)
    let hdr = vec_u8_3(
        out_len.bit_shr(8).bit_and(0xff),
        out_len.bit_and(0xff),
        len(full_lbl),
    )
    let info = __vec_u8_concat(
        __vec_u8_concat(__vec_u8_concat(hdr, full_lbl), vec_u8_1(len(context))),
        context,
    )
    tls_hkdf_expand_256(secret, info, out_len)
}

fn tls_derive_secret_256(secret: Vec<Byte>, label: String, transcript_hash: Vec<Byte>) -> Vec<Byte> {
    tls_hkdf_expand_label_256(secret, label, transcript_hash, 32)
}

// ---- ChaCha20-Poly1305 (RFC 8439, TLS suite 0x1303) ----

fn chacha_qr(st: int, a: int, b: int, c: int, d: int) {
    let mut va = __buf_u64_get(st, a)
    let mut vb = __buf_u64_get(st, b)
    let mut vc = __buf_u64_get(st, c)
    let mut vd = __buf_u64_get(st, d)
    va = u32_mask(va + vb)
    vd = rotl32(vd.bit_xor(va), 16)
    vc = u32_mask(vc + vd)
    vb = rotl32(vb.bit_xor(vc), 12)
    va = u32_mask(va + vb)
    vd = rotl32(vd.bit_xor(va), 8)
    vc = u32_mask(vc + vd)
    vb = rotl32(vb.bit_xor(vc), 7)
    __buf_u64_set(st, a, va)
    __buf_u64_set(st, b, vb)
    __buf_u64_set(st, c, vc)
    __buf_u64_set(st, d, vd)
}

fn chacha20_block(key: Vec<Byte>, counter: int, nonce: Vec<Byte>, out_ptr: int) {
    let init = __buf_u64_new(16)
    __buf_u64_set(init, 0, 0x61707865)
    __buf_u64_set(init, 1, 0x3320646e)
    __buf_u64_set(init, 2, 0x79622d32)
    __buf_u64_set(init, 3, 0x6b206574)
    let mut k = 0
    while k < 8 {
        __buf_u64_set(init, 4 + k, read_u32_le_buf(key, k * 4))
        k = k + 1
    }
    __buf_u64_set(init, 12, u32_mask(counter))
    __buf_u64_set(init, 13, read_u32_le_buf(nonce, 0))
    __buf_u64_set(init, 14, read_u32_le_buf(nonce, 4))
    __buf_u64_set(init, 15, read_u32_le_buf(nonce, 8))

    let w = __buf_u64_new(16)
    let mut i = 0
    while i < 16 {
        __buf_u64_set(w, i, __buf_u64_get(init, i))
        i = i + 1
    }
    let mut rnd = 0
    while rnd < 10 {
        chacha_qr(w, 0, 4, 8, 12)
        chacha_qr(w, 1, 5, 9, 13)
        chacha_qr(w, 2, 6, 10, 14)
        chacha_qr(w, 3, 7, 11, 15)
        chacha_qr(w, 0, 5, 10, 15)
        chacha_qr(w, 1, 6, 11, 12)
        chacha_qr(w, 2, 7, 8, 13)
        chacha_qr(w, 3, 4, 9, 14)
        rnd = rnd + 1
    }
    let mut j = 0
    while j < 16 {
        let v = u32_mask(__buf_u64_get(w, j) + __buf_u64_get(init, j))
        __buf_u8_set(out_ptr, j * 4, v.bit_and(0xff))
        __buf_u8_set(out_ptr, j * 4 + 1, v.bit_shr(8).bit_and(0xff))
        __buf_u8_set(out_ptr, j * 4 + 2, v.bit_shr(16).bit_and(0xff))
        __buf_u8_set(out_ptr, j * 4 + 3, v.bit_shr(24).bit_and(0xff))
        j = j + 1
    }
}

fn chacha20_xor(key: Vec<Byte>, start_ctr: int, nonce: Vec<Byte>, input: Vec<Byte>) -> Vec<Byte> {
    let n = len(input)
    let out = __buf_u8_new(n + 1)
    let ks = __buf_u8_new(64)
    let mut off = 0
    let mut ctr = start_ctr
    while off < n {
        chacha20_block(key, ctr, nonce, ks)
        let take = if n - off < 64 { n - off } else { 64 }
        let mut i = 0
        while i < take {
            __buf_u8_set(out, off + i, __vec_u8_at(input, off + i).bit_xor(__buf_u8_get(ks, i)))
            i = i + 1
        }
        off = off + take
        ctr = ctr + 1
    }
    __buf_u8_to_vec(out, n)
}

fn poly1305_mac(otk: Vec<Byte>, msg: Vec<Byte>) -> Vec<Byte> {
    let t0 = read_u32_le_buf(otk, 0)
    let t1 = read_u32_le_buf(otk, 4)
    let t2 = read_u32_le_buf(otk, 8)
    let t3 = read_u32_le_buf(otk, 12)

    let r0 = t0.bit_and(0x3ffffff)
    let r1 = t0.bit_shr(26).bit_or(t1.bit_shl(6)).bit_and(0x3ffff03)
    let r2 = t1.bit_shr(20).bit_or(t2.bit_shl(12)).bit_and(0x3ffc0ff)
    let r3 = t2.bit_shr(14).bit_or(t3.bit_shl(18)).bit_and(0x3f03fff)
    let r4 = t3.bit_shr(8).bit_and(0x00fffff)

    let s1 = r1 * 5
    let s2 = r2 * 5
    let s3 = r3 * 5
    let s4 = r4 * 5

    let mut h0 = 0
    let mut h1 = 0
    let mut h2 = 0
    let mut h3 = 0
    let mut h4 = 0

    let n = len(msg)
    let blk = __buf_u8_new(17)
    let mut off = 0
    while off < n {
        let mut z = 0
        while z < 17 {
            __buf_u8_set(blk, z, 0)
            z = z + 1
        }
        let take = if n - off < 16 { n - off } else { 16 }
        let mut i = 0
        while i < take {
            __buf_u8_set(blk, i, __vec_u8_at(msg, off + i))
            i = i + 1
        }
        __buf_u8_set(blk, take, 1)
        let w0 = __buf_u8_get(blk, 0)
            .bit_or(__buf_u8_get(blk, 1).bit_shl(8))
            .bit_or(__buf_u8_get(blk, 2).bit_shl(16))
            .bit_or(__buf_u8_get(blk, 3).bit_shl(24))
        let w1 = __buf_u8_get(blk, 4)
            .bit_or(__buf_u8_get(blk, 5).bit_shl(8))
            .bit_or(__buf_u8_get(blk, 6).bit_shl(16))
            .bit_or(__buf_u8_get(blk, 7).bit_shl(24))
        let w2 = __buf_u8_get(blk, 8)
            .bit_or(__buf_u8_get(blk, 9).bit_shl(8))
            .bit_or(__buf_u8_get(blk, 10).bit_shl(16))
            .bit_or(__buf_u8_get(blk, 11).bit_shl(24))
        let w3 = __buf_u8_get(blk, 12)
            .bit_or(__buf_u8_get(blk, 13).bit_shl(8))
            .bit_or(__buf_u8_get(blk, 14).bit_shl(16))
            .bit_or(__buf_u8_get(blk, 15).bit_shl(24))
        let hibit = __buf_u8_get(blk, 16).bit_shl(24)

        h0 = h0 + w0.bit_and(0x3ffffff)
        h1 = h1 + w0.bit_shr(26).bit_or(w1.bit_shl(6)).bit_and(0x3ffffff)
        h2 = h2 + w1.bit_shr(20).bit_or(w2.bit_shl(12)).bit_and(0x3ffffff)
        h3 = h3 + w2.bit_shr(14).bit_or(w3.bit_shl(18)).bit_and(0x3ffffff)
        h4 = h4 + w3.bit_shr(8).bit_or(hibit)

        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1
        let d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2
        let d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3
        let d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4
        let d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0

        let mut c = d0.bit_shr(26)
        h0 = d0.bit_and(0x3ffffff)
        let t_d1 = d1 + c
        c = t_d1.bit_shr(26)
        h1 = t_d1.bit_and(0x3ffffff)
        let t_d2 = d2 + c
        c = t_d2.bit_shr(26)
        h2 = t_d2.bit_and(0x3ffffff)
        let t_d3 = d3 + c
        c = t_d3.bit_shr(26)
        h3 = t_d3.bit_and(0x3ffffff)
        let t_d4 = d4 + c
        c = t_d4.bit_shr(26)
        h4 = t_d4.bit_and(0x3ffffff)
        h0 = h0 + c * 5
        c = h0.bit_shr(26)
        h0 = h0.bit_and(0x3ffffff)
        h1 = h1 + c

        off = off + take
    }

    let mut c = h1.bit_shr(26)
    h1 = h1.bit_and(0x3ffffff)
    h2 = h2 + c
    c = h2.bit_shr(26)
    h2 = h2.bit_and(0x3ffffff)
    h3 = h3 + c
    c = h3.bit_shr(26)
    h3 = h3.bit_and(0x3ffffff)
    h4 = h4 + c
    c = h4.bit_shr(26)
    h4 = h4.bit_and(0x3ffffff)
    h0 = h0 + c * 5
    c = h0.bit_shr(26)
    h0 = h0.bit_and(0x3ffffff)
    h1 = h1 + c

    let mut g0 = h0 + 5
    c = g0.bit_shr(26)
    g0 = g0.bit_and(0x3ffffff)
    let mut g1 = h1 + c
    c = g1.bit_shr(26)
    g1 = g1.bit_and(0x3ffffff)
    let mut g2 = h2 + c
    c = g2.bit_shr(26)
    g2 = g2.bit_and(0x3ffffff)
    let mut g3 = h3 + c
    c = g3.bit_shr(26)
    g3 = g3.bit_and(0x3ffffff)
    let g4 = h4 + c - 0x4000000

    let use_g = g4 >= 0
    if use_g {
        h0 = g0
        h1 = g1
        h2 = g2
        h3 = g3
        h4 = g4
    }

    let f0 = u32_mask(h0.bit_or(h1.bit_shl(26))) + read_u32_le_buf(otk, 16)
    let f1 = u32_mask(h1.bit_shr(6).bit_or(h2.bit_shl(20))) + read_u32_le_buf(otk, 20) + f0.bit_shr(32)
    let f2 = u32_mask(h2.bit_shr(12).bit_or(h3.bit_shl(14))) + read_u32_le_buf(otk, 24) + f1.bit_shr(32)
    let f3 = u32_mask(h3.bit_shr(18).bit_or(h4.bit_shl(8))) + read_u32_le_buf(otk, 28) + f2.bit_shr(32)

    let tag = __buf_u8_new(16)
    let words = [u32_mask(f0), u32_mask(f1), u32_mask(f2), u32_mask(f3)]
    let mut wi = 0
    while 0 <= wi && wi < len(words) {
        let w = words[wi]
        __buf_u8_set(tag, wi * 4, w.bit_and(0xff))
        __buf_u8_set(tag, wi * 4 + 1, w.bit_shr(8).bit_and(0xff))
        __buf_u8_set(tag, wi * 4 + 2, w.bit_shr(16).bit_and(0xff))
        __buf_u8_set(tag, wi * 4 + 3, w.bit_shr(24).bit_and(0xff))
        wi = wi + 1
    }
    __buf_u8_to_vec(tag, 16)
}

fn poly1305_aead_input(aad: Vec<Byte>, ct: Vec<Byte>) -> Vec<Byte> {
    let alen = len(aad)
    let clen = len(ct)
    let apad = (16 - (alen % 16)) % 16
    let cpad = (16 - (clen % 16)) % 16
    let tot = alen + apad + clen + cpad + 16
    let buf = __buf_u8_new(tot)
    let mut z = 0
    while z < tot {
        __buf_u8_set(buf, z, 0)
        z = z + 1
    }
    let mut i = 0
    while i < alen {
        __buf_u8_set(buf, i, __vec_u8_at(aad, i))
        i = i + 1
    }
    let c_off = alen + apad
    let mut j = 0
    while j < clen {
        __buf_u8_set(buf, c_off + j, __vec_u8_at(ct, j))
        j = j + 1
    }
    let l_off = c_off + clen + cpad
    let mut b = 0
    while b < 8 {
        __buf_u8_set(buf, l_off + b, alen.bit_shr(b * 8).bit_and(0xff))
        __buf_u8_set(buf, l_off + 8 + b, clen.bit_shr(b * 8).bit_and(0xff))
        b = b + 1
    }
    __buf_u8_to_vec(buf, tot)
}

// ---- AES-128-GCM (FIPS 197 + NIST SP 800-38D, TLS suite 0x1301) ----

fn build_aes_sbox() -> int {
    let sbox = __buf_u8_new(256)
    __buf_u8_set(sbox, 0, 0x63)
    let mut p = 1
    let mut q = 1
    let mut step = 0
    while step < 255 {
        let p2 = if p.bit_and(0x80) != 0 { p.bit_shl(1).bit_xor(0x11b) } else { p.bit_shl(1) }
        p = p.bit_xor(p2).bit_and(0xff)
        q = q.bit_xor(q.bit_shl(1)).bit_and(0xff)
        q = q.bit_xor(q.bit_shl(2)).bit_and(0xff)
        q = q.bit_xor(q.bit_shl(4)).bit_and(0xff)
        if q.bit_and(0x80) != 0 {
            q = q.bit_xor(0x09)
        }
        let r1 = q.bit_shl(1).bit_or(q.bit_shr(7)).bit_and(0xff)
        let r2 = q.bit_shl(2).bit_or(q.bit_shr(6)).bit_and(0xff)
        let r3 = q.bit_shl(3).bit_or(q.bit_shr(5)).bit_and(0xff)
        let r4 = q.bit_shl(4).bit_or(q.bit_shr(4)).bit_and(0xff)
        __buf_u8_set(sbox, p, q.bit_xor(r1).bit_xor(r2).bit_xor(r3).bit_xor(r4).bit_xor(0x63))
        step = step + 1
    }
    sbox
}

fn aes_xtime(x: int) -> int {
    let s = x.bit_shl(1).bit_and(0xff)
    if x.bit_and(0x80) != 0 { s.bit_xor(0x1b) } else { s }
}

fn aes128_expand_key(key: Vec<Byte>, sbox: int) -> int {
    let rk = __buf_u8_new(176)
    let mut i = 0
    while i < 16 {
        __buf_u8_set(rk, i, __vec_u8_at(key, i))
        i = i + 1
    }
    let mut rcon = 1
    let mut pos = 16
    while pos < 176 {
        let mut t0 = __buf_u8_get(rk, pos - 4)
        let mut t1 = __buf_u8_get(rk, pos - 3)
        let mut t2 = __buf_u8_get(rk, pos - 2)
        let mut t3 = __buf_u8_get(rk, pos - 1)
        if pos % 16 == 0 {
            let u0 = __buf_u8_get(sbox, t1).bit_xor(rcon)
            let u1 = __buf_u8_get(sbox, t2)
            let u2 = __buf_u8_get(sbox, t3)
            let u3 = __buf_u8_get(sbox, t0)
            t0 = u0
            t1 = u1
            t2 = u2
            t3 = u3
            rcon = aes_xtime(rcon)
        }
        __buf_u8_set(rk, pos, __buf_u8_get(rk, pos - 16).bit_xor(t0))
        __buf_u8_set(rk, pos + 1, __buf_u8_get(rk, pos - 15).bit_xor(t1))
        __buf_u8_set(rk, pos + 2, __buf_u8_get(rk, pos - 14).bit_xor(t2))
        __buf_u8_set(rk, pos + 3, __buf_u8_get(rk, pos - 13).bit_xor(t3))
        pos = pos + 4
    }
    rk
}

fn aes128_encrypt_block(rk: int, sbox: int, in_ptr: int, out_ptr: int) {
    let s = __buf_u8_new(16)
    let t = __buf_u8_new(16)
    let mut i = 0
    while i < 16 {
        __buf_u8_set(s, i, __buf_u8_get(in_ptr, i).bit_xor(__buf_u8_get(rk, i)))
        i = i + 1
    }
    let mut rnd = 1
    while rnd <= 10 {
        let mut k = 0
        while k < 16 {
            __buf_u8_set(t, k, __buf_u8_get(sbox, __buf_u8_get(s, k)))
            k = k + 1
        }
        // ShiftRows
        __buf_u8_set(s, 0, __buf_u8_get(t, 0))
        __buf_u8_set(s, 1, __buf_u8_get(t, 5))
        __buf_u8_set(s, 2, __buf_u8_get(t, 10))
        __buf_u8_set(s, 3, __buf_u8_get(t, 15))
        __buf_u8_set(s, 4, __buf_u8_get(t, 4))
        __buf_u8_set(s, 5, __buf_u8_get(t, 9))
        __buf_u8_set(s, 6, __buf_u8_get(t, 14))
        __buf_u8_set(s, 7, __buf_u8_get(t, 3))
        __buf_u8_set(s, 8, __buf_u8_get(t, 8))
        __buf_u8_set(s, 9, __buf_u8_get(t, 13))
        __buf_u8_set(s, 10, __buf_u8_get(t, 2))
        __buf_u8_set(s, 11, __buf_u8_get(t, 7))
        __buf_u8_set(s, 12, __buf_u8_get(t, 12))
        __buf_u8_set(s, 13, __buf_u8_get(t, 1))
        __buf_u8_set(s, 14, __buf_u8_get(t, 6))
        __buf_u8_set(s, 15, __buf_u8_get(t, 11))

        if rnd < 10 {
            let mut col = 0
            while col < 16 {
                let a0 = __buf_u8_get(s, col)
                let a1 = __buf_u8_get(s, col + 1)
                let a2 = __buf_u8_get(s, col + 2)
                let a3 = __buf_u8_get(s, col + 3)
                let ax = a0.bit_xor(a1).bit_xor(a2).bit_xor(a3)
                __buf_u8_set(s, col, a0.bit_xor(ax).bit_xor(aes_xtime(a0.bit_xor(a1))))
                __buf_u8_set(s, col + 1, a1.bit_xor(ax).bit_xor(aes_xtime(a1.bit_xor(a2))))
                __buf_u8_set(s, col + 2, a2.bit_xor(ax).bit_xor(aes_xtime(a2.bit_xor(a3))))
                __buf_u8_set(s, col + 3, a3.bit_xor(ax).bit_xor(aes_xtime(a3.bit_xor(a0))))
                col = col + 4
            }
        }
        let rk_off = rnd * 16
        let mut r = 0
        while r < 16 {
            __buf_u8_set(s, r, __buf_u8_get(s, r).bit_xor(__buf_u8_get(rk, rk_off + r)))
            r = r + 1
        }
        rnd = rnd + 1
    }
    let mut m = 0
    while m < 16 {
        __buf_u8_set(out_ptr, m, __buf_u8_get(s, m))
        m = m + 1
    }
}

fn read_u64_be_ptr(p: int, off: int) -> int {
    let mut acc = 0
    let mut i = 0
    while i < 8 {
        acc = acc.bit_shl(8).bit_or(__buf_u8_get(p, off + i))
        i = i + 1
    }
    acc
}

fn write_u64_be_ptr(p: int, off: int, val: int) {
    let mut i = 0
    while i < 8 {
        __buf_u8_set(p, off + i, val.bit_shr(56 - i * 8).bit_and(0xff))
        i = i + 1
    }
}

fn ghash_mul_block(y_ptr: int, h_hi: int, h_lo: int) {
    let x_hi = read_u64_be_ptr(y_ptr, 0)
    let x_lo = read_u64_be_ptr(y_ptr, 8)
    let mut z_hi = 0
    let mut z_lo = 0
    let mut v_hi = h_hi
    let mut v_lo = h_lo
    let r_poly = u64_hl(0xe1000000, 0x00000000)

    let mut bit = 0
    while bit < 128 {
        let xb = if bit < 64 {
            x_hi.bit_shr(63 - bit).bit_and(1)
        } else {
            x_lo.bit_shr(127 - bit).bit_and(1)
        }
        if xb != 0 {
            z_hi = z_hi.bit_xor(v_hi)
            z_lo = z_lo.bit_xor(v_lo)
        }
        let lsb = v_lo.bit_and(1)
        v_lo = v_lo.bit_shr(1).bit_or(v_hi.bit_and(1).bit_shl(63))
        v_hi = v_hi.bit_shr(1)
        if lsb != 0 {
            v_hi = v_hi.bit_xor(r_poly)
        }
        bit = bit + 1
    }
    write_u64_be_ptr(y_ptr, 0, z_hi)
    write_u64_be_ptr(y_ptr, 8, z_lo)
}

fn ghash_update_bytes(y_ptr: int, h_hi: int, h_lo: int, data: Vec<Byte>) {
    let n = len(data)
    let mut off = 0
    while off < n {
        let take = if n - off < 16 { n - off } else { 16 }
        let mut i = 0
        while i < take {
            __buf_u8_set(y_ptr, i, __buf_u8_get(y_ptr, i).bit_xor(__vec_u8_at(data, off + i)))
            i = i + 1
        }
        ghash_mul_block(y_ptr, h_hi, h_lo)
        off = off + 16
    }
}

fn aes128_gctr(rk: int, sbox: int, nonce: Vec<Byte>, start_ctr: int, input: Vec<Byte>) -> Vec<Byte> {
    let n = len(input)
    let out = __buf_u8_new(n + 1)
    let cb = __buf_u8_new(16)
    let ks = __buf_u8_new(16)
    let mut i = 0
    while i < 12 {
        __buf_u8_set(cb, i, __vec_u8_at(nonce, i))
        i = i + 1
    }
    let mut ctr = start_ctr
    let mut off = 0
    while off < n {
        __buf_u8_set(cb, 12, ctr.bit_shr(24).bit_and(0xff))
        __buf_u8_set(cb, 13, ctr.bit_shr(16).bit_and(0xff))
        __buf_u8_set(cb, 14, ctr.bit_shr(8).bit_and(0xff))
        __buf_u8_set(cb, 15, ctr.bit_and(0xff))
        aes128_encrypt_block(rk, sbox, cb, ks)
        let take = if n - off < 16 { n - off } else { 16 }
        let mut j = 0
        while j < take {
            __buf_u8_set(out, off + j, __vec_u8_at(input, off + j).bit_xor(__buf_u8_get(ks, j)))
            j = j + 1
        }
        off = off + take
        ctr = u32_mask(ctr + 1)
    }
    __buf_u8_to_vec(out, n)
}

fn aes128_gcm_tag(rk: int, sbox: int, nonce: Vec<Byte>, aad: Vec<Byte>, ct: Vec<Byte>) -> Vec<Byte> {
    let zero16 = __buf_u8_new(16)
    let h_buf = __buf_u8_new(16)
    let y_buf = __buf_u8_new(16)
    let mut z = 0
    while z < 16 {
        __buf_u8_set(zero16, z, 0)
        __buf_u8_set(y_buf, z, 0)
        z = z + 1
    }
    aes128_encrypt_block(rk, sbox, zero16, h_buf)
    let h_hi = read_u64_be_ptr(h_buf, 0)
    let h_lo = read_u64_be_ptr(h_buf, 8)
    ghash_update_bytes(y_buf, h_hi, h_lo, aad)
    ghash_update_bytes(y_buf, h_hi, h_lo, ct)

    let abits = len(aad) * 8
    let cbits = len(ct) * 8
    let mut b = 0
    while b < 8 {
        __buf_u8_set(y_buf, b, __buf_u8_get(y_buf, b).bit_xor(abits.bit_shr(56 - b * 8).bit_and(0xff)))
        __buf_u8_set(y_buf, 8 + b, __buf_u8_get(y_buf, 8 + b).bit_xor(cbits.bit_shr(56 - b * 8).bit_and(0xff)))
        b = b + 1
    }
    ghash_mul_block(y_buf, h_hi, h_lo)

    let j0 = __buf_u8_new(16)
    let ej0 = __buf_u8_new(16)
    let mut k = 0
    while k < 12 {
        __buf_u8_set(j0, k, __vec_u8_at(nonce, k))
        k = k + 1
    }
    __buf_u8_set(j0, 12, 0)
    __buf_u8_set(j0, 13, 0)
    __buf_u8_set(j0, 14, 0)
    __buf_u8_set(j0, 15, 1)
    aes128_encrypt_block(rk, sbox, j0, ej0)

    let tag = __buf_u8_new(16)
    let mut m = 0
    while m < 16 {
        __buf_u8_set(tag, m, __buf_u8_get(y_buf, m).bit_xor(__buf_u8_get(ej0, m)))
        m = m + 1
    }
    __buf_u8_to_vec(tag, 16)
}

fn tls_aead_seal(suite: int, key: Vec<Byte>, nonce: Vec<Byte>, aad: Vec<Byte>, plain: Vec<Byte>) -> Vec<Byte> {
    if suite == 0x1303 {
        let blk0 = __buf_u8_new(64)
        chacha20_block(key, 0, nonce, blk0)
        let otk = __buf_u8_to_vec(blk0, 32)
        let ct = chacha20_xor(key, 1, nonce, plain)
        let tag = poly1305_mac(otk, poly1305_aead_input(aad, ct))
        __vec_u8_concat(ct, tag)
    } else {
        let sbox = build_aes_sbox()
        let rk = aes128_expand_key(key, sbox)
        let ct = aes128_gctr(rk, sbox, nonce, 2, plain)
        let tag = aes128_gcm_tag(rk, sbox, nonce, aad, ct)
        __vec_u8_concat(ct, tag)
    }
}

fn tls_aead_open(
    suite: int,
    key: Vec<Byte>,
    nonce: Vec<Byte>,
    aad: Vec<Byte>,
    ct_and_tag: Vec<Byte>,
) -> Result<Vec<Byte>, String> {
    let total = len(ct_and_tag)
    if total < 16 {
        return Err('TLS AEAD 暗号文が短すぎます')
    }
    let ct = __vec_u8_slice(ct_and_tag, 0, total - 16)
    let got_tag = __vec_u8_slice(ct_and_tag, total - 16, total)
    if suite == 0x1303 {
        let blk0 = __buf_u8_new(64)
        chacha20_block(key, 0, nonce, blk0)
        let otk = __buf_u8_to_vec(blk0, 32)
        let want_tag = poly1305_mac(otk, poly1305_aead_input(aad, ct))
        if !constant_time_eq(got_tag, want_tag) {
            return Err('TLS ChaCha20-Poly1305 認証タグ検証に失敗しました')
        }
        Ok(chacha20_xor(key, 1, nonce, ct))
    } else {
        let sbox = build_aes_sbox()
        let rk = aes128_expand_key(key, sbox)
        let want_tag = aes128_gcm_tag(rk, sbox, nonce, aad, ct)
        if !constant_time_eq(got_tag, want_tag) {
            return Err('TLS AES-128-GCM 認証タグ検証に失敗しました')
        }
        Ok(aes128_gctr(rk, sbox, nonce, 2, ct))
    }
}
"#;
