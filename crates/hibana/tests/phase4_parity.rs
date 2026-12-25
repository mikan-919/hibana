//! Phase 4 統合検証スイート:
//! 1. `libz3` 完全撤去と外部依存ゼロ（100% 純 Rust ワークスペース）の静的監査
//! 2. 純 Rust 無限精度区間・LIA・厳密有理数制約ソルバの健全性・反例棄却・スループット検証
//! 3. `with` ケイパビリティ統合型の「色なし非同期（Colorless Async）」・並行ハンドラ隔離・ゼロオーバーヘッド同期関数維持
//! 4. `extern` ESM Promise / 同期 FFI 相互運用と細分化戻り値型の実行時境界契約検証

use hibana::core::{IntRep, OverflowMode, PhysicalRep};
use hibana::{HostExterns, HostValue};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn make_temp_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hibana_v02_phase4_{tag}_{}_{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_node_mjs(dir: &Path, js: &str) -> (bool, String, String) {
    let entry = dir.join("main.mjs");
    fs::write(&entry, js).expect("write main.mjs");
    let out = Command::new("node")
        .arg(&entry)
        .current_dir(dir)
        .output()
        .expect("run node");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn zero_z3_and_zero_external_dependencies_audit() {
    let root = workspace_root();
    let lock = fs::read_to_string(root.join("Cargo.lock")).expect("read Cargo.lock");
    let flake = fs::read_to_string(root.join("flake.nix")).expect("read flake.nix");
    let check_toml = fs::read_to_string(root.join("crates/hibana-check/Cargo.toml"))
        .expect("read hibana-check Cargo.toml");
    let eval_toml = fs::read_to_string(root.join("crates/hibana-eval/Cargo.toml"))
        .expect("read hibana-eval Cargo.toml");
    let js_toml = fs::read_to_string(root.join("crates/hibana-js/Cargo.toml"))
        .expect("read hibana-js Cargo.toml");
    let wasm_toml = fs::read_to_string(root.join("crates/hibana-wasm/Cargo.toml"))
        .expect("read hibana-wasm Cargo.toml");
    let native_toml = fs::read_to_string(root.join("crates/hibana-native/Cargo.toml"))
        .expect("read hibana-native Cargo.toml");

    let lower_lock = lock.to_ascii_lowercase();
    assert!(
        !lower_lock.contains("z3"),
        "Cargo.lock に z3 系依存が残っています"
    );
    let lower_flake = flake.to_ascii_lowercase();
    assert!(
        !lower_flake.contains("z3"),
        "flake.nix に z3 依存が残っています"
    );
    assert!(
        !check_toml.to_ascii_lowercase().contains("z3"),
        "hibana-check/Cargo.toml に z3 が残っています"
    );
    assert!(
        !root.join("crates/hibana-check/build.rs").exists()
            && !root.join("crates/hibana/build.rs").exists(),
        "build.rs が残っています"
    );

    // Cargo.lock 内の全パッケージがワークスペース内 hibana-* クレートのみであること
    let pkg_names: Vec<&str> = lock
        .lines()
        .filter_map(|line| line.strip_prefix("name = \""))
        .filter_map(|rest| rest.strip_suffix('"'))
        .collect();
    assert!(pkg_names.len() >= 8, "packages: {pkg_names:?}");
    for name in &pkg_names {
        assert!(
            name == &"hibana" || name.starts_with("hibana-"),
            "外部サードパーティ依存が混入しています: {name}"
        );
    }

    // 全 4 バックエンド物理分離の維持（hibana-core と hibana-span のみ）
    for (label, toml_src) in [
        ("hibana-eval", &eval_toml),
        ("hibana-js", &js_toml),
        ("hibana-wasm", &wasm_toml),
        ("hibana-native", &native_toml),
    ] {
        let deps_section = toml_src
            .split("[dependencies]")
            .nth(1)
            .unwrap_or("")
            .split("[dev-dependencies]")
            .next()
            .unwrap_or("");
        assert!(
            !deps_section.contains("hibana-syntax")
                && !deps_section.contains("hibana-hir")
                && !deps_section.contains("hibana-check"),
            "{label} の依存境界違反: {deps_section}"
        );
    }
}

#[test]
fn pure_rust_solver_linear_nonlinear_rational_and_throughput() {
    let valid_src = r#"
pub type Pos = int[x -> x > 0]
pub type AtLeastTwo = int[x -> x >= 2]
pub type Small = int[x -> -1000 <= x && x <= 1000]
pub type SafeInt = int[x -> -9007199254740991 <= x && x <= 9007199254740991]
pub type NonNeg = int[x -> x >= 0]
pub type UnitOpen = float[x -> 0.0 < x && x < 1.0]
pub type HalfOpen = float[x -> 0.0 < x && x < 0.5]
pub type ScaledHalf = float[x -> 0.0 < x && 2.0 * x < 1.0]

pub fn dot2(a: Small, b: Small, c: Small, d: Small) -> SafeInt with {} {
    a * b + c * d
}

pub fn rect_area(w: Pos, h: Pos) -> Pos with {} {
    w * h
}

pub fn sum_two_pos(a: Pos, b: Pos) -> AtLeastTwo with {} {
    a + b
}

pub fn span_width(lo: Small, hi: Small, x: Small) -> NonNeg with {} {
    if lo <= x && x <= hi {
        (x - lo) + (hi - x)
    } else {
        0
    }
}

pub fn parity_dead_branch(x: int) -> int with {} {
    if 2 * x == 1 {
        // 2x == 1 は整数解を持たないため GCD 切り詰めにより到達不能と証明され 0 除算も許容される
        x / 0
    } else {
        42
    }
}

pub fn match_exclusion(d: int) -> int with {} {
    match d {
        0 -> 10,
        1 -> 20,
        other -> 100 / other + 100 / (other - 1),
    }
}

pub fn widen_scaled_float(a: ScaledHalf) -> UnitOpen with {} {
    let h: HalfOpen = a
    h
}

fn main() {
    put(dot2(30, 40, -10, 50))
    put(rect_area(7, 9))
    put(sum_two_pos(1, 1))
    put(span_width(10, 25, 17))
    put(parity_dead_branch(5))
    put(match_exclusion(3))
    put(widen_scaled_float(0.25))
}
"#;

    let core = hibana::compile_to_core(valid_src).expect("compile valid solver suite");
    let dot_fn = core
        .functions
        .iter()
        .find(|f| f.name.contains("dot2"))
        .expect("dot2 in core");
    assert_eq!(dot_fn.ret, PhysicalRep::Int(IntRep::Int53));
    let tail = dot_fn.body.tail.as_deref().expect("dot2 tail");
    let inner_bin = match &tail.kind {
        hibana::core::ExprKind::IntCast { expr, mode, .. } => {
            assert_eq!(*mode, OverflowMode::ProvenInBounds);
            expr.as_ref()
        }
        _ => tail,
    };
    if let hibana::core::ExprKind::IntBin {
        operand_rep, mode, ..
    } = &inner_bin.kind
    {
        assert_eq!(*operand_rep, IntRep::Int32);
        assert_eq!(*mode, OverflowMode::ProvenInBounds);
    } else {
        panic!("expected IntBin in dot2 tail, got {:?}", inner_bin.kind);
    }

    let ev = hibana::eval(valid_src).expect("eval solver suite");
    let js = hibana::to_js(valid_src).expect("to_js solver suite");
    let dir = make_temp_dir("solver");
    let (ok, node_stdout, node_stderr) = run_node_mjs(&dir, &js);
    let _ = fs::remove_dir_all(&dir);
    assert!(ok, "node failed: {node_stderr}");
    assert_eq!(ev.stdout, "700\n63\n2\n15\n42\n83\n0.25\n");
    assert_eq!(ev.stdout, node_stdout);

    // 健全性（偽陽性ゼロ）: 反例が存在する細分化型は確実にコンパイル時拒否する
    let bad_cases = [
        // (1, 1) で a + b == 2 となり r > 2 を満たさない
        r#"
type Pos = int[x -> x > 0]
type GtTwo = int[x -> x > 2]
fn bad(a: Pos, b: Pos) -> GtTwo { a + b }
fn main() { put(bad(1, 1)) }
"#,
        // match で 1 を除外し忘れているため other - 1 == 0 の反例がある
        r#"
fn bad_match(d: int) -> int {
    match d {
        0 -> 10,
        other -> 100 / (other - 1),
    }
}
fn main() { put(bad_match(1)) }
"#,
        // 0.0 < x < 1.0 は 2.0 * x < 1.6 (x < 0.8) を含意しない有理数反例がある
        r#"
type UnitOpen = float[x -> 0.0 < x && x < 1.0]
type Under08 = float[x -> 0.0 < x && 2.0 * x < 1.6]
fn bad_real(a: UnitOpen) -> Under08 { a }
fn main() { put(bad_real(0.9)) }
"#,
    ];
    for bad in bad_cases {
        assert!(
            hibana::compile_to_core(bad).is_err(),
            "反例のあるプログラムが誤って通過しました:\n{bad}"
        );
    }

    // バッチ証明スループット検証（60 個の境界・細分化義務を含むモジュールを高速一括検証）
    let mut batch = String::from(
        "type Byte = int[x -> 0 <= x && x <= 255]\n\
         type NonEmptyBytes = Vec<Byte>[v -> len(v) >= 4]\n",
    );
    for i in 0..60 {
        let c = i % 50 + 1;
        batch.push_str(&format!(
            "fn step_{i}(xs: NonEmptyBytes, idx: int[k -> 0 <= k && k < 3]) -> Byte {{\n\
                 let v = xs[idx]\n\
                 if v <= 200 {{ v + {c} }} else {{ 255 }}\n\
             }}\n"
        ));
    }
    batch.push_str("fn main() { let b: NonEmptyBytes = [10, 20, 30, 40]; put(step_0(b, 1)) }\n");
    let t0 = Instant::now();
    let _ = hibana::compile_to_core(&batch).expect("batch proof compile");
    let elapsed = t0.elapsed();
    assert!(
        elapsed.as_millis() < 5000,
        "純 Rust ソルバのバッチ証明が遅すぎます: {elapsed:?}"
    );
}

#[test]
fn colorless_async_capabilities_concurrent_isolation_and_zero_overhead_sync() {
    let src = r#"
use std -> { map, fold, join }

pub type Small = int[x -> -1000 <= x && x <= 1000]
pub type SafeInt = int[x -> -9007199254740991 <= x && x <= 9007199254740991]

capability RemoteKV {
    fn load(key: String) -> int
}

capability Tag {
    fn current() -> String
}

// 非同期プログラム内に同居する純粋同期関数（JS では通常の同期関数のまま出力されること）
pub fn fast_dot(a: Small, b: Small, c: Small, d: Small) -> SafeInt with {} {
    a * b + c * d
}

// 非同期キーワードや待機演算子を一切書かない色なしのケイパビリティ利用関数
fn fetch_doubled(key: String) -> int with RemoteKV {
    RemoteKV::load(key) * 2
}

fn check_positive(n: int) -> Result<int, String> with RemoteKV {
    let v = fetch_doubled('item')
    if n + v > 0 {
        Ok(n + v)
    } else {
        Err('non-positive')
    }
}

fn tagged_worker(delay_ms: int[x -> x >= 0]) -> String with Tag, Async {
    Async::sleep_ms(delay_ms)
    let first = Tag::current()
    Async::yield_now()
    let second = Tag::current()
    `{first}:{second}`
}

fn main() {
    // 1. 同一関数 `fetch_doubled` を同期ハンドラで実行
    let sync_val = with RemoteKV { load(k) -> k.len() * 10 } in {
        fetch_doubled('abc')
    }
    put(sync_val)

    // 2. 同一関数 `fetch_doubled` / `check_positive` / `map` を非同期ハンドラ（Async::sleep_ms + Async::yield_now）で実行
    let async_mapped = with RemoteKV {
        load(k) -> {
            Async::sleep_ms(3)
            Async::yield_now()
            k.len() * 100
        }
    } in {
        let base = match check_positive(5) {
            Ok(v) -> v,
            Err(_) -> 0,
        }
        let xs = ['a', 'bb', 'ccc'].map({ s: String -> fetch_doubled(s) })
        xs.fold(base, { acc: int, x: int -> acc + x })
    }
    put(async_mapped)

    // 3. 並行 `all`: 遅いタスク A (16ms) と速いタスク B (1ms) が実時間で逆順完了しても、
    //    結果順序 [A, B] が保たれ、かつ動的 `with Tag` ハンドラが互いに一切混線しないこと
    let parallel_tags = all([
        { ->
            with Tag { current() -> 'A' } in {
                tagged_worker(16)
            }
        },
        { ->
            with Tag { current() -> 'B' } in {
                tagged_worker(1)
            }
        },
    ])
    put(parallel_tags)

    // 4. 異種戻り値型の並行 `join` + 非同期ケイパビリティ
    let pair = with RemoteKV {
        load(k) -> {
            Async::sleep_ms(2)
            k.len() * 7
        }
    } in {
        join(
            { ->
                Async::sleep_ms(5)
                fetch_doubled('left')
            },
            { ->
                Async::sleep_ms(1)
                let n = fetch_doubled('r')
                `rhs={n}`
            },
        )
    }
    put(`{pair.first},{pair.second}`)

    // 5. 非同期ハンドラ内での `exit` 早期脱出
    let aborted = with RemoteKV {
        load(k) -> {
            Async::sleep_ms(2)
            if k == 'stop' {
                exit 999
            }
            1
        }
    } in {
        let a = fetch_doubled('go')
        let b = fetch_doubled('stop')
        a + b
    }
    put(aborted)
    put(fast_dot(12, 10, 3, 9))
}
"#;

    // Surface ソースに async / .await が一切存在しないこと
    assert!(!src.contains("async ") && !src.contains(".await"));

    let core = hibana::compile_to_core(src).expect("compile colorless async");
    let fast_fn = core
        .functions
        .iter()
        .find(|f| f.name.contains("fast_dot"))
        .expect("fast_dot in core");
    let worker_fn = core
        .functions
        .iter()
        .find(|f| f.name.contains("tagged_worker"))
        .expect("tagged_worker in core");
    let fetch_fn = core
        .functions
        .iter()
        .find(|f| f.name.contains("fetch_doubled"))
        .expect("fetch_doubled in core");

    let js = hibana::to_js(src).expect("emit colorless async js");

    // ゼロオーバーヘッド検証: `fast_dot` は通常の同期 `function` として出力され `async` 化されない
    assert!(
        js.contains(&format!("\nfunction $fn{}(", fast_fn.id.0))
            && !js.contains(&format!("async function $fn{}(", fast_fn.id.0)),
        "純粋同期関数 fast_dot が不要に async 化されています:\n{js}"
    );
    // 一方、非同期プリミティブ／非同期ハンドラに到達する関数は自動で `async function` に昇格する
    assert!(
        js.contains(&format!("async function $fn{}(", worker_fn.id.0)),
        "tagged_worker が async function になっていません"
    );
    assert!(
        js.contains(&format!("async function $fn{}(", fetch_fn.id.0)),
        "非同期ハンドラから呼ばれる fetch_doubled が async function に昇格していません"
    );
    assert!(js.contains("Promise.all("));

    let ev = hibana::eval(src).expect("eval colorless async");
    let dir = make_temp_dir("colorless_async");
    let (ok, node_stdout, node_stderr) = run_node_mjs(&dir, &js);
    let _ = fs::remove_dir_all(&dir);
    assert!(ok, "node execution failed: {node_stderr}");

    let expected = "60\n2005\n[\"A:A\", \"B:B\"]\n56,rhs=14\n999\n147\n";
    assert_eq!(ev.stdout, expected);
    assert_eq!(node_stdout, expected);

    // 純粋関数 (`with {}`) から `Async::sleep_ms` を呼んだ場合は静的に効果検査で拒否されること
    let bad_pure_async = r#"
pub fn illegal_sleep() -> int with {} {
    Async::sleep_ms(1)
    0
}
fn main() { put(illegal_sleep()) }
"#;
    assert!(
        hibana::compile_to_core(bad_pure_async).is_err(),
        "with {{}} の純粋関数内で sleep_ms が許可されてしまいました"
    );
}

#[test]
fn extern_esm_promise_sync_interop_and_refined_boundary_contract() {
    let dir = make_temp_dir("extern_ffi");
    let host_mjs = r#"
export async function fetch_byte(tag, delayMs) {
  await new Promise((resolve) => setTimeout(resolve, Number(delayMs)));
  if (tag === "alpha") return 120;
  if (tag === "beta") return 80;
  return 999; // Byte (0..=255) 契約違反
}

export function sync_scale(x, factor) {
  return x * factor;
}
"#;
    fs::write(dir.join("async_host.mjs"), host_mjs).expect("write async_host.mjs");

    let ok_src = r#"
pub type Byte = int[x -> 0 <= x && x <= 255]
pub type Small = int[x -> -1000 <= x && x <= 1000]
pub type MidInt = int[x -> -1000000 <= x && x <= 1000000]
pub type SafeInt = int[x -> -9007199254740991 <= x && x <= 9007199254740991]

extern './async_host.mjs' {
    fn fetch_byte(tag: String, delay_ms: int) -> Byte with Async
    fn sync_scale(x: Small, factor: Small) -> MidInt with {}
}

pub fn pure_caller(x: Small) -> SafeInt with {} {
    sync_scale(x, 3) + 2
}

fn main() {
    let bytes = all([
        { -> fetch_byte('alpha', 8) },
        { -> fetch_byte('beta', 1) },
    ])
    let first: Byte = bytes[0]
    let second: Byte = bytes[1]
    put(first + second)
    put(pure_caller(13))
}
"#;

    let mut host = HostExterns::new();
    host.register("./async_host.mjs", "fetch_byte", |args| {
        let Some(HostValue::Str(tag)) = args.first() else {
            return Err("tag must be String".into());
        };
        let v = match tag.as_str() {
            "alpha" => 120,
            "beta" => 80,
            _ => 999,
        };
        Ok(HostValue::Int(v))
    });
    host.register("./async_host.mjs", "sync_scale", |args| match args {
        [HostValue::Int(x), HostValue::Int(f)] => Ok(HostValue::Int(x * f)),
        _ => Err("expected (int, int)".into()),
    });

    let core = hibana::compile_to_core_with_dir(ok_src, Some(&dir)).expect("compile extern ok");
    let pure_fn = core
        .functions
        .iter()
        .find(|f| f.name.contains("pure_caller"))
        .expect("pure_caller");
    let js = hibana::to_js_with_dir(ok_src, Some(&dir)).expect("to_js extern ok");
    // 事前 ESM import により、同期 extern を呼ぶ `pure_caller` も非 async `function` を維持する
    assert!(
        js.contains(&format!("\nfunction $fn{}(", pure_fn.id.0))
            && !js.contains(&format!("async function $fn{}(", pure_fn.id.0)),
        "同期 extern を呼ぶ pure_caller が async 化されています"
    );
    assert!(js.contains("Uint8Array.from("));

    let ev = hibana::eval_with_host(ok_src, Some(&dir), &host).expect("eval_with_host ok");
    let (node_ok, node_stdout, node_stderr) = run_node_mjs(&dir, &js);
    assert!(node_ok, "node extern ok failed: {node_stderr}");
    assert_eq!(ev.stdout, "200\n41\n");
    assert_eq!(node_stdout, "200\n41\n");

    // 細分化戻り値型 `Byte` に対する外部ホストの契約違反（999 > 255）を実行時境界で確実に捕捉すること
    let violate_src = r#"
type Byte = int[x -> 0 <= x && x <= 255]

extern './async_host.mjs' {
    fn fetch_byte(tag: String, delay_ms: int) -> Byte with Async
}

fn main() {
    let bad: Byte = fetch_byte('overflow', 1)
    put(bad)
}
"#;
    let eval_err =
        hibana::eval_with_host(violate_src, Some(&dir), &host).expect_err("eval must trap 999");
    assert!(
        eval_err.msg.contains("細分化型の条件を満たしません"),
        "unexpected eval error: {}",
        eval_err.msg
    );
    let bad_js = hibana::to_js_with_dir(violate_src, Some(&dir)).expect("to_js violate_src");
    let (bad_node_ok, _, bad_node_stderr) = run_node_mjs(&dir, &bad_js);
    let _ = fs::remove_dir_all(&dir);
    assert!(!bad_node_ok, "Node.js 側も契約違反で非ゼロ終了すべきです");
    assert!(
        bad_node_stderr.contains("細分化型の条件を満たしません"),
        "unexpected node stderr: {bad_node_stderr}"
    );
}
