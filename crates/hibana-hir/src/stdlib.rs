//! 埋め込み標準ライブラリ（`std`・`std::math`・`std::build`・`std::fs`・`std::env` モジュール）。

pub const STD_BUILD_SOURCE: &str = r#"
use std -> { Pair }

pub type Byte = int[x -> 0 <= x && x <= 255]

pub capability Build {
    fn compile(path: String, target: String) -> Vec<Byte> with {}
    fn compile_wasm(path: String, exports: Vec<String>) -> Pair<Vec<Byte>, String> with {}
    fn write_executable(path: String, bytes: Vec<int>) with {}
}
"#;

pub const STD_FS_SOURCE: &str = r#"
use std -> { Result }

pub capability Fs {
    fn write_bytes(path: String, bytes: Vec<int>) -> Result<unit, String> with {}
    fn read_bytes(path: String) -> Result<Vec<int[b -> 0 <= b && b <= 255]>, String> with {}
    fn read_text(path: String) -> Result<String, String> with {}
    fn write_text(path: String, text: String) -> Result<unit, String> with {}
    fn exists(path: String) -> bool with {}
}
"#;

pub const STD_ENV_SOURCE: &str = r#"
use std -> { Option }

pub capability Env {
    fn args() -> Vec<String> with {}
    fn var(name: String) -> Option<String> with {}
    fn exit(code: int) -> never with {}
}
"#;

pub const STD_MATH_SOURCE: &str = r#"
pub fn abs_float(x: float) -> float with {} {
    __math_abs_float(x)
}

pub fn sqrt(x: float) -> float with {} {
    __math_sqrt(x)
}

pub fn floor(x: float) -> int with {} {
    __math_floor(x)
}

pub fn ceil(x: float) -> int with {} {
    __math_ceil(x)
}

pub fn round(x: float) -> int with {} {
    __math_round(x)
}
"#;

pub const STD_SOURCE: &str = r#"
pub enum Option<A> {
    None,
    Some(value: A),
}

pub enum Result<A, E> {
    Ok(value: A),
    Err(error: E),
}

pub struct Pair<A, B> {
    first: A,
    second: B,
}

pub fn Pair::new<A, B>(first: A, second: B) -> Pair<A, B> with {} {
    Pair { first: first, second: second }
}

pub trait Eq {
    fn eq(self, other: Self) -> bool with {}
}

pub trait Ord: Eq {
    fn lt(self, other: Self) -> bool with {}
}

pub trait Display {
    fn to_string(self) -> String with {}
}

impl Eq for int {
    fn eq(self, other: int) -> bool { self == other }
}

impl Ord for int {
    fn lt(self, other: int) -> bool { self < other }
}

impl Display for int {
    fn to_string(self) -> String { self.to_string() }
}

impl Eq for float {
    fn eq(self, other: float) -> bool { self == other }
}

impl Ord for float {
    fn lt(self, other: float) -> bool { self < other }
}

impl Display for float {
    fn to_string(self) -> String { self.to_string() }
}

impl Eq for String {
    fn eq(self, other: String) -> bool { self == other }
}

impl Ord for String {
    fn lt(self, other: String) -> bool { self < other }
}

impl Display for String {
    fn to_string(self) -> String { self }
}

impl Eq for bool {
    fn eq(self, other: bool) -> bool { self == other }
}

impl Ord for bool {
    fn lt(self, other: bool) -> bool { !self && other }
}

impl Display for bool {
    fn to_string(self) -> String { self.to_string() }
}

impl<A: Eq> Eq for Vec<A> {
    fn eq(self, other: Vec<A>) -> bool {
        if len(self) != len(other) {
            return false
        }
        let mut i: int[k -> k >= 0] = 0
        while i < len(self) {
            if i < len(other) {
                if !self[i].eq(other[i]) {
                    return false
                }
            }
            i = i + 1
        }
        true
    }
}

