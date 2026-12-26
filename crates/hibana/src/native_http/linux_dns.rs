//! Linux 静的 ELF64 用内蔵ランタイム Part 1: バイト補助・IP リテラル解析・`/etc/hosts`・DNS (UDP A/AAAA) リゾルバ。

pub const LINUX_RT_DNS: &str = r#"
use std -> {
    Option, Result, Pair, trim, index_of, str_contains, parse_int, to_utf8_bytes, from_utf8_bytes, unwrap_or,
    bit_and, bit_or, bit_xor, bit_not, bit_shl, bit_shr, bit_sar, wrapping_add, wrapping_sub, wrapping_mul, u8_mask
}
use std::crypto -> { hex_decode, base64_decode, sha256, sha384, sha512, hmac_sha256, constant_time_eq }
use std::url -> {
    Url, ascii_lower, effective_port, host_header_value, origin, request_target, format, resolve
}
use std::http -> { Byte, StatusCode, Header, Request, Response, method_name }

fn u64_hl(hi32: int, lo32: int) -> int {
    hi32.bit_and(0xffffffff).bit_shl(32).bit_or(lo32.bit_and(0xffffffff))
}

fn u32_mask(x: int) -> int {
    x.bit_and(0xffffffff)
}

fn rotr32(x: int, n: int) -> int {
    let v = u32_mask(x)
    u32_mask(v.bit_shr(n).bit_or(v.bit_shl(32 - n)))
}

fn rotl32(x: int, n: int) -> int {
    let v = u32_mask(x)
    u32_mask(v.bit_shl(n).bit_or(v.bit_shr(32 - n)))
}

fn vec_u8_1(b0: int) -> Vec<Byte> {
    let p = __buf_u8_new(1)
    __buf_u8_set(p, 0, b0)
    __buf_u8_to_vec(p, 1)
}

fn vec_u8_2(b0: int, b1: int) -> Vec<Byte> {
    let p = __buf_u8_new(2)
    __buf_u8_set(p, 0, b0)
    __buf_u8_set(p, 1, b1)
    __buf_u8_to_vec(p, 2)
}

fn vec_u8_3(b0: int, b1: int, b2: int) -> Vec<Byte> {
    let p = __buf_u8_new(3)
    __buf_u8_set(p, 0, b0)
    __buf_u8_set(p, 1, b1)
    __buf_u8_set(p, 2, b2)
    __buf_u8_to_vec(p, 3)
}

fn vec_u8_4(b0: int, b1: int, b2: int, b3: int) -> Vec<Byte> {
    let p = __buf_u8_new(4)
    __buf_u8_set(p, 0, b0)
    __buf_u8_set(p, 1, b1)
    __buf_u8_set(p, 2, b2)
    __buf_u8_set(p, 3, b3)
    __buf_u8_to_vec(p, 4)
}

fn vec_u8_zeros(n: int) -> Vec<Byte> {
    let p = __buf_u8_new(n)
    let mut i = 0
    while i < n {
        __buf_u8_set(p, i, 0)
        i = i + 1
    }
    __buf_u8_to_vec(p, n)
}

fn vec_u8_fill(n: int, val: int) -> Vec<Byte> {
    let p = __buf_u8_new(n)
    let mut i = 0
    while i < n {
        __buf_u8_set(p, i, val)
        i = i + 1
    }
    __buf_u8_to_vec(p, n)
}

fn bytes_eq(a: Vec<Byte>, b: Vec<Byte>) -> bool {
    if len(a) != len(b) {
        return false
    }
    let mut i = 0
    while i < len(a) {
        if __vec_u8_at(a, i) != __vec_u8_at(b, i) {
            return false
        }
        i = i + 1
    }
    true
}

fn bytes_contains(hay: Vec<Byte>, needle: Vec<Byte>) -> bool {
    let hn = len(hay)
    let nn = len(needle)
    if nn == 0 {
        return true
    }
    if nn > hn {
        return false
    }
    let first_b = __vec_u8_at(needle, 0)
    let last_start = hn - nn
    let mut i = 0
    while i <= last_start {
        if __vec_u8_at(hay, i) == first_b {
            let mut j = 1
            let mut ok = true
            while j < nn {
                if __vec_u8_at(hay, i + j) != __vec_u8_at(needle, j) {
                    ok = false
                    break
                }
                j = j + 1
            }
            if ok {
                return true
            }
        }
        i = i + 1
    }
    false
}

fn read_u16_be(bs: Vec<Byte>, off: int) -> int {
    __vec_u8_at(bs, off).bit_shl(8).bit_or(__vec_u8_at(bs, off + 1))
}

