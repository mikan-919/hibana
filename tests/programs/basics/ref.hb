// 書き換えられる参照 Ref<T>。写し取った無名関数や with ハンドラからも同じ値を書き換えられる
capability Count {
    fn tick()
}

fn work() with Count {
    Count::tick()
    Count::tick()
}

fn main() {
    let n = Ref::new(0)
    let log: Ref<Vec<String>> = Ref::new([])
    let add = { s: String -> log.set(log.get().push(s)) }
    with Count { tick() -> n.set(n.get() + 1) } in {
        work()
    }
    add('a')
    add('b')
    put(n.get())
    put(log.get())
    put(n == n)
}
