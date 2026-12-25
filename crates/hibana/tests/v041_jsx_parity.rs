//! Hibana v0.4.1 実戦 JSX / フラグメント衛生マクロ（`Atom` + `</` 先読み + `hibana fmt` 完全べき等性 + 再帰 `VNode` 4 バックエンド一致）検証スイート。

mod common;

use hibana::emit_wasm_main_runner_mjs;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hibana_v041_jsx_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_node_script(dir: &Path, filename: &str, code: &str) -> (bool, String, String) {
    let script = dir.join(filename);
    fs::write(&script, code).expect("write node script");
    let out = Command::new("node")
        .arg(&script)
        .current_dir(dir)
        .output()
        .expect("run node");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn assert_four_backends_stdout(tag: &str, src: &str, want_out: &str) {
    let ev = hibana::eval(src).unwrap_or_else(|e| panic!("[{tag}] eval failed: {e}"));
    assert_eq!(ev.stdout, want_out, "[{tag}] eval stdout mismatch");
    assert_eq!(ev.stderr, "", "[{tag}] eval stderr mismatch");

    let dir = make_temp_dir(tag);
    let js = hibana::to_js(src).unwrap_or_else(|e| panic!("[{tag}] to_js failed: {e}"));
    let (js_ok, js_out, js_err) = run_node_script(&dir, "app.mjs", &js);
    assert!(js_ok, "[{tag}] JS failed: {js_err}\nJS:\n{js}");
    assert_eq!(js_out, want_out, "[{tag}] JS stdout mismatch");

    let wasm = hibana::to_wasm(src).unwrap_or_else(|e| panic!("[{tag}] to_wasm failed: {e}"));
    fs::write(dir.join("app.wasm"), &wasm).expect("write app.wasm");
    let runner = emit_wasm_main_runner_mjs("./app.wasm");
    let (wasm_ok, wasm_out, wasm_err) = run_node_script(&dir, "run_wasm.mjs", &runner);
    assert!(wasm_ok, "[{tag}] WASM failed: {wasm_err}");
    assert_eq!(wasm_out, want_out, "[{tag}] WASM stdout mismatch");

    let native_run = common::compile_both_and_run_host_native(&dir, "app", src, None, &[]);
    let _ = fs::remove_dir_all(&dir);
    if let Some((nat_ok, nat_code, nat_out, nat_err)) = native_run {
        assert!(
            nat_ok,
            "[{tag}] Native failed (code={nat_code:?}): {nat_err}"
        );
        assert_eq!(nat_code, Some(0));
        assert_eq!(nat_out, want_out, "[{tag}] Native stdout mismatch");
    }
}

#[test]
fn hanabi_jsx_and_fragment_hygienic_macros_four_backend_and_fmt_idempotency() {
    let src = r#"
use std -> *

pub struct Attr {
    name: String,
    val: String,
}

pub enum VNode {
    Elem(tag: String, attrs: Vec<Attr>, children: Vec<VNode>),
    Frag(children: Vec<VNode>),
    Text(s: String),
}

fn txt(s: String) -> VNode {
    Text(s)
}

fn frag(children: Vec<VNode>) -> VNode {
    Frag(children)
}

syntax JsxAttr = key:Ident '=' val:Atom

macro Tag('<' ~ open:Ident attrs:JsxAttr* '>' children:Atom* '</' ~ close:Ident ~ '>') {
    if str_of(open) != str_of(close) {
        error('JSX 閉じタグが一致しません: <' + str_of(open) + '> と </' + str_of(close) + '>')
    }
    quote {
        Elem(
            ${str_of(open)},
            [$( Attr { name: ${str_of(attrs.key)}, val: $attrs.val } ),*],
            [$( $children ),*],
        )
    }
}

macro VoidTag('<' ~ tag:Ident attrs:JsxAttr* '/>') {
    quote {
        Elem(
            ${str_of(tag)},
            [$( Attr { name: ${str_of(attrs.key)}, val: $attrs.val } ),*],
            [],
        )
    }
}

macro FragTag('<' ~ '>' children:Atom* '</' ~ '>') {
    quote {
        Frag([$( $children ),*])
    }
}

fn render_attrs(attrs: Vec<Attr>) -> String {
    attrs.map({ a -> ' ' + a.name.replace('_', '-') + '="' + a.val + '"' }).join_str('')
}

fn render(node: VNode) -> String {
    match node {
        Text(s) -> s,
        Frag(cs) -> cs.map(render).join_str(''),
        Elem(tag, attrs, cs) -> {
            let a = render_attrs(attrs)
            if cs.len() == 0 && (tag == 'input' || tag == 'br' || tag == 'hr') {
                '<' + tag + a + ' />'
            } else {
                '<' + tag + a + '>' + cs.map(render).join_str('') + '</' + tag + '>'
            }
        },
    }
}

fn main() {
    let theme = 'sakura'
    let title = 'Hanabi SSR'
    let tasks = ['router', 'jsx', 'wasm']

    let card = <section class='card' data_theme={theme}>
        <h1>{txt(title)}</h1>
        <>
            <ul class='features'>
                {tasks.map({ t -> <li class='item'>{txt(t)}</li> }).frag()}
            </ul>
            <input name='title' placeholder='New task...' />
        </>
    </section>

    // 同一行連続子タグ（改行なし `<span>...</span><span>...</span>`）でも二項 `<` に誤爆しないことを検証
    let inline = <div><span>{txt('A')}</span><span>{txt('B')}</span><br /></div>
    let inline_same = <div><span>{txt('A')}</span><span>{txt('B')}</span><br /></div>

    // 通常の二項比較演算子 `<` / `>` も 100% 無傷で共存することを検証
    let cmp_ok = 3 < 5 && 10 > 2

    put(card.render())
    put(inline.render())
    put(`{inline == inline_same},{card != inline},{cmp_ok}`)
}
"#;

    let want_out = "\
<section class=\"card\" data-theme=\"sakura\"><h1>Hanabi SSR</h1><ul class=\"features\"><li class=\"item\">router</li><li class=\"item\">jsx</li><li class=\"item\">wasm</li></ul><input name=\"title\" placeholder=\"New task...\" /></section>
<div><span>A</span><span>B</span><br /></div>
true,true,true
";

    // 1. 元ソースでの 4 バックエンド完全一致
    assert_four_backends_stdout("hanabi_jsx_raw", src, want_out);

    // 2. `hibana fmt` 2 回適用での完全べき等性 & 整形後ソースでの 4 バックエンド完全一致
    let fmt1 = hibana_syntax::format_source(src).expect("format pass 1");
    let fmt2 = hibana_syntax::format_source(&fmt1).expect("format pass 2");
    assert_eq!(
        fmt1, fmt2,
        "hibana fmt must be strictly idempotent on JSX + Fragment"
    );
    assert!(
        fmt1.contains("<>\n") && fmt1.contains("</>\n"),
        "formatted output must preserve fragment tags cleanly:\n{fmt1}"
    );
    assert_four_backends_stdout("hanabi_jsx_formatted", &fmt1, want_out);

    // 3. 閉じタグ不一致（`<section></div>`）のコンパイル時静的エラー検出
    let mismatch_src = r#"
pub enum VNode { Elem(String, Vec<VNode>), Text(String) }
macro Tag('<' ~ open:Ident '>' children:Atom* '</' ~ close:Ident ~ '>') {
    if str_of(open) != str_of(close) {
        error('JSX 閉じタグが一致しません: <' + str_of(open) + '> と </' + str_of(close) + '>')
    }
    quote { Elem(${str_of(open)}, [$( $children ),*]) }
}
fn main() {
    let bad = <section>{Text('hi')}</div>
    put(bad)
}
"#;
    let err = hibana::check_source_with_dir(mismatch_src, None)
        .expect_err("mismatched JSX closing tag must fail at compile time");
    assert!(
        err.to_string()
            .contains("JSX 閉じタグが一致しません: <section> と </div>"),
        "unexpected mismatch error: {err}"
    );
}
