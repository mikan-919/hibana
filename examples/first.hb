use std -> *
use std::math
use std::math -> { floor }

// ==========================================
// 1. 構文拡張 (syntax & macro)
// ==========================================

macro Unless('unless' expr:Expr block:Block) {
    quote { if !($expr) $block }
}

syntax Annotation = '@' ~ ident:Ident ~ '(' name:String ')'

macro TaggedBlock(ann:Annotation block:Block) {
    quote {
        put('[' + '${ann.ident}' + '] start: ' + ${ann.name})
        $block
        put('[' + '${ann.ident}' + '] end: ' + ${ann.name})
    }
}

// ==========================================
// 2. 細分化型 (type で部分型 / struct で Newtype)
// ==========================================

pub type Digit = int[x -> 0 <= x && x < 10]
pub type NonZero = int[x -> x != 0]
pub type Positive = float[x -> x > 0.0]

// 別型として厳密に区別したいものは struct で包む
struct UserId(int[x -> x > 0])

// ==========================================
// 3. データ型 (struct & enum)
// ==========================================

pub struct Point {
    x: float,
    y: float,
}

pub enum Shape {
    Circle(Point, Positive),
    Rect(Point, Point),
    Empty,
}

// ==========================================
// 4. Trait と Capability (with)
// ==========================================

impl Display for Point {
    fn to_string(self) -> String {
        '(' + self.x.to_string() + ', ' + self.y.to_string() + ')'
    }
}

// struct で包んだ型は中身のメソッドを引き継がないので、自分で付け直す
impl Display for UserId {
    fn to_string(self) -> String {
        self.0.to_string()
    }
}

pub trait Logger {
    fn log(self, msg: String) with {}
}

struct SimpleLogger {}
impl Logger for SimpleLogger {
    fn log(self, msg: String) {
        put(msg)
    }
}

struct PrefixLogger {
    prefix: String,
}
impl Logger for PrefixLogger {
    fn log(self, msg: String) {
        put(self.prefix + msg)
    }
}

// ==========================================
// 5. ロジック (Z3 検証 & with による依存注入)
// ==========================================

// 公開関数は with を明示する。with {} は要求が無いことを表す。Z3 によりゼロ除算が起きないことが静的に保証される
pub fn safe_div(a: int, b: NonZero) -> int with {} {
    a / b
}

// Logger コンテキストを要求する関数
pub fn describe_shape(shape: Shape) with Logger(logger) {
    match shape {
        Shape::Circle(center, r) -> {
            logger.log('Circle at ' + center.to_string() + ', r=' + r.to_string())
        }
        Shape::Rect(p1, p2) -> {
            logger.log('Rect from ' + p1.to_string() + ' to ' + p2.to_string())
        }
        Shape::Empty -> {
            logger.log('Empty shape')
        }
    }
}

// ==========================================
// 6. Result (? で伝播 / match で剥く)
// ==========================================

// 実行時にしか分からない失敗は Result で返す
pub fn parse_digit(s: String) -> Result<Digit, String> with {} {
    let n = parse_int(s)?
    if 0 <= n && n < 10 {
        // この中では n が Digit だと証明できる
        Ok(n)
    } else {
        Err('not a digit')
    }
}

// ==========================================
// 7. 組込テスト (hibana test)
// ==========================================

test 'first showcase' {
    describe 'safe_div と parse_digit' {
        it '非ゼロ除算と 1 桁整数の検証' {
            assert_eq(safe_div(100, 5), 20)
            assert_eq(parse_digit('7'), Ok(7))
            assert_eq(parse_digit('12'), Err('not a digit'))
        }
    }
}

// ==========================================
// 8. エントリポイント
// ==========================================

fn main() {
    put('Hello, world!')

    // カスタム構文マクロ (@section) × std::math
    let x = 10.0
    let y = 20.0
    @section('math test') {
        put(math::sqrt(x + y ** 2.0).to_string())
        put(floor(y / 3.0).to_string())
    }

    // マクロ展開 × Z3 のパス依存検証
    let uid = UserId(1)
    put('uid = ' + uid.to_string())
    let d: Digit = 5
    unless d == 0 {
        // Unless 展開後の !(d == 0) を Z3 が仮定に積むため NonZero として通る
        put('100 / d = ' + safe_div(100, d).to_string())
    }

    // with スコープによる Trait 実装の差し替え
    let circle = Shape::Circle(Point { x: 0.0, y: 0.0 }, 10.0)

    with Logger(SimpleLogger {}) {
        describe_shape(circle)
    }

    with Logger(PrefixLogger { prefix: '[DEBUG] ' }) {
        describe_shape(Shape::Empty)
    }

    // Ref<T> と for .. in ループ
    let acc = new_ref(0)
    let digits: Vec<Digit> = [1, 3, 5, 7]
    for v in digits {
        write(acc, read(acc) + v)
    }
    put(`sum of digits = {read(acc)}`)

    // Result を match で剥く
    for sample in ['7', '42'] {
        match parse_digit(sample) {
            Ok(digit) -> put('digit: ' + digit.to_string()),
            Err(e) -> put('error: ' + e),
        }
    }
}
