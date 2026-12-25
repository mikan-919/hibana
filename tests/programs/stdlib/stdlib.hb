// std の文字列・Vec・Result/Option・UFCS・try テストスイート
use std -> *

test 'vec and ufcs' {
    assert_eq([1, 2].concat([3]), [1, 2, 3])
    assert_eq([1, 2, 3].reverse(), [3, 2, 1])
    assert_eq(reverse<int>([]), [])
    assert_eq([1].reverse(), [1])
    assert_eq(['a', 'b', 'b', 'c'].reverse(), ['c', 'b', 'b', 'a'])
    assert_eq([1, 2, 3, 4].sum(), 10)
    assert_eq([10, 20].first(), Some(10))
    assert_eq([10, 20].last(), Some(20))
    assert_eq([10, 20].get(1), Some(20))
    assert_eq([10, 20].get(5), None)
    assert_eq([1, 2].last().unwrap(), 2)
    assert([1, 2, 3].some({ x -> x > 2 }))
    assert([1, 2, 3].every({ x -> x > 0 }))
    assert_eq([1, 2, 3].find({ x -> x > 1 }), Some(2))
}

fn half(n: int) -> int with Fail<String> {
    if n % 2 == 0 { n / 2 } else { Fail::fail('odd') }
}

test 'try and closure propagation' {
    assert_eq(try { half(4) }, Ok(2))
    assert_eq(try { half(3) }, Err('odd'))
    assert_eq(try { [2, 4].map(half) }, Ok([1, 2]))
    assert_eq(try { ['10', '20'].map({ s -> s.parse_int()? }) }, Ok([10, 20]))
    assert_eq(try { ['10', 'bad'].map({ s -> s.parse_int()? }) }, Err('整数として読めない'))
}

test 'string trim and parse_int' {
    assert_eq('  a b \n'.trim(), 'a b')
    assert_eq('   '.trim(), '')
    for n in [0, 7, -12, 9007199254740991, -9007199254740991] {
        assert_eq(n.to_string().parse_int(), Ok(n))
    }
    for s in ['', '-', '+1', ' 1', '1 ', '1.5', '1x'] {
        assert(match s.parse_int() { Ok(_) -> false, Err(_) -> true })
    }
}

test 'ord traits' {
    assert_eq(1.5, 1.5)
    assert_eq(max(1.5, 2.5), 2.5)
    assert_eq(min(1.5, 2.5), 1.5)
}
