// 要求の多相。std の map・filter・fold は、渡した関数の要求をそのまま要求する
use std -> *

capability Log {
    fn log(msg: String) with Console
}

fn double(x: int) -> int { x * 2 }

fn noisy(x: int) -> int with Log, Console {
    Log::log('item ' + x.to_string())
    x + 1
}

fn main() {
    // 要求の無い関数を渡せば、要求は無い
    put([1, 2, 3].map(double))
    // 無名関数の引数の型・戻り値の型・要求は、渡す先の関数型から推論する
    put([1, 2, 3, 4].filter({ x -> x % 2 == 0 }))
    put([1, 2, 3].fold(0, { a, x -> a + x }))
    // Log を要求する関数を渡すと、map も Log を要求する
    let r = with Log { log(m) -> put(m) } in {
        [1, 2].map(noisy)
    }
    put(r)
    // 無名関数の本体が使う Fail も、map の要求になる
    let s = with Fail<String> { fail(_) -> exit [] } in {
        [1, 0, 2].map({ x -> if x == 0 { Fail::fail('zero') } else { x } })
    }
    put(s.len())
}
