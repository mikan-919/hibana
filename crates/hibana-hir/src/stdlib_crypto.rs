//! 埋め込み暗号・符号化標準ライブラリ（`std::crypto`、全4バックエンド純粋動作）。

pub const STD_CRYPTO_SOURCE: &str = r#"
use std -> {
    Result, to_utf8_bytes, from_utf8_bytes, unwrap_or,
    bit_and, bit_or, bit_xor, bit_not, bit_shl, bit_shr, wrapping_add, u8_mask
}

pub type Byte = int[b -> 0 <= b && b <= 255]

fn concat_bytes(a: Vec<Byte>, b: Vec<Byte>) -> Vec<Byte> {
    let mut out = a
    let mut i = 0
    while 0 <= i && i < len(b) {
        out = push(out, b[i])
        i = i + 1
    }
    out
}

fn at_b(xs: Vec<Byte>, idx: int) -> int {
    if 0 <= idx && idx < len(xs) {
        xs[idx]
    } else {
        0
    }
}

fn at_i(xs: Vec<int>, idx: int) -> int {
    if 0 <= idx && idx < len(xs) {
        xs[idx]
    } else {
        0
    }
}

fn hex_nibble_char(v: int) -> Byte {
    let n = v.bit_and(15)
    if n < 10 {
        (48 + n).u8_mask()
    } else {
        (87 + n).u8_mask()
    }
}

fn decode_hex_nibble(b: int) -> int {
    if 48 <= b && b <= 57 {
        b - 48
    } else if 97 <= b && b <= 102 {
        b - 87
    } else if 65 <= b && b <= 70 {
        b - 55
    } else {
        -1
    }
}

pub fn hex_encode(bytes: Vec<Byte>) -> String with {} {
    let mut out: Vec<Byte> = []
    let n = len(bytes)
    let mut i = 0
    while i < n {
        let b = at_b(bytes, i)
        out = push(out, hex_nibble_char(b.bit_shr(4)))
        out = push(out, hex_nibble_char(b))
        i = i + 1
    }
    from_utf8_bytes(out).unwrap_or('')
}

pub fn hex_decode(s: String) -> Result<Vec<Byte>, String> with {} {
    let raw = to_utf8_bytes(s)
    let n = len(raw)
    if n % 2 != 0 {
        return Err('16進文字列の長さが奇数です')
    }
    let mut out: Vec<Byte> = []
    let mut i = 0
    while i < n {
        let hi = decode_hex_nibble(at_b(raw, i))
        let lo = decode_hex_nibble(at_b(raw, i + 1))
        if hi < 0 || lo < 0 {
            return Err('不正な16進文字が含まれています')
        }
        out = push(out, hi.bit_shl(4).bit_or(lo).u8_mask())
        i = i + 2
    }
    Ok(out)
}

fn b64_enc_byte(idx: int, url_safe: bool) -> Byte {
    let v = idx.bit_and(63)
    if v < 26 {
        (65 + v).u8_mask()
    } else if v < 52 {
        (71 + v).u8_mask()
    } else if v < 62 {
        (v - 4).u8_mask()
    } else if v == 62 {
        if url_safe { 45 } else { 43 }
    } else {
        if url_safe { 95 } else { 47 }
    }
}