fn read_u24_be(bs: Vec<Byte>, off: int) -> int {
    __vec_u8_at(bs, off).bit_shl(16)
        .bit_or(__vec_u8_at(bs, off + 1).bit_shl(8))
        .bit_or(__vec_u8_at(bs, off + 2))
}

fn read_u32_le_buf(bs: Vec<Byte>, off: int) -> int {
    __vec_u8_at(bs, off)
        .bit_or(__vec_u8_at(bs, off + 1).bit_shl(8))
        .bit_or(__vec_u8_at(bs, off + 2).bit_shl(16))
        .bit_or(__vec_u8_at(bs, off + 3).bit_shl(24))
}

fn parse_ipv4_literal(s: String) -> Option<Vec<Byte>> {
    let parts = split(s, '.')
    if len(parts) != 4 {
        return None
    }
    let out = __buf_u8_new(4)
    let mut i = 0
    while 0 <= i && i < 4 {
        let seg = parts[i]
        if len(seg) == 0 || (len(seg) > 1 && slice(seg, 0, 1) == '0') {
            return None
        }
        let mut j = 0
        while j < len(seg) {
            let c = __vec_u8_at(to_utf8_bytes(seg), j)
            if c < 48 || c > 57 {
                return None
            }
            j = j + 1
        }
        match parse_int(seg) {
            Ok(v) -> {
                if v < 0 || v > 255 {
                    return None
                }
                __buf_u8_set(out, i, v)
            },
            Err(_) -> return None,
        }
        i = i + 1
    }
    Some(__buf_u8_to_vec(out, 4))
}

fn parse_hex16_group(s: String) -> int {
    let bs = to_utf8_bytes(s)
    if len(bs) == 0 || len(bs) > 4 {
        return -1
    }
    let mut acc = 0
    let mut i = 0
    while i < len(bs) {
        let c = __vec_u8_at(bs, i)
        let d = if 48 <= c && c <= 57 {
            c - 48
        } else if 97 <= c && c <= 102 {
            c - 87
        } else if 65 <= c && c <= 70 {
            c - 55
        } else {
            return -1
        }
        acc = acc.bit_shl(4).bit_or(d)
        i = i + 1
    }
    acc
}

fn parse_ipv6_groups(part: String) -> Option<Vec<int>> {
    if len(part) == 0 {
        let empty: Vec<int> = []
        return Some(empty)
    }
    let segs = split(part, ':')
    let mut out: Vec<int> = []
    let mut i = 0
    while 0 <= i && i < len(segs) {
        let g = parse_hex16_group(segs[i])
        if g < 0 {
            return None
        }
        out = push(out, g)
        i = i + 1
    }
    Some(out)
}

fn parse_ipv6_literal(raw: String) -> Option<Vec<Byte>> {
    let mut s = raw
    if len(s) >= 2 && slice(s, 0, 1) == '[' && slice(s, len(s) - 1, len(s)) == ']' {
        s = slice(s, 1, len(s) - 1)
    }
    if !str_contains(s, ':') {
        return None
    }
    let mut groups: Vec<int> = []
    match index_of(s, '::') {
        Some(dc) -> {
            let left_s = slice(s, 0, dc)
            let right_s = slice(s, dc + 2, len(s))
            if str_contains(right_s, '::') {
                return None
            }
            let lg = match parse_ipv6_groups(left_s) {
                Some(xs) -> xs,
                None -> return None,
            }
            let rg = match parse_ipv6_groups(right_s) {
                Some(xs) -> xs,
                None -> return None,
            }
            if len(lg) + len(rg) >= 8 {
                return None
            }
            let mut i = 0
            while 0 <= i && i < len(lg) {
                groups = push(groups, lg[i])
                i = i + 1
            }
            let zeros_n = 8 - len(lg) - len(rg)
            let mut z = 0
            while z < zeros_n {
                groups = push(groups, 0)
                z = z + 1
            }
            let mut k = 0
            while 0 <= k && k < len(rg) {
                groups = push(groups, rg[k])
                k = k + 1
            }
        },
        None -> {
            match parse_ipv6_groups(s) {
                Some(xs) -> {
                    if len(xs) != 8 {
                        return None
                    }
                    groups = xs
                },
                None -> return None,
            }
        },
    }
    if len(groups) < 8 {
        return None
    }
    let out = __buf_u8_new(16)
    let mut idx = 0
    while 0 <= idx && idx < 8 {
        let g = groups[idx]
        __buf_u8_set(out, idx * 2, g.bit_shr(8).bit_and(0xff))
        __buf_u8_set(out, idx * 2 + 1, g.bit_and(0xff))
        idx = idx + 1
    }
    Some(__buf_u8_to_vec(out, 16))
}

fn parse_ip_literal(host: String) -> Option<Vec<Byte>> {
    match parse_ipv4_literal(host) {
        Some(v4) -> Some(v4),
        None -> parse_ipv6_literal(host),
    }
}