impl<A: Display> Display for Vec<A> {
    fn to_string(self) -> String {
        let mut out = '['
        let mut i: int[k -> k >= 0] = 0
        while i < len(self) {
            if i > 0 {
                out = out + ', '
            }
            out = out + self[i].to_string()
            i = i + 1
        }
        out + ']'
    }
}

impl<A: Eq> Eq for Option<A> {
    fn eq(self, other: Option<A>) -> bool {
        match self {
            None -> match other {
                None -> true,
                Some(_) -> false,
            },
            Some(x) -> match other {
                None -> false,
                Some(y) -> x.eq(y),
            },
        }
    }
}

impl<A: Display> Display for Option<A> {
    fn to_string(self) -> String {
        match self {
            None -> 'None',
            Some(x) -> 'Some(' + x.to_string() + ')',
        }
    }
}

impl<A: Eq, E: Eq> Eq for Result<A, E> {
    fn eq(self, other: Result<A, E>) -> bool {
        match self {
            Ok(a) -> match other {
                Ok(b) -> a.eq(b),
                Err(_) -> false,
            },
            Err(e1) -> match other {
                Ok(_) -> false,
                Err(e2) -> e1.eq(e2),
            },
        }
    }
}

impl<A: Display, E: Display> Display for Result<A, E> {
    fn to_string(self) -> String {
        match self {
            Ok(a) -> 'Ok(' + a.to_string() + ')',
            Err(e) -> 'Err(' + e.to_string() + ')',
        }
    }
}

impl<A: Eq> Eq for Ref<A> {
    fn eq(self, other: Ref<A>) -> bool {
        self == other
    }
}

pub fn Ref::update<A, R: Capability>(cell: Ref<A>, f: (A) -> A with R) with R {
    let next = f(__ref_get(cell))
    __ref_set(cell, next)
}

pub fn to_float(n: int) -> float with {} {
    __int_to_float(n)
}

pub fn parse_int(s: String) -> Result<int, String> with {} {
    __parse_int(s)
}

pub fn parse_float(s: String) -> Result<float, String> with {} {
    __parse_float(s)
}

pub fn abs(n: int) -> int[r -> r >= 0] with {} {
    if n < 0 {
        if n == -9223372036854775807 - 1 {
            panic('オーバーフロー')
        } else {
            -n
        }
    } else {
        n
    }
}

pub fn char_from_code(cp: int) -> Result<String, String> with {} {
    __char_from_code(cp)
}

pub fn ends_with(s: String, suffix: String) -> bool with {} {
    __str_ends_with(s, suffix)
}

pub fn str_contains(s: String, needle: String) -> bool with {} {
    __str_contains(s, needle)
}

pub fn index_of(s: String, needle: String) -> Option<int[i -> i >= 0]> with {} {
    __str_index_of(s, needle)
}

pub fn replace(s: String, from: String, to: String) -> String with {} {
    if len(from) == 0 {
        let cs = chars(s)
        let mut out = to
        for c in cs {
            out = out + c + to
        }
        return out
    }
    let parts = split(s, from)
    join_str(parts, to)
}

pub fn join_str(xs: Vec<String>, sep: String) -> String with {} {
    let mut out = ''
    let mut i: int[k -> k >= 0] = 0
    while i < len(xs) {
        if i > 0 {
            out = out + sep
        }
        out = out + xs[i]
        i = i + 1
    }
    out
}

pub fn to_utf8_bytes(s: String) -> Vec<int[b -> 0 <= b && b <= 255]> with {} {
    __to_utf8_bytes(s)
}

pub fn from_utf8_bytes(bytes: Vec<int>) -> Result<String, String> with {} {
    __from_utf8_bytes(bytes)
}

pub fn Option::is_some<A>(o: Option<A>) -> bool[b -> b == o.is('Some')] with {} {
    match o {
        Some(_) -> true,
        None -> false,
    }
}