fn b64_encode_inner(bytes: Vec<Byte>, url_safe: bool, pad: bool) -> String {
    let n = len(bytes)
    let mut out: Vec<Byte> = []
    let mut i = 0
    while i + 3 <= n {
        let b0 = at_b(bytes, i)
        let b1 = at_b(bytes, i + 1)
        let b2 = at_b(bytes, i + 2)
        let triple = b0.bit_shl(16).bit_or(b1.bit_shl(8)).bit_or(b2)
        out = push(out, b64_enc_byte(triple.bit_shr(18), url_safe))
        out = push(out, b64_enc_byte(triple.bit_shr(12), url_safe))
        out = push(out, b64_enc_byte(triple.bit_shr(6), url_safe))
        out = push(out, b64_enc_byte(triple, url_safe))
        i = i + 3
    }
    let rem = n - i
    if rem == 1 {
        let b0 = at_b(bytes, i)
        out = push(out, b64_enc_byte(b0.bit_shr(2), url_safe))
        out = push(out, b64_enc_byte(b0.bit_shl(4), url_safe))
        if pad {
            out = push(out, 61)
            out = push(out, 61)
        }
    } else if rem == 2 {
        let b0 = at_b(bytes, i)
        let b1 = at_b(bytes, i + 1)
        let pair = b0.bit_shl(8).bit_or(b1)
        out = push(out, b64_enc_byte(pair.bit_shr(10), url_safe))
        out = push(out, b64_enc_byte(pair.bit_shr(4), url_safe))
        out = push(out, b64_enc_byte(pair.bit_shl(2), url_safe))
        if pad {
            out = push(out, 61)
        }
    }
    from_utf8_bytes(out).unwrap_or('')
}

pub fn base64_encode(bytes: Vec<Byte>) -> String with {} {
    b64_encode_inner(bytes, false, true)
}

pub fn base64url_encode(bytes: Vec<Byte>) -> String with {} {
    b64_encode_inner(bytes, true, false)
}

fn b64_dec_sextet(b: int, url_safe: bool) -> int {
    if 65 <= b && b <= 90 {
        b - 65
    } else if 97 <= b && b <= 122 {
        b - 71
    } else if 48 <= b && b <= 57 {
        b + 4
    } else if !url_safe && b == 43 {
        62
    } else if !url_safe && b == 47 {
        63
    } else if url_safe && b == 45 {
        62
    } else if url_safe && b == 95 {
        63
    } else {
        -1
    }
}

fn b64_decode_inner(s: String, url_safe: bool, require_pad: bool) -> Result<Vec<Byte>, String> {
    let raw = to_utf8_bytes(s)
    let mut clean: Vec<Byte> = []
    let mut i = 0
    while i < len(raw) {
        let b = at_b(raw, i)
        if b != 32 && b != 9 && b != 10 && b != 13 {
            clean = push(clean, b.u8_mask())
        }
        i = i + 1
    }
    let total = len(clean)
    if total == 0 {
        let empty: Vec<Byte> = []
        return Ok(empty)
    }
    if require_pad && total % 4 != 0 {
        return Err('Base64文字列の長さが4の倍数ではありません')
    }
    let mut pad_count = 0
    if total >= 1 && at_b(clean, total - 1) == 61 {
        pad_count = 1
        if total >= 2 && at_b(clean, total - 2) == 61 {
            pad_count = 2
        }
    }
    if pad_count > 0 && total % 4 != 0 {
        return Err('不正なBase64パディングです')
    }
    let data_len = total - pad_count
    let rem = data_len % 4
    if rem == 1 {
        return Err('不正なBase64長です')
    }
    let mut out: Vec<Byte> = []
    let mut pos = 0
    while pos + 4 <= data_len {
        let v0 = b64_dec_sextet(at_b(clean, pos), url_safe)
        let v1 = b64_dec_sextet(at_b(clean, pos + 1), url_safe)
        let v2 = b64_dec_sextet(at_b(clean, pos + 2), url_safe)
        let v3 = b64_dec_sextet(at_b(clean, pos + 3), url_safe)
        if v0 < 0 || v1 < 0 || v2 < 0 || v3 < 0 {
            return Err('不正なBase64文字が含まれています')
        }
        let triple = v0.bit_shl(18).bit_or(v1.bit_shl(12)).bit_or(v2.bit_shl(6)).bit_or(v3)
        out = push(out, triple.bit_shr(16).u8_mask())
        out = push(out, triple.bit_shr(8).u8_mask())
        out = push(out, triple.u8_mask())
        pos = pos + 4
    }
    if rem == 2 {
        let v0 = b64_dec_sextet(at_b(clean, pos), url_safe)
        let v1 = b64_dec_sextet(at_b(clean, pos + 1), url_safe)
        if v0 < 0 || v1 < 0 {
            return Err('不正なBase64文字が含まれています')
        }
        out = push(out, v0.bit_shl(2).bit_or(v1.bit_shr(4)).u8_mask())
    } else if rem == 3 {
        let v0 = b64_dec_sextet(at_b(clean, pos), url_safe)
        let v1 = b64_dec_sextet(at_b(clean, pos + 1), url_safe)
        let v2 = b64_dec_sextet(at_b(clean, pos + 2), url_safe)
        if v0 < 0 || v1 < 0 || v2 < 0 {
            return Err('不正なBase64文字が含まれています')
        }
        let acc = v0.bit_shl(12).bit_or(v1.bit_shl(6)).bit_or(v2)
        out = push(out, acc.bit_shr(10).u8_mask())
        out = push(out, acc.bit_shr(2).u8_mask())
    }
    Ok(out)
}

