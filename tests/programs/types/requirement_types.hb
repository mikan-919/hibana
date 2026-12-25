// 要求（with）は関数の型に載る。要求を持つ関数は、値として代入でき、引数にも渡せる。
// 値を呼ぶ時は、呼ぶ所を囲む with ハンドラの提供を使う
capability Logger {
    fn log(msg: String) with Console
}

fn emit(msg: String) with Logger {
    Logger::log(msg)
}

fn apply(f: (String) -> unit with Logger, s: String) with Logger {
    f(s)
}

fn each(xs: Vec<String>, f: (String) -> unit with Logger) with Logger {
    for x in xs {
        f(x)
    }
}

fn main() {
    with Logger { log(msg) -> put(msg) } in {
        emit('direct')
        let f: (String) -> unit with Logger = emit
        f('as value')
        apply(emit, 'through a parameter')
        each(['a', 'b'], { s -> emit(s) })
        with Logger { log(msg) -> put('[inner] ' + msg) } in {
            apply(emit, 'inner')
        }
    }
}
