//! 埋め込み標準ライブラリ（`std`・`std::math`・`std::build`・`std::fs`・`std::env` モジュール）。

pub const STD_BUILD_SOURCE: &str = r#"
use std -> { Pair }

pub type Byte = int[x -> 0 <= x && x <= 255]

pub trait Build {
    fn compile(self, path: String, target: String) -> Vec<Byte> with {}
    fn compile_wasm(self, path: String, exports: Vec<String>) -> Pair<Vec<Byte>, String> with {}
    fn write_executable(self, path: String, bytes: Vec<int>) with {}
}

pub fn compile(path: String, target: String) -> Vec<Byte> with Build(b) {
    b.compile(path, target)
}

pub fn compile_wasm(path: String, exports: Vec<String>) -> Pair<Vec<Byte>, String> with Build(b) {
    b.compile_wasm(path, exports)
}

pub fn write_executable(path: String, bytes: Vec<int>) with Build(b) {
    b.write_executable(path, bytes)
}
"#;

pub const STD_FS_SOURCE: &str = r#"
pub trait Fs {
    fn write_bytes(self, path: String, bytes: Vec<int>) with {}
    fn read_text(self, path: String) -> String with {}
    fn write_text(self, path: String, text: String) with {}
}

pub fn write_bytes(path: String, bytes: Vec<int>) with Fs(fs) {
    fs.write_bytes(path, bytes)
}

pub fn read_text(path: String) -> String with Fs(fs) {
    fs.read_text(path)
}

pub fn write_text(path: String, text: String) with Fs(fs) {
    fs.write_text(path, text)
}
"#;

pub const STD_ENV_SOURCE: &str = r#"
pub trait Env {
    fn args(self) -> Vec<String> with {}
}

pub fn args() -> Vec<String> with Env(e) {
    e.args()
}
"#;

pub const STD_MATH_SOURCE: &str = r#"
pub fn sqrt(x: float) -> float with {} {
    __math_sqrt(x)
}

pub fn floor(x: float) -> int with {} {
    __math_floor(x)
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

impl Display for String {
    fn to_string(self) -> String { self }
}

impl Eq for bool {
    fn eq(self, other: bool) -> bool { self == other }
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

pub trait Fail<E> {
    fn fail(self, e: E) -> never with {}
}

pub fn try<A, E, R: Effect>(f: () -> A with Fail<E>, R) -> Result<A, E> with R {
    with Fail(fn(e) { exit Err(e) }) {
        Ok(f())
    }
}

pub fn parse_int(s: String) -> Result<int, String> with {} {
    __parse_int(s)
}

pub fn Option::unwrap<A>(o: Option<A>) -> A with {} {
    match o {
        Some(x) -> x,
        None -> panic('None を unwrap した'),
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

pub fn contains<A: Eq>(xs: Vec<A>, x: A) -> bool with {} {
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

pub fn map<A, B, R: Effect>(xs: Vec<A>, f: (A) -> B with R) -> Vec<B> with R {
    let mut out: Vec<B> = []
    for x in xs {
        out = push(out, f(x))
    }
    out
}

pub fn filter<A, R: Effect>(xs: Vec<A>, f: (A) -> bool with R) -> Vec<A> with R {
    let mut out: Vec<A> = []
    for x in xs {
        if f(x) {
            out = push(out, x)
        }
    }
    out
}

pub fn fold<A, B, R: Effect>(xs: Vec<A>, init: B, f: (B, A) -> B with R) -> B with R {
    let mut acc = init
    for x in xs {
        acc = f(acc, x)
    }
    acc
}

pub fn find<A, R: Effect>(xs: Vec<A>, f: (A) -> bool with R) -> Option<A> with R {
    for x in xs {
        if f(x) {
            return Some(x)
        }
    }
    None
}

pub fn some<A, R: Effect>(xs: Vec<A>, f: (A) -> bool with R) -> bool with R {
    for x in xs {
        if f(x) {
            return true
        }
    }
    false
}

pub fn every<A, R: Effect>(xs: Vec<A>, f: (A) -> bool with R) -> bool with R {
    for x in xs {
        if !f(x) {
            return false
        }
    }
    true
}

pub fn range(a: int, b: int) -> Vec<int> with {} {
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

pub fn concat<A>(a: Vec<A>, b: Vec<A>) -> Vec<A> with {} {
    let mut out = a
    for x in b {
        out = push(out, x)
    }
    out
}

pub fn reverse<A>(xs: Vec<A>) -> Vec<A> with {} {
    let mut out: Vec<A> = []
    let mut i = len(xs) - 1
    while i >= 0 {
        if i < len(xs) {
            out = push(out, xs[i])
        }
        i = i - 1
    }
    out
}

pub fn last<A>(xs: Vec<A>) -> Option<A> with {} {
    let n = len(xs)
    if n > 0 {
        Some(xs[n - 1])
    } else {
        None
    }
}

pub fn join<A, B, R: Effect>(left: () -> A with R, right: () -> B with R) -> Pair<A, B> with R {
    __parallel_join(left, right, fn(a: A, b: B) -> Pair<A, B> {
        Pair { first: a, second: b }
    })
}
"#;
