use hibana::{BuildTarget, render_instructions, write_artifact_file};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process;

const USAGE: &str = "\
使い方:
  hibana <ファイル.hb> [プログラム引数...]
  hibana check <ファイル.hb|ファイル.sql...>
  hibana verify <パス...> [--strict]
  hibana build <ファイル.hb> [--target <js|wasm|native|linux-x64|windows-x64>] [--exports <fn1,fn2>] [-o <出力先|->]
  hibana test <ファイル.hb...>
  hibana fmt <ファイル.hb...>
  hibana lsp
  hibana instruction [syntax|refine|verify|effects|macros|stdlib|sql|targets|lsp|all|--list|--skill-md]";

const DRIVER_STACK_BYTES: usize = 16 * 1024 * 1024;

fn main() {
    let handle = std::thread::Builder::new()
        .name("hibana-driver".into())
        .stack_size(DRIVER_STACK_BYTES)
        .spawn(run_cli_driver)
        .expect("hibana ドライバスレッドを起動できません");
    if let Err(payload) = handle.join() {
        std::panic::resume_unwind(payload);
    }
}

fn run_cli_driver() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if matches!(flag.as_str(), "-h" | "--help") => {
            println!("{USAGE}");
        }
        [flag] if matches!(flag.as_str(), "-V" | "--version") => {
            println!("hibana {}", env!("CARGO_PKG_VERSION"));
        }
        [cmd, topics @ ..] if matches!(cmd.as_str(), "instruction" | "instructions") => {
            run_instruction_cmd(topics);
        }
        [cmd] if cmd == "lsp" => {
            process::exit(hibana::lsp::run_stdio_server());
        }
        [path, prog_args @ ..]
            if !path.starts_with('-')
                && !matches!(
                    path.as_str(),
                    "check"
                        | "verify"
                        | "build"
                        | "test"
                        | "fmt"
                        | "lsp"
                        | "instruction"
                        | "instructions"
                ) =>
        {
            run_eval(path, prog_args);
        }
        [cmd, paths @ ..] if cmd == "check" && !paths.is_empty() => run_check_cmd(paths),
        [cmd, args @ ..] if cmd == "verify" && !args.is_empty() => run_verify_cmd(args),
        [cmd, rest @ ..] if cmd == "build" && !rest.is_empty() => run_build_cmd(rest),
        [cmd, paths @ ..] if cmd == "test" && !paths.is_empty() => run_tests_cmd(paths),
        [cmd, paths @ ..] if cmd == "fmt" && !paths.is_empty() => run_fmt_cmd(paths),
        _ => print_usage_and_exit(),
    }
}

fn print_usage_and_exit() -> ! {
    eprintln!("{USAGE}");
    process::exit(2);
}

fn run_instruction_cmd(topics: &[String]) {
    match render_instructions(topics) {
        Ok(doc) => print!("{doc}"),
        Err(e) => {
            eprintln!("エラー: {e}");
            process::exit(2);
        }
    }
}

fn read_source(path: &str) -> String {
    match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("ファイルを読めません ({path}): {e}");
            process::exit(1);
        }
    }
}

fn run_eval(path: &str, prog_args: &[String]) {
    let file_path = Path::new(path);
    let base_dir = file_path.parent();
    // スクリプト実行時の相対パス引数（例: `hibana src/main.hb examples/foo.txt`）が
    // カレントディレクトリ基準でも正しく解決されるよう、prog_args 実行時（非空）は None（CWD）を優先し、
    // ただし `use` および `.spec.hb` 自動解決のために `file_path` を `eval_file_with_host` に渡す
    let host = hibana::default_host_externs_with_args(
        if prog_args.is_empty() { base_dir } else { None },
        prog_args,
    );
    match hibana::eval_file_with_host(file_path, &host) {
        Ok(out) => {
            eprint!("{}", out.stderr);
            print!("{}", out.stdout);
            if let Some(code) = out.exit_code {
                process::exit(code);
            }
        }
        Err(e) => {
            eprintln!("エラー: {e}");
            process::exit(1);
        }
    }
}

fn run_check_cmd(paths: &[String]) {
    for path in paths {
        if let Err(e) = hibana::check_file(Path::new(path)) {
            eprintln!("{path}: {e}");
            process::exit(1);
        }
    }
}

