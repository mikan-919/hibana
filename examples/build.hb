// first.hb を JavaScript・WASM・ネイティブにビルドする。`hibana examples/build.hb` で実行する
// 経路はこのファイルのディレクトリから数える
use std::build -> { Build }
use std::fs -> { Fs }

fn main() {
    let src = 'first.hb'
    Fs::write_bytes('dist/first.mjs', Build::compile(src, 'js'))?
    put('js -> dist/first.mjs')
    Fs::write_bytes('dist/first.wasm', Build::compile(src, 'wasm'))?
    put('wasm -> dist/first.wasm')
    Build::write_executable('dist/first', Build::compile(src, 'native'))
    put('native -> dist/first')
}