fn split_ws_tokens(line: String) -> Vec<String> {
    let bs = to_utf8_bytes(line)
    let n = len(bs)
    let mut out: Vec<String> = []
    let mut i = 0
    while i < n {
        while i < n && __vec_u8_at(bs, i) <= 32 {
            i = i + 1
        }
        let st = i
        while i < n && __vec_u8_at(bs, i) > 32 {
            i = i + 1
        }
        if i > st {
            out = push(out, from_utf8_bytes(__vec_u8_slice(bs, st, i)).unwrap_or(''))
        }
    }
    out
}

fn lookup_etc_hosts(host_low: String) -> Vec<Vec<Byte>> {
    let mut out: Vec<Vec<Byte>> = []
    let raw = match __linux_read_file_opt('/etc/hosts') {
        Some(bs) -> from_utf8_bytes(bs).unwrap_or(''),
        None -> return out,
    }
    let lines = split(raw, '\n')
    let mut i = 0
    while 0 <= i && i < len(lines) {
        let mut line = lines[i]
        match index_of(line, '#') {
            Some(ci) -> { line = slice(line, 0, ci) },
            None -> {},
        }
        let toks = split_ws_tokens(line)
        if len(toks) >= 2 {
            let mut matched = false
            let mut j = 1
            while 0 <= j && j < len(toks) {
                if ascii_lower(toks[j]) == host_low {
                    matched = true
                    break
                }
                j = j + 1
            }
            if matched {
                match parse_ip_literal(toks[0]) {
                    Some(ip) -> { out = push(out, ip) },
                    None -> {},
                }
            }
        }
        i = i + 1
    }
    out
}

fn ipv4_to_u32_be(ip: Vec<Byte>) -> int {
    __vec_u8_at(ip, 0).bit_shl(24)
        .bit_or(__vec_u8_at(ip, 1).bit_shl(16))
        .bit_or(__vec_u8_at(ip, 2).bit_shl(8))
        .bit_or(__vec_u8_at(ip, 3))
}

fn load_nameservers_v4() -> Vec<int> {
    let mut servers: Vec<int> = []
    match __linux_read_file_opt('/etc/resolv.conf') {
        Some(bs) -> {
            let text = from_utf8_bytes(bs).unwrap_or('')
            let lines = split(text, '\n')
            let mut i = 0
            while 0 <= i && i < len(lines) {
                let mut line = lines[i]
                match index_of(line, '#') {
                    Some(ci) -> { line = slice(line, 0, ci) },
                    None -> {},
                }
                let toks = split_ws_tokens(line)
                if len(toks) >= 2 && toks[0] == 'nameserver' {
                    match parse_ipv4_literal(toks[1]) {
                        Some(v4) -> { servers = push(servers, ipv4_to_u32_be(v4)) },
                        None -> {},
                    }
                }
                i = i + 1
            }
        },
        None -> {},
    }
    if len(servers) == 0 {
        servers = push(servers, 0x01010101)
        servers = push(servers, 0x08080808)
    }
    servers
}

fn build_dns_query_pkt(txid: int, host: String, qtype: int) -> Result<Vec<Byte>, String> {
    let labels = split(host, '.')
    let buf = __buf_u8_new(512)
    __buf_u8_set(buf, 0, txid.bit_shr(8).bit_and(0xff))
    __buf_u8_set(buf, 1, txid.bit_and(0xff))
    __buf_u8_set(buf, 2, 0x01)
    __buf_u8_set(buf, 3, 0x00)
    __buf_u8_set(buf, 4, 0x00)
    __buf_u8_set(buf, 5, 0x01)
    let mut z = 6
    while z < 12 {
        __buf_u8_set(buf, z, 0)
        z = z + 1
    }
    let mut pos = 12
    let mut i = 0
    while 0 <= i && i < len(labels) {
        let lb = to_utf8_bytes(labels[i])
        let ll = len(lb)
        if ll > 0 {
            if ll > 63 || pos + 1 + ll + 6 >= 512 {
                return Err('DNS ホスト名が長すぎます')
            }
            __buf_u8_set(buf, pos, ll)
            pos = pos + 1
            let mut k = 0
            while k < ll {
                __buf_u8_set(buf, pos + k, __vec_u8_at(lb, k))
                k = k + 1
            }
            pos = pos + ll
        }
        i = i + 1
    }
    __buf_u8_set(buf, pos, 0)
    __buf_u8_set(buf, pos + 1, qtype.bit_shr(8).bit_and(0xff))
    __buf_u8_set(buf, pos + 2, qtype.bit_and(0xff))
    __buf_u8_set(buf, pos + 3, 0)
    __buf_u8_set(buf, pos + 4, 1)
    Ok(__buf_u8_to_vec(buf, pos + 5))
}

