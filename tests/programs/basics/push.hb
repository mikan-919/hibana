// x = xs.push(e) は、xs の配列を他から指していなければ写さずに足す。指していれば写す
// x = xs.set_at(i, e) も同じく、写さずに i 番目を書き換える
fn main() {
    let mut xs: Vec<int> = []
    for i in 0..5 { xs = xs.push(i) }
    let ys = xs
    xs = xs.push(99)
    let f = { -> xs.len() }
    xs = xs.push(100)
    xs = xs.push(xs.len())
    put(ys)
    put(xs)
    put(f())
    let zs = xs
    for i in 0..xs.len() { if i < xs.len() { xs = xs.set_at(i, i * 2) } }
    put(xs)
    put(zs)
}