pub fn base64_decode(s: String) -> Result<Vec<Byte>, String> with {} {
    b64_decode_inner(s, false, true)
}

pub fn base64url_decode(s: String) -> Result<Vec<Byte>, String> with {} {
    b64_decode_inner(s, true, false)
}

fn rotr32(x: int, n: int) -> int {
    let u = x.bit_and(0xffffffff)
    u.bit_shr(n).bit_or(u.bit_shl(32 - n)).bit_and(0xffffffff)
}

fn sha256_k() -> Vec<int> {
    [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
    ]
}

fn push_be32(out_in: Vec<Byte>, v: int) -> Vec<Byte> {
    let mut out = out_in
    out = push(out, v.bit_shr(24).u8_mask())
    out = push(out, v.bit_shr(16).u8_mask())
    out = push(out, v.bit_shr(8).u8_mask())
    out = push(out, v.u8_mask())
    out
}

fn push_be64(out_in: Vec<Byte>, v: int) -> Vec<Byte> {
    let mut out = out_in
    out = push(out, v.bit_shr(56).u8_mask())
    out = push(out, v.bit_shr(48).u8_mask())
    out = push(out, v.bit_shr(40).u8_mask())
    out = push(out, v.bit_shr(32).u8_mask())
    out = push(out, v.bit_shr(24).u8_mask())
    out = push(out, v.bit_shr(16).u8_mask())
    out = push(out, v.bit_shr(8).u8_mask())
    out = push(out, v.u8_mask())
    out
}