pub fn Option::is_none<A>(o: Option<A>) -> bool[b -> b == o.is('None')] with {} {
    match o {
        Some(_) -> false,
        None -> true,
    }
}

pub fn Option::unwrap<A>(o: Option<A>) -> A with {} {
    match o {
        Some(x) -> x,
        None -> panic('None を unwrap した'),
    }
}

pub fn Option::unwrap_or<A>(o: Option<A>, default_val: A) -> A with {} {
    match o {
        Some(x) -> x,
        None -> default_val,
    }
}

pub fn Result::is_ok<A, E>(r: Result<A, E>) -> bool[b -> b == r.is('Ok')] with {} {
    match r {
        Ok(_) -> true,
        Err(_) -> false,
    }
}

pub fn Result::is_err<A, E>(r: Result<A, E>) -> bool[b -> b == r.is('Err')] with {} {
    match r {
        Ok(_) -> false,
        Err(_) -> true,
    }
}

pub fn Result::unwrap<A, E: Display>(r: Result<A, E>) -> A with {} {
    match r {
        Ok(x) -> x,
        Err(e) -> panic('Err を unwrap した: ' + e.to_string()),
    }
}

pub fn Result::unwrap_or<A, E>(r: Result<A, E>, default_val: A) -> A with {} {
    match r {
        Ok(x) -> x,
        Err(_) -> default_val,
    }
}

pub fn unwrap_or<A>(o: Option<A>, d: A) -> A with {} {
    match o {
        Some(x) -> x,
        None -> d,
    }
}

pub fn max<A: Ord>(a: A, b: A) -> A with {} {
    if a.lt(b) { b } else { a }
}

pub fn min<A: Ord>(a: A, b: A) -> A with {} {
    if b.lt(a) { b } else { a }
}

pub fn Vec::is_empty<A>(xs: Vec<A>) -> bool[b -> b == (len(xs) == 0)] with {} {
    len(xs) == 0
}

pub fn Vec::head<A>(xs: Vec<A>[v -> len(v) > 0]) -> A with {} {
    xs[0]
}

pub fn contains<A: Eq>(xs: Vec<A>, x: A) -> bool[b -> !b || len(xs) > 0] with {} {
    for y in xs {
        if x.eq(y) {
            return true
        }
    }
    false
}

pub fn assert(ok: bool) with {} {
    if !ok {
        panic('assert が失敗した')
    }
}

pub fn assert_eq<A: Eq + Display>(got: A, want: A) with {} {
    if !got.eq(want) {
        panic('assert_eq が失敗した: got ' + got.to_string() + ', want ' + want.to_string())
    }
}

pub fn map<A, B, R: Capability>(xs: Vec<A>, f: (A) -> B with R) -> Vec<B>[r -> len(r) == len(xs)] with R {
    let mut out: Vec<B> = []
    for x in xs {
        out = push(out, f(x))
    }
    out
}

pub fn filter<A, R: Capability>(xs: Vec<A>, f: (A) -> bool with R) -> Vec<A>[r -> len(r) <= len(xs)] with R {
    let mut out: Vec<A> = []
    for x in xs {
        if f(x) {
            out = push(out, x)
        }
    }
    out
}

pub fn fold<A, B, R: Capability>(xs: Vec<A>, init: B, f: (B, A) -> B with R) -> B with R {
    let mut acc = init
    for x in xs {
        acc = f(acc, x)
    }
    acc
}

pub fn find<A, R: Capability>(xs: Vec<A>, f: (A) -> bool with R) -> Option<A> with R {
    for x in xs {
        if f(x) {
            return Some(x)
        }
    }
    None
}

pub fn some<A, R: Capability>(xs: Vec<A>, f: (A) -> bool with R) -> bool with R {
    for x in xs {
        if f(x) {
            return true
        }
    }
    false
}

pub fn every<A, R: Capability>(xs: Vec<A>, f: (A) -> bool with R) -> bool with R {
    for x in xs {
        if !f(x) {
            return false
        }
    }
    true
}