fn skip_dns_name(pkt: Vec<Byte>, start: int) -> int {
    let n = len(pkt)
    let mut p = start
    let mut guard = 0
    while p < n && guard < 128 {
        let b = __vec_u8_at(pkt, p)
        if b == 0 {
            return p + 1
        }
        if b.bit_and(0xc0) == 0xc0 {
            if p + 1 >= n {
                return -1
            }
            return p + 2
        }
        p = p + 1 + b
        guard = guard + 1
    }
    -1
}

fn parse_dns_answers(pkt: Vec<Byte>, txid: int, want_qtype: int) -> Vec<Vec<Byte>> {
    let mut out: Vec<Vec<Byte>> = []
    let n = len(pkt)
    if n < 12 || read_u16_be(pkt, 0) != txid {
        return out
    }
    let flags = read_u16_be(pkt, 2)
    if flags.bit_and(0x8000) == 0 || flags.bit_and(0x000f) != 0 {
        return out
    }
    let qdcount = read_u16_be(pkt, 4)
    let ancount = read_u16_be(pkt, 6)
    let mut p = 12
    let mut qi = 0
    while qi < qdcount {
        p = skip_dns_name(pkt, p)
        if p < 0 || p + 4 > n {
            return out
        }
        p = p + 4
        qi = qi + 1
    }
    let mut ai = 0
    while ai < ancount {
        p = skip_dns_name(pkt, p)
        if p < 0 || p + 10 > n {
            return out
        }
        let rtype = read_u16_be(pkt, p)
        let rclass = read_u16_be(pkt, p + 2)
        let rdlen = read_u16_be(pkt, p + 8)
        p = p + 10
        if p + rdlen > n {
            return out
        }
        if rclass == 1 && rtype == want_qtype {
            if (want_qtype == 1 && rdlen == 4) || (want_qtype == 28 && rdlen == 16) {
                out = push(out, __vec_u8_slice(pkt, p, p + rdlen))
            }
        }
        p = p + rdlen
        ai = ai + 1
    }
    out
}

fn resolve_host_ips(host: String, timeout_ms: int) -> Result<Vec<Vec<Byte>>, String> {
    let mut clean = trim(host)
    if len(clean) >= 2 && slice(clean, 0, 1) == '[' && slice(clean, len(clean) - 1, len(clean)) == ']' {
        clean = slice(clean, 1, len(clean) - 1)
    }
    match parse_ip_literal(clean) {
        Some(ip) -> return Ok([ip]),
        None -> {},
    }
    let mut low = ascii_lower(clean)
    if len(low) > 1 && slice(low, len(low) - 1, len(low)) == '.' {
        low = slice(low, 0, len(low) - 1)
    }
    if low == 'localhost' {
        return Ok([vec_u8_4(127, 0, 0, 1)])
    }
    let hosts_hits = lookup_etc_hosts(low)
    if len(hosts_hits) > 0 {
        return Ok(hosts_hits)
    }
    let ns_list = load_nameservers_v4()
    let rnd = __linux_getrandom(4)
    let tx_a = read_u16_be(rnd, 0)
    let tx_aaaa = read_u16_be(rnd, 2)
    let q_a = build_dns_query_pkt(tx_a, low, 1)?
    let q_aaaa = build_dns_query_pkt(tx_aaaa, low, 28)?
    let dns_tmo = if timeout_ms > 0 && timeout_ms < 4000 { timeout_ms } else { 4000 }
    let mut addrs: Vec<Vec<Byte>> = []
    let mut si = 0
    while 0 <= si && si < len(ns_list) && len(addrs) == 0 {
        let ns = ns_list[si]
        match __linux_udp_exchange(ns, 53, q_a, dns_tmo) {
            Ok(resp) -> {
                let v4s = parse_dns_answers(resp, tx_a, 1)
                let mut k = 0
                while 0 <= k && k < len(v4s) {
                    addrs = push(addrs, v4s[k])
                    k = k + 1
                }
            },
            Err(_) -> {},
        }
        if len(addrs) == 0 {
            match __linux_udp_exchange(ns, 53, q_aaaa, dns_tmo) {
                Ok(resp6) -> {
                    let v6s = parse_dns_answers(resp6, tx_aaaa, 28)
                    let mut k = 0
                    while 0 <= k && k < len(v6s) {
                        addrs = push(addrs, v6s[k])
                        k = k + 1
                    }
                },
                Err(_) -> {},
            }
        }
        si = si + 1
    }
    if len(addrs) == 0 {
        return Err(`DNS 名前解決に失敗しました: {host}`)
    }
    Ok(addrs)
}
"#;