pub fn sha256(data: Vec<Byte>) -> Vec<Byte> with {} {
    let k_tab = sha256_k()
    let mut padded = data
    let orig_len = len(data)
    padded = push(padded, 128)
    while len(padded) % 64 != 56 {
        padded = push(padded, 0)
    }
    let bit_len = orig_len.bit_shl(3)
    padded = push_be64(padded, bit_len)

    let mut h0 = 0x6a09e667
    let mut h1 = 0xbb67ae85
    let mut h2 = 0x3c6ef372
    let mut h3 = 0xa54ff53a
    let mut h4 = 0x510e527f
    let mut h5 = 0x9b05688c
    let mut h6 = 0x1f83d9ab
    let mut h7 = 0x5be0cd19

    let total = len(padded)
    let mut off = 0
    while off < total {
        let mut w: Vec<int> = []
        let mut t = 0
        while t < 16 {
            let p = off + t * 4
            let word = at_b(padded, p).bit_shl(24)
                .bit_or(at_b(padded, p + 1).bit_shl(16))
                .bit_or(at_b(padded, p + 2).bit_shl(8))
                .bit_or(at_b(padded, p + 3))
            w = push(w, word)
            t = t + 1
        }
        while t < 64 {
            let w15 = at_i(w, t - 15)
            let w2 = at_i(w, t - 2)
            let s0 = rotr32(w15, 7).bit_xor(rotr32(w15, 18)).bit_xor(w15.bit_shr(3))
            let s1 = rotr32(w2, 17).bit_xor(rotr32(w2, 19)).bit_xor(w2.bit_shr(10))
            let next_w = (at_i(w, t - 16) + s0 + at_i(w, t - 7) + s1).bit_and(0xffffffff)
            w = push(w, next_w)
            t = t + 1
        }

        let mut a = h0
        let mut b = h1
        let mut c = h2
        let mut d = h3
        let mut e = h4
        let mut f = h5
        let mut g = h6
        let mut h = h7

        let mut r = 0
        while r < 64 {
            let s1 = rotr32(e, 6).bit_xor(rotr32(e, 11)).bit_xor(rotr32(e, 25))
            let ch = e.bit_and(f).bit_xor(e.bit_not().bit_and(0xffffffff).bit_and(g))
            let temp1 = (h + s1 + ch + at_i(k_tab, r) + at_i(w, r)).bit_and(0xffffffff)
            let s0 = rotr32(a, 2).bit_xor(rotr32(a, 13)).bit_xor(rotr32(a, 22))
            let maj = a.bit_and(b).bit_xor(a.bit_and(c)).bit_xor(b.bit_and(c))
            let temp2 = (s0 + maj).bit_and(0xffffffff)

            h = g
            g = f
            f = e
            e = (d + temp1).bit_and(0xffffffff)
            d = c
            c = b
            b = a
            a = (temp1 + temp2).bit_and(0xffffffff)
            r = r + 1
        }

        h0 = (h0 + a).bit_and(0xffffffff)
        h1 = (h1 + b).bit_and(0xffffffff)
        h2 = (h2 + c).bit_and(0xffffffff)
        h3 = (h3 + d).bit_and(0xffffffff)
        h4 = (h4 + e).bit_and(0xffffffff)
        h5 = (h5 + f).bit_and(0xffffffff)
        h6 = (h6 + g).bit_and(0xffffffff)
        h7 = (h7 + h).bit_and(0xffffffff)
        off = off + 64
    }

    let mut digest: Vec<Byte> = []
    digest = push_be32(digest, h0)
    digest = push_be32(digest, h1)
    digest = push_be32(digest, h2)
    digest = push_be32(digest, h3)
    digest = push_be32(digest, h4)
    digest = push_be32(digest, h5)
    digest = push_be32(digest, h6)
    digest = push_be32(digest, h7)
    digest
}

pub fn sha256_hex(text: String) -> String with {} {
    hex_encode(sha256(to_utf8_bytes(text)))
}

fn u64_hl(hi: int, lo: int) -> int {
    hi.bit_and(0xffffffff).bit_shl(32).bit_or(lo.bit_and(0xffffffff))
}

fn rotr64(x: int, n: int) -> int {
    x.bit_shr(n).bit_or(x.bit_shl(64 - n))
}

