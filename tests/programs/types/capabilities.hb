capability Logger {
    fn log(msg: String) with Console
}

struct PrefixSink {
    prefix: String,
}

fn make_plain_prefix() -> String {
    put('created')
    ''
}

fn emit(msg: String) with Logger {
    Logger::log(msg)
}

fn forward(msg: String) with Logger {
    emit(msg)
}

fn main() {
    let plain = make_plain_prefix()
    with Logger { log(msg) -> put(plain + msg) } in {
        forward('plain')
        let dbg = PrefixSink { prefix: '[DEBUG] ' }
        with Logger { log(msg) -> put(dbg.prefix + msg) } in {
            forward('inner')
        }
        emit('restored')
    }
    let other = PrefixSink { prefix: '[OTHER] ' }
    with Logger { log(msg) -> put(other.prefix + msg) } in {
        emit('other')
    }
}
