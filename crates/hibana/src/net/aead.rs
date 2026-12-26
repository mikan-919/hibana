//! TLS 1.3 AEAD レコード暗号（`ChaCha20-Poly1305` `0x1303` および `AES-128-GCM` `0x1301`）。
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::manual_div_ceil
)]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsCipherSuite {
    ChaCha20Poly1305Sha256,
    Aes128GcmSha256,
}

impl TlsCipherSuite {
    pub fn from_u16(id: u16) -> Option<Self> {
        match id {
            0x1303 => Some(Self::ChaCha20Poly1305Sha256),
            0x1301 => Some(Self::Aes128GcmSha256),
            _ => None,
        }
    }

    pub fn code(self) -> u16 {
        match self {
            Self::ChaCha20Poly1305Sha256 => 0x1303,
            Self::Aes128GcmSha256 => 0x1301,
        }
    }

    pub fn key_len(self) -> usize {
        match self {
            Self::ChaCha20Poly1305Sha256 => 32,
            Self::Aes128GcmSha256 => 16,
        }
    }
}

pub fn aead_seal(
    suite: TlsCipherSuite,
    key: &[u8],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Vec<u8> {
    match suite {
        TlsCipherSuite::ChaCha20Poly1305Sha256 => {
            chacha20_poly1305_seal(key.try_into().unwrap(), nonce, aad, plaintext)
        }
        TlsCipherSuite::Aes128GcmSha256 => {
            aes128_gcm_seal(key.try_into().unwrap(), nonce, aad, plaintext)
        }
    }
}

pub fn aead_open(
    suite: TlsCipherSuite,
    key: &[u8],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, String> {
    match suite {
        TlsCipherSuite::ChaCha20Poly1305Sha256 => {
            chacha20_poly1305_open(key.try_into().unwrap(), nonce, aad, ciphertext_and_tag)
        }
        TlsCipherSuite::Aes128GcmSha256 => {
            aes128_gcm_open(key.try_into().unwrap(), nonce, aad, ciphertext_and_tag)
        }
    }
}

fn ct_eq_16(a: &[u8; 16], b: &[u8; 16]) -> bool {
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// ChaCha20-Poly1305 (RFC 8439)
// ---------------------------------------------------------------------------

#[inline]
fn quarter_round(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut init = [0u32; 16];
    init[0] = 0x6170_7865;
    init[1] = 0x3320_646e;
    init[2] = 0x7962_2d32;
    init[3] = 0x6b20_6574;
    for i in 0..8 {
        init[4 + i] = u32::from_le_bytes(key[i * 4..(i + 1) * 4].try_into().unwrap());
    }
    init[12] = counter;
    for i in 0..3 {
        init[13 + i] = u32::from_le_bytes(nonce[i * 4..(i + 1) * 4].try_into().unwrap());
    }

    let mut w = init;
    for _ in 0..10 {
        quarter_round(&mut w, 0, 4, 8, 12);
        quarter_round(&mut w, 1, 5, 9, 13);
        quarter_round(&mut w, 2, 6, 10, 14);
        quarter_round(&mut w, 3, 7, 11, 15);
        quarter_round(&mut w, 0, 5, 10, 15);
        quarter_round(&mut w, 1, 6, 11, 12);
        quarter_round(&mut w, 2, 7, 8, 13);
        quarter_round(&mut w, 3, 4, 9, 14);
    }

    let mut out = [0u8; 64];
    for i in 0..16 {
        out[i * 4..(i + 1) * 4].copy_from_slice(&w[i].wrapping_add(init[i]).to_le_bytes());
    }
    out
}

fn chacha20_xor(key: &[u8; 32], start_counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    let mut ctr = start_counter;
    for chunk in data.chunks_mut(64) {
        let ks = chacha20_block(key, ctr, nonce);
        for (b, &k) in chunk.iter_mut().zip(ks.iter()) {
            *b ^= k;
        }
        ctr = ctr.wrapping_add(1);
    }
}

fn poly1305_mac(otk: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    let r_raw = u128::from_le_bytes(otk[0..16].try_into().unwrap())
        & 0x0fff_fffc_0fff_fffc_0fff_fffc_0fff_ffff;
    let s_raw = u128::from_le_bytes(otk[16..32].try_into().unwrap());

    // 基数 2^26 の 5 limb で mod (2^130 - 5) を厳密計算
    let mask26 = (1u64 << 26) - 1;
    let r0 = (r_raw as u64) & mask26;
    let r1 = ((r_raw >> 26) as u64) & mask26;
    let r2 = ((r_raw >> 52) as u64) & mask26;
    let r3 = ((r_raw >> 78) as u64) & mask26;
    let r4 = ((r_raw >> 104) as u64) & mask26;

    let s1 = r1 * 5;
    let s2 = r2 * 5;
    let s3 = r3 * 5;
    let s4 = r4 * 5;

    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (0u64, 0u64, 0u64, 0u64, 0u64);

    for chunk in msg.chunks(16) {
        let mut blk = [0u8; 17];
        blk[..chunk.len()].copy_from_slice(chunk);
        blk[chunk.len()] = 1;
        let lo = u128::from_le_bytes(blk[0..16].try_into().unwrap());
        let hi_bit = u64::from(blk[16]);

        h0 += (lo as u64) & mask26;
        h1 += ((lo >> 26) as u64) & mask26;
        h2 += ((lo >> 52) as u64) & mask26;
        h3 += ((lo >> 78) as u64) & mask26;
        h4 += (((lo >> 104) as u64) & ((1u64 << 24) - 1)) | (hi_bit << 24);

        let d0 = u128::from(h0) * u128::from(r0)
            + u128::from(h1) * u128::from(s4)
            + u128::from(h2) * u128::from(s3)
            + u128::from(h3) * u128::from(s2)
            + u128::from(h4) * u128::from(s1);
        let d1 = u128::from(h0) * u128::from(r1)
            + u128::from(h1) * u128::from(r0)
            + u128::from(h2) * u128::from(s4)
            + u128::from(h3) * u128::from(s3)
            + u128::from(h4) * u128::from(s2);
        let d2 = u128::from(h0) * u128::from(r2)
            + u128::from(h1) * u128::from(r1)
            + u128::from(h2) * u128::from(r0)
            + u128::from(h3) * u128::from(s4)
            + u128::from(h4) * u128::from(s3);
        let d3 = u128::from(h0) * u128::from(r3)
            + u128::from(h1) * u128::from(r2)
            + u128::from(h2) * u128::from(r1)
            + u128::from(h3) * u128::from(r0)
            + u128::from(h4) * u128::from(s4);
        let d4 = u128::from(h0) * u128::from(r4)
            + u128::from(h1) * u128::from(r3)
            + u128::from(h2) * u128::from(r2)
            + u128::from(h3) * u128::from(r1)
            + u128::from(h4) * u128::from(r0);

        let mut c = d0 >> 26;
        h0 = (d0 as u64) & mask26;
        let t1 = d1 + c;
        c = t1 >> 26;
        h1 = (t1 as u64) & mask26;
        let t2 = d2 + c;
        c = t2 >> 26;
        h2 = (t2 as u64) & mask26;
        let t3 = d3 + c;
        c = t3 >> 26;
        h3 = (t3 as u64) & mask26;
        let t4 = d4 + c;
        c = t4 >> 26;
        h4 = (t4 as u64) & mask26;
        h0 += (c as u64) * 5;
        c = u128::from(h0 >> 26);
        h0 &= mask26;
        h1 += c as u64;
    }

    let mut c = h1 >> 26;
    h1 &= mask26;
    h2 += c;
    c = h2 >> 26;
    h2 &= mask26;
    h3 += c;
    c = h3 >> 26;
    h3 &= mask26;
    h4 += c;
    c = h4 >> 26;
    h4 &= mask26;
    h0 += c * 5;
    c = h0 >> 26;
    h0 &= mask26;
    h1 += c;

    let mut g0 = h0.wrapping_add(5);
    c = g0 >> 26;
    g0 &= mask26;
    let mut g1 = h1.wrapping_add(c);
    c = g1 >> 26;
    g1 &= mask26;
    let mut g2 = h2.wrapping_add(c);
    c = g2 >> 26;
    g2 &= mask26;
    let mut g3 = h3.wrapping_add(c);
    c = g3 >> 26;
    g3 &= mask26;
    let mut g4 = h4.wrapping_add(c).wrapping_sub(1 << 26);

    let mask = (g4 >> 63).wrapping_sub(1);
    g0 &= mask;
    g1 &= mask;
    g2 &= mask;
    g3 &= mask;
    g4 &= mask;
    let inv = !mask;
    h0 = (h0 & inv) | g0;
    h1 = (h1 & inv) | g1;
    h2 = (h2 & inv) | g2;
    h3 = (h3 & inv) | g3;
    h4 = (h4 & inv) | g4;

    let f = u128::from(h0)
        | (u128::from(h1) << 26)
        | (u128::from(h2) << 52)
        | (u128::from(h3) << 78)
        | (u128::from(h4) << 104);
    f.wrapping_add(s_raw).to_le_bytes()
}

fn poly1305_aead_tag(otk: &[u8; 32], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let mut mac_input = Vec::with_capacity(aad.len() + ct.len() + 48);
    mac_input.extend_from_slice(aad);
    while !mac_input.len().is_multiple_of(16) {
        mac_input.push(0);
    }
    mac_input.extend_from_slice(ct);
    while !mac_input.len().is_multiple_of(16) {
        mac_input.push(0);
    }
    mac_input.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac_input.extend_from_slice(&(ct.len() as u64).to_le_bytes());
    poly1305_mac(otk, &mac_input)
}

fn chacha20_poly1305_seal(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Vec<u8> {
    let block0 = chacha20_block(key, 0, nonce);
    let otk: [u8; 32] = block0[..32].try_into().unwrap();
    let mut out = plaintext.to_vec();
    chacha20_xor(key, 1, nonce, &mut out);
    let tag = poly1305_aead_tag(&otk, aad, &out);
    out.extend_from_slice(&tag);
    out
}

fn chacha20_poly1305_open(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, String> {
    if ciphertext_and_tag.len() < 16 {
        return Err("TLS AEAD レコードが短すぎます".into());
    }
    let ct_len = ciphertext_and_tag.len() - 16;
    let ct = &ciphertext_and_tag[..ct_len];
    let got_tag: [u8; 16] = ciphertext_and_tag[ct_len..].try_into().unwrap();
    let block0 = chacha20_block(key, 0, nonce);
    let otk: [u8; 32] = block0[..32].try_into().unwrap();
    let want_tag = poly1305_aead_tag(&otk, aad, ct);
    if !ct_eq_16(&got_tag, &want_tag) {
        return Err("TLS ChaCha20-Poly1305 認証タグ検証に失敗しました".into());
    }
    let mut pt = ct.to_vec();
    chacha20_xor(key, 1, nonce, &mut pt);
    Ok(pt)
}

// ---------------------------------------------------------------------------
// AES-128-GCM (FIPS 197 + NIST SP 800-38D)
// ---------------------------------------------------------------------------

const AES_SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

fn aes128_expand_key(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut w = [0u8; 176];
    w[..16].copy_from_slice(key);
    for i in 4..44 {
        let mut temp: [u8; 4] = w[(i - 1) * 4..i * 4].try_into().unwrap();
        if i % 4 == 0 {
            temp = [
                AES_SBOX[temp[1] as usize] ^ RCON[i / 4 - 1],
                AES_SBOX[temp[2] as usize],
                AES_SBOX[temp[3] as usize],
                AES_SBOX[temp[0] as usize],
            ];
        }
        for j in 0..4 {
            w[i * 4 + j] = w[(i - 4) * 4 + j] ^ temp[j];
        }
    }
    let mut rks = [[0u8; 16]; 11];
    for (r, rk) in rks.iter_mut().enumerate() {
        rk.copy_from_slice(&w[r * 16..(r + 1) * 16]);
    }
    rks
}

#[inline]
fn xtime(x: u8) -> u8 {
    (x << 1) ^ if (x & 0x80) != 0 { 0x1b } else { 0 }
}

fn aes128_encrypt_block(rks: &[[u8; 16]; 11], input: &[u8; 16]) -> [u8; 16] {
    let mut s = *input;
    for i in 0..16 {
        s[i] ^= rks[0][i];
    }
    for round in 1..=10 {
        for b in &mut s {
            *b = AES_SBOX[*b as usize];
        }
        // ShiftRows
        s = [
            s[0], s[5], s[10], s[15], s[4], s[9], s[14], s[3], s[8], s[13], s[2], s[7], s[12],
            s[1], s[6], s[11],
        ];
        if round < 10 {
            for col in 0..4 {
                let c = col * 4;
                let (a0, a1, a2, a3) = (s[c], s[c + 1], s[c + 2], s[c + 3]);
                let t = a0 ^ a1 ^ a2 ^ a3;
                s[c] ^= t ^ xtime(a0 ^ a1);
                s[c + 1] ^= t ^ xtime(a1 ^ a2);
                s[c + 2] ^= t ^ xtime(a2 ^ a3);
                s[c + 3] ^= t ^ xtime(a3 ^ a0);
            }
        }
        for i in 0..16 {
            s[i] ^= rks[round][i];
        }
    }
    s
}

fn ghash_mul(x: u128, y: u128) -> u128 {
    let mut z = 0u128;
    let mut v = y;
    for i in 0..128 {
        let bit = (x >> (127 - i)) & 1;
        let mask = 0u128.wrapping_sub(bit);
        z ^= v & mask;
        let lsb = v & 1;
        v >>= 1;
        v ^= (0xe100_0000_0000_0000_0000_0000_0000_0000u128) & 0u128.wrapping_sub(lsb);
    }
    z
}

fn ghash(h: u128, aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let mut acc = 0u128;
    for chunk in aad.chunks(16) {
        let mut blk = [0u8; 16];
        blk[..chunk.len()].copy_from_slice(chunk);
        acc = ghash_mul(acc ^ u128::from_be_bytes(blk), h);
    }
    for chunk in ct.chunks(16) {
        let mut blk = [0u8; 16];
        blk[..chunk.len()].copy_from_slice(chunk);
        acc = ghash_mul(acc ^ u128::from_be_bytes(blk), h);
    }
    let mut len_blk = [0u8; 16];
    len_blk[0..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
    len_blk[8..16].copy_from_slice(&((ct.len() as u64) * 8).to_be_bytes());
    acc = ghash_mul(acc ^ u128::from_be_bytes(len_blk), h);
    acc.to_be_bytes()
}

fn aes128_gctr(rks: &[[u8; 16]; 11], nonce: &[u8; 12], start_ctr: u32, data: &mut [u8]) {
    let mut ctr = start_ctr;
    for chunk in data.chunks_mut(16) {
        let mut cb = [0u8; 16];
        cb[..12].copy_from_slice(nonce);
        cb[12..16].copy_from_slice(&ctr.to_be_bytes());
        let ks = aes128_encrypt_block(rks, &cb);
        for (b, &k) in chunk.iter_mut().zip(ks.iter()) {
            *b ^= k;
        }
        ctr = ctr.wrapping_add(1);
    }
}

fn aes128_gcm_seal(key: &[u8; 16], nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let rks = aes128_expand_key(key);
    let h = u128::from_be_bytes(aes128_encrypt_block(&rks, &[0u8; 16]));
    let mut out = plaintext.to_vec();
    aes128_gctr(&rks, nonce, 2, &mut out);
    let mut tag = ghash(h, aad, &out);
    aes128_gctr(&rks, nonce, 1, &mut tag);
    out.extend_from_slice(&tag);
    out
}

fn aes128_gcm_open(
    key: &[u8; 16],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, String> {
    if ciphertext_and_tag.len() < 16 {
        return Err("TLS AEAD レコードが短すぎます".into());
    }
    let ct_len = ciphertext_and_tag.len() - 16;
    let ct = &ciphertext_and_tag[..ct_len];
    let got_tag: [u8; 16] = ciphertext_and_tag[ct_len..].try_into().unwrap();
    let rks = aes128_expand_key(key);
    let h = u128::from_be_bytes(aes128_encrypt_block(&rks, &[0u8; 16]));
    let mut want_tag = ghash(h, aad, ct);
    aes128_gctr(&rks, nonce, 1, &mut want_tag);
    if !ct_eq_16(&got_tag, &want_tag) {
        return Err("TLS AES-128-GCM 認証タグ検証に失敗しました".into());
    }
    let mut pt = ct.to_vec();
    aes128_gctr(&rks, nonce, 2, &mut pt);
    Ok(pt)
}