fn sha512_k() -> Vec<int> {
    [
        u64_hl(0x428a2f98, 0xd728ae22), u64_hl(0x71374491, 0x23ef65cd),
        u64_hl(0xb5c0fbcf, 0xec4d3b2f), u64_hl(0xe9b5dba5, 0x8189dbbc),
        u64_hl(0x3956c25b, 0xf348b538), u64_hl(0x59f111f1, 0xb605d019),
        u64_hl(0x923f82a4, 0xaf194f9b), u64_hl(0xab1c5ed5, 0xda6d8118),
        u64_hl(0xd807aa98, 0xa3030242), u64_hl(0x12835b01, 0x45706fbe),
        u64_hl(0x243185be, 0x4ee4b28c), u64_hl(0x550c7dc3, 0xd5ffb4e2),
        u64_hl(0x72be5d74, 0xf27b896f), u64_hl(0x80deb1fe, 0x3b1696b1),
        u64_hl(0x9bdc06a7, 0x25c71235), u64_hl(0xc19bf174, 0xcf692694),
        u64_hl(0xe49b69c1, 0x9ef14ad2), u64_hl(0xefbe4786, 0x384f25e3),
        u64_hl(0x0fc19dc6, 0x8b8cd5b5), u64_hl(0x240ca1cc, 0x77ac9c65),
        u64_hl(0x2de92c6f, 0x592b0275), u64_hl(0x4a7484aa, 0x6ea6e483),
        u64_hl(0x5cb0a9dc, 0xbd41fbd4), u64_hl(0x76f988da, 0x831153b5),
        u64_hl(0x983e5152, 0xee66dfab), u64_hl(0xa831c66d, 0x2db43210),
        u64_hl(0xb00327c8, 0x98fb213f), u64_hl(0xbf597fc7, 0xbeef0ee4),
        u64_hl(0xc6e00bf3, 0x3da88fc2), u64_hl(0xd5a79147, 0x930aa725),
        u64_hl(0x06ca6351, 0xe003826f), u64_hl(0x14292967, 0x0a0e6e70),
        u64_hl(0x27b70a85, 0x46d22ffc), u64_hl(0x2e1b2138, 0x5c26c926),
        u64_hl(0x4d2c6dfc, 0x5ac42aed), u64_hl(0x53380d13, 0x9d95b3df),
        u64_hl(0x650a7354, 0x8baf63de), u64_hl(0x766a0abb, 0x3c77b2a8),
        u64_hl(0x81c2c92e, 0x47edaee6), u64_hl(0x92722c85, 0x1482353b),
        u64_hl(0xa2bfe8a1, 0x4cf10364), u64_hl(0xa81a664b, 0xbc423001),
        u64_hl(0xc24b8b70, 0xd0f89791), u64_hl(0xc76c51a3, 0x0654be30),
        u64_hl(0xd192e819, 0xd6ef5218), u64_hl(0xd6990624, 0x5565a910),
        u64_hl(0xf40e3585, 0x5771202a), u64_hl(0x106aa070, 0x32bbd1b8),
        u64_hl(0x19a4c116, 0xb8d2d0c8), u64_hl(0x1e376c08, 0x5141ab53),
        u64_hl(0x2748774c, 0xdf8eeb99), u64_hl(0x34b0bcb5, 0xe19b48a8),
        u64_hl(0x391c0cb3, 0xc5c95a63), u64_hl(0x4ed8aa4a, 0xe3418acb),
        u64_hl(0x5b9cca4f, 0x7763e373), u64_hl(0x682e6ff3, 0xd6b2b8a3),
        u64_hl(0x748f82ee, 0x5defb2fc), u64_hl(0x78a5636f, 0x43172f60),
        u64_hl(0x84c87814, 0xa1f0ab72), u64_hl(0x8cc70208, 0x1a6439ec),
        u64_hl(0x90befffa, 0x23631e28), u64_hl(0xa4506ceb, 0xde82bde9),
        u64_hl(0xbef9a3f7, 0xb2c67915), u64_hl(0xc67178f2, 0xe372532b),
        u64_hl(0xca273ece, 0xea26619c), u64_hl(0xd186b8c7, 0x21c0c207),
        u64_hl(0xeada7dd6, 0xcde0eb1e), u64_hl(0xf57d4f7f, 0xee6ed178),
        u64_hl(0x06f067aa, 0x72176fba), u64_hl(0x0a637dc5, 0xa2c898a6),
        u64_hl(0x113f9804, 0xbef90dae), u64_hl(0x1b710b35, 0x131c471b),
        u64_hl(0x28db77f5, 0x23047d84), u64_hl(0x32caab7b, 0x40c72493),
        u64_hl(0x3c9ebe0a, 0x15c9bebc), u64_hl(0x431d67c4, 0x9c100d4c),
        u64_hl(0x4cc5d4be, 0xcb3e42b6), u64_hl(0x597f299c, 0xfc657e2a),
        u64_hl(0x5fcb6fab, 0x3ad6faec), u64_hl(0x6c44198c, 0x4a475817)
    ]
}