fn run_verify_cmd(args: &[String]) {
    let mut strict = false;
    let mut paths = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--strict" => strict = true,
            a if a.starts_with('-') => print_usage_and_exit(),
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    if paths.is_empty() {
        print_usage_and_exit();
    }
    match hibana::verify_paths(&paths, strict) {
        Ok(summary) => {
            let ms = summary.elapsed.as_secs_f64() * 1000.0;
            println!(
                "検証完了: {} ファイル中 {} 件の verify を証明しました ({:.1} ms)",
                summary.file_count, summary.verified_count, ms
            );
        }
        Err(e) => {
            eprintln!("証明エラー: {e}");
            process::exit(1);
        }
    }
}

fn run_build_cmd(args: &[String]) {
    let mut input: Option<&str> = None;
    let mut target_str: Option<&str> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut exports_csv: Option<&str> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--target" | "-t" => {
                let Some(val) = args.get(i + 1) else {
                    print_usage_and_exit();
                };
                target_str = Some(val.as_str());
                i += 2;
            }
            "-o" | "--out" => {
                let Some(val) = args.get(i + 1) else {
                    print_usage_and_exit();
                };
                out_path = Some(PathBuf::from(val));
                i += 2;
            }
            "--exports" => {
                let Some(val) = args.get(i + 1) else {
                    print_usage_and_exit();
                };
                exports_csv = Some(val.as_str());
                i += 2;
            }
            arg if !arg.starts_with('-') && input.is_none() => {
                input = Some(arg);
                i += 1;
            }
            _ => print_usage_and_exit(),
        }
    }

    let Some(in_str) = input else {
        print_usage_and_exit();
    };
    let in_path = Path::new(in_str);
    let target = match target_str {
        Some(t) => match BuildTarget::parse(t) {
            Ok(bt) => bt,
            Err(e) => {
                eprintln!("エラー: {e}");
                process::exit(1);
            }
        },
        None => BuildTarget::host_native(),
    };
    let stdout_requested = out_path.as_deref() == Some(Path::new("-"));
    let final_out = out_path.unwrap_or_else(|| target.default_output_path(in_path));

    if let Some(csv) = exports_csv {
        if target != BuildTarget::Wasm || stdout_requested {
            eprintln!("エラー: --exports はファイル出力の --target wasm でのみ指定できます");
            process::exit(1);
        }
        let exp_list: Vec<&str> = csv
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let art = match hibana::compile_wasm_library_file(in_path, &exp_list) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("コンパイルエラー: {e}");
                process::exit(1);
            }
        };
        if let Err(e) = write_artifact_file(&final_out, &art.wasm_bytes, false) {
            eprintln!("{e}");
            process::exit(1);
        }
        let _ = write_artifact_file(
            &final_out.with_extension("mjs"),
            art.js_glue.as_bytes(),
            false,
        );
        let _ = write_artifact_file(
            &final_out.with_extension("d.mts"),
            art.dts.as_bytes(),
            false,
        );
        let _ = write_artifact_file(
            &final_out.with_extension("abi.json"),
            art.abi_json.as_bytes(),
            false,
        );
        return;
    }

    let bytes = match hibana::build_file_for_target(in_path, target) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("コンパイルエラー: {e}");
            process::exit(1);
        }
    };
    if stdout_requested {
        if let Err(e) = io::stdout().write_all(&bytes) {
            eprintln!("標準出力への書き込みに失敗しました: {e}");
            process::exit(1);
        }
        return;
    }
    if let Err(e) = write_artifact_file(&final_out, &bytes, target.is_unix_executable()) {
        eprintln!("{e}");
        process::exit(1);
    }
}

fn run_tests_cmd(paths: &[String]) {
    let mut total = 0usize;
    let mut passed = 0usize;
    for path in paths {
        let summary = match hibana::run_tests_file(Path::new(path)) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{path}: {e}");
                process::exit(1);
            }
        };
        total += summary.total;
        passed += summary.passed;
        for case in &summary.cases {
            print!("{}", case.stdout);
            if let Some(err) = &case.error {
                println!("失敗 {}", case.name);
                eprintln!("  {err}");
            } else {
                println!("ok   {}", case.name);
            }
        }
    }
    println!("{total} 件中 {passed} 件が成功");
    if passed < total {
        process::exit(1);
    }
}

fn run_fmt_cmd(paths: &[String]) {
    for path in paths {
        let src = read_source(path);
        let formatted = match hibana::format_source(&src) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("{path}: {e}");
                process::exit(1);
            }
        };
        if formatted != src
            && let Err(e) = fs::write(path, formatted)
        {
            eprintln!("ファイルを書き込めません ({path}): {e}");
            process::exit(1);
        }
    }
}