pub fn range(a: int, b: int) -> Vec<int>[r -> (b <= a && len(r) == 0) || (a < b && len(r) == b - a)] with {} {
    let mut out: Vec<int> = []
    let mut i = a
    while i < b {
        out = push(out, i)
        i = i + 1
    }
    out
}

pub fn sum(xs: Vec<int>) -> int with {} {
    let mut acc = 0
    for x in xs {
        acc = acc + x
    }
    acc
}

pub fn concat<A>(a: Vec<A>, b: Vec<A>) -> Vec<A>[r -> len(r) == len(a) + len(b)] with {} {
    let mut out = a
    for x in b {
        out = push(out, x)
    }
    out
}

pub fn reverse<A>(xs: Vec<A>) -> Vec<A>[r -> len(r) == len(xs)] with {} {
    let mut out: Vec<A> = []
    let mut i = len(xs) - 1
    while i >= 0 {
        out = push(out, xs[i])
        i = i - 1
    }
    out
}

pub fn get<A>(xs: Vec<A>, idx: int) -> Option<A> with {} {
    if 0 <= idx && idx < len(xs) {
        Some(xs[idx])
    } else {
        None
    }
}

pub fn first<A>(xs: Vec<A>) -> Option<A>[r -> r.is('Some') == (len(xs) > 0)] with {} {
    if len(xs) > 0 {
        Some(xs[0])
    } else {
        None
    }
}

pub fn last<A>(xs: Vec<A>) -> Option<A>[r -> r.is('Some') == (len(xs) > 0)] with {} {
    let n = len(xs)
    if n > 0 {
        Some(xs[n - 1])
    } else {
        None
    }
}

pub fn trim(s: String) -> String with {} {
    let cs = chars(s)
    let n = len(cs)
    let mut lo: int[k -> k >= 0] = 0
    while lo < n {
        let cp = code(cs[lo])
        if cp == 32 || cp == 9 || cp == 10 || cp == 13 || cp == 12288 {
            lo = lo + 1
        } else {
            break
        }
    }
    let mut hi: int[k -> k >= 0] = n
    while hi > lo {
        let prev: int[k -> k >= 0] = hi - 1
        if prev < n {
            let cp = code(cs[prev])
            if cp == 32 || cp == 9 || cp == 10 || cp == 13 || cp == 12288 {
                hi = prev
            } else {
                break
            }
        } else {
            break
        }
    }
    slice(s, lo, hi)
}

pub fn join<A, B, R: Capability>(left: () -> A with R, right: () -> B with R) -> Pair<A, B> with R {
    __parallel_join(left, right, { a: A, b: B ->
        Pair { first: a, second: b }
    })
}

pub fn bit_and(a: int, b: int) -> int with {} { __int_bit_and(a, b) }
pub fn bit_or(a: int, b: int) -> int with {} { __int_bit_or(a, b) }
pub fn bit_xor(a: int, b: int) -> int with {} { __int_bit_xor(a, b) }
pub fn bit_not(a: int) -> int with {} { __int_bit_not(a) }
pub fn bit_shl(a: int, shift: int) -> int with {} { __int_bit_shl(a, shift) }
pub fn bit_shr(a: int, shift: int) -> int with {} { __int_bit_shr(a, shift) }
pub fn bit_sar(a: int, shift: int) -> int with {} { __int_bit_sar(a, shift) }
pub fn wrapping_add(a: int, b: int) -> int with {} { __int_wrapping_add(a, b) }
pub fn wrapping_sub(a: int, b: int) -> int with {} { __int_wrapping_sub(a, b) }
pub fn wrapping_mul(a: int, b: int) -> int with {} { __int_wrapping_mul(a, b) }
pub fn u8_mask(x: int) -> int[b -> 0 <= b && b <= 255] with {} { __u8_mask(x) }
"#;