fn sha512_core(data: Vec<Byte>, is_384: bool) -> Vec<Byte> {
    let k_tab = sha512_k()
    let mut padded = data
    let orig_len = len(data)
    padded = push(padded, 128)
    while len(padded) % 128 != 112 {
        padded = push(padded, 0)
    }
    padded = push_be64(padded, orig_len.bit_shr(61))
    padded = push_be64(padded, orig_len.bit_shl(3))

    let mut h0 = if is_384 { u64_hl(0xcbbb9d5d, 0xc1059ed8) } else { u64_hl(0x6a09e667, 0xf3bcc908) }
    let mut h1 = if is_384 { u64_hl(0x629a292a, 0x367cd507) } else { u64_hl(0xbb67ae85, 0x84caa73b) }
    let mut h2 = if is_384 { u64_hl(0x9159015a, 0x3070dd17) } else { u64_hl(0x3c6ef372, 0xfe94f82b) }
    let mut h3 = if is_384 { u64_hl(0x152fecd8, 0xf70e5939) } else { u64_hl(0xa54ff53a, 0x5f1d36f1) }
    let mut h4 = if is_384 { u64_hl(0x67332667, 0xffc00b31) } else { u64_hl(0x510e527f, 0xade682d1) }
    let mut h5 = if is_384 { u64_hl(0x8eb44a87, 0x68581511) } else { u64_hl(0x9b05688c, 0x2b3e6c1f) }
    let mut h6 = if is_384 { u64_hl(0xdb0c2e0d, 0x64f98fa7) } else { u64_hl(0x1f83d9ab, 0xfb41bd6b) }
    let mut h7 = if is_384 { u64_hl(0x47b5481d, 0xbefa4fa4) } else { u64_hl(0x5be0cd19, 0x137e2179) }

    let total = len(padded)
    let mut off = 0
    while off < total {
        let mut w: Vec<int> = []
        let mut t = 0
        while t < 16 {
            let p = off + t * 8
            let hi = at_b(padded, p).bit_shl(24)
                .bit_or(at_b(padded, p + 1).bit_shl(16))
                .bit_or(at_b(padded, p + 2).bit_shl(8))
                .bit_or(at_b(padded, p + 3))
            let lo = at_b(padded, p + 4).bit_shl(24)
                .bit_or(at_b(padded, p + 5).bit_shl(16))
                .bit_or(at_b(padded, p + 6).bit_shl(8))
                .bit_or(at_b(padded, p + 7))
            w = push(w, u64_hl(hi, lo))
            t = t + 1
        }
        while t < 80 {
            let w15 = at_i(w, t - 15)
            let w2 = at_i(w, t - 2)
            let s0 = rotr64(w15, 1).bit_xor(rotr64(w15, 8)).bit_xor(w15.bit_shr(7))
            let s1 = rotr64(w2, 19).bit_xor(rotr64(w2, 61)).bit_xor(w2.bit_shr(6))
            let nw = at_i(w, t - 16).wrapping_add(s0).wrapping_add(at_i(w, t - 7)).wrapping_add(s1)
            w = push(w, nw)
            t = t + 1
        }

        let mut a = h0
        let mut b = h1
        let mut c = h2
        let mut d = h3
        let mut e = h4
        let mut f = h5
        let mut g = h6
        let mut h = h7

        let mut r = 0
        while r < 80 {
            let s1 = rotr64(e, 14).bit_xor(rotr64(e, 18)).bit_xor(rotr64(e, 41))
            let ch = e.bit_and(f).bit_xor(e.bit_not().bit_and(g))
            let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(at_i(k_tab, r)).wrapping_add(at_i(w, r))
            let s0 = rotr64(a, 28).bit_xor(rotr64(a, 34)).bit_xor(rotr64(a, 39))
            let maj = a.bit_and(b).bit_xor(a.bit_and(c)).bit_xor(b.bit_and(c))
            let temp2 = s0.wrapping_add(maj)

            h = g
            g = f
            f = e
            e = d.wrapping_add(temp1)
            d = c
            c = b
            b = a
            a = temp1.wrapping_add(temp2)
            r = r + 1
        }

        h0 = h0.wrapping_add(a)
        h1 = h1.wrapping_add(b)
        h2 = h2.wrapping_add(c)
        h3 = h3.wrapping_add(d)
        h4 = h4.wrapping_add(e)
        h5 = h5.wrapping_add(f)
        h6 = h6.wrapping_add(g)
        h7 = h7.wrapping_add(h)
        off = off + 128
    }

    let mut out: Vec<Byte> = []
    out = push_be64(out, h0)
    out = push_be64(out, h1)
    out = push_be64(out, h2)
    out = push_be64(out, h3)
    out = push_be64(out, h4)
    out = push_be64(out, h5)
    if !is_384 {
        out = push_be64(out, h6)
        out = push_be64(out, h7)
    }
    out
}

pub fn sha384(data: Vec<Byte>) -> Vec<Byte> with {} {
    sha512_core(data, true)
}

pub fn sha512(data: Vec<Byte>) -> Vec<Byte> with {} {
    sha512_core(data, false)
}

pub fn hmac_sha256(key: Vec<Byte>, data: Vec<Byte>) -> Vec<Byte> with {} {
    let norm_key = if len(key) > 64 { sha256(key) } else { key }
    let mut ipad: Vec<Byte> = []
    let mut opad: Vec<Byte> = []
    let mut i = 0
    while i < 64 {
        let kb = if i < len(norm_key) { at_b(norm_key, i) } else { 0 }
        ipad = push(ipad, kb.bit_xor(0x36).u8_mask())
        opad = push(opad, kb.bit_xor(0x5c).u8_mask())
        i = i + 1
    }
    let inner = sha256(concat_bytes(ipad, data))
    sha256(concat_bytes(opad, inner))
}

pub fn hmac_sha256_hex(key: String, message: String) -> String with {} {
    hex_encode(hmac_sha256(to_utf8_bytes(key), to_utf8_bytes(message)))
}

pub fn hkdf_sha256(
    ikm: Vec<Byte>,
    salt: Vec<Byte>,
    info: Vec<Byte>,
    out_len: int[n -> 0 <= n && n <= 8160],
) -> Vec<Byte> with {} {
    let actual_salt = if len(salt) == 0 {
        let mut z: Vec<Byte> = []
        let mut k = 0
        while k < 32 {
            z = push(z, 0)
            k = k + 1
        }
        z
    } else {
        salt
    }
    let prk = hmac_sha256(actual_salt, ikm)
    let mut okm: Vec<Byte> = []
    let mut prev: Vec<Byte> = []
    let mut counter = 1
    while len(okm) < out_len {
        let mut msg = concat_bytes(prev, info)
        msg = push(msg, counter.u8_mask())
        prev = hmac_sha256(prk, msg)
        let mut j = 0
        while j < len(prev) && len(okm) < out_len {
            okm = push(okm, at_b(prev, j).u8_mask())
            j = j + 1
        }
        counter = counter + 1
    }
    okm
}

pub fn constant_time_eq(a: Vec<Byte>, b: Vec<Byte>) -> bool with {} {
    let la = len(a)
    let lb = len(b)
    let n = if la > lb { la } else { lb }
    let mut diff = la.bit_xor(lb)
    let mut i = 0
    while i < n {
        let ba = if i < la { at_b(a, i) } else { 0 }
        let bb = if i < lb { at_b(b, i) } else { 0 }
        diff = diff.bit_or(ba.bit_xor(bb))
        i = i + 1
    }
    diff == 0
}

pub fn constant_time_eq_str(a: String, b: String) -> bool with {} {
    constant_time_eq(to_utf8_bytes(a), to_utf8_bytes(b))
}
"#;
