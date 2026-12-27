//! `hibana build` ターゲット解決とホスト環境ケイパビリティ（`std::build::Build`, `std::fs::Fs`, `std::env::Env`, `std::http::Http`）実装。

use crate::net::{HttpRequest, send_http};
use hibana_eval::{HostEffectOutcome, HostExterns, HostValue};
use hibana_native::TargetOs;
use hibana_span::{Error, R};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// `hibana build` および `std::build::compile` がサポートする出力ターゲット。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildTarget {
    Js,
    Wasm,
    LinuxX64,
    WindowsX64,
}

impl BuildTarget {
    /// ホスト OS に対応する既定ネイティブターゲット。
    pub fn host_native() -> Self {
        if cfg!(target_os = "windows") {
            Self::WindowsX64
        } else {
            Self::LinuxX64
        }
    }

    /// CLI `--target` または `build::compile(path, target)` のターゲット名を解釈する。
    pub fn parse(name: &str) -> R<Self> {
        match name {
            "js" => Ok(Self::Js),
            "wasm" => Ok(Self::Wasm),
            "native" => Ok(Self::host_native()),
            "linux-x64" | "elf-x64" => Ok(Self::LinuxX64),
            "windows-x64" | "pe-x64" | "win-x64" => Ok(Self::WindowsX64),
            other => Err(Error::new(format!(
                "未知のビルドターゲットです: {other}（対応: js, wasm, native, linux-x64, windows-x64）"
            ))),
        }
    }

    /// `-o` 省略時に入力 `.hb` パスから導出する既定の出力ファイルパス。
    pub fn default_output_path(self, input_path: &Path) -> PathBuf {
        match self {
            Self::Js => input_path.with_extension("mjs"),
            Self::Wasm => input_path.with_extension("wasm"),
            Self::LinuxX64 => input_path.with_extension(""),
            Self::WindowsX64 => input_path.with_extension("exe"),
        }
    }

    /// 実行可能権限ビット（Unix `0o755`）を付与すべきターゲットか。
    pub fn is_unix_executable(self) -> bool {
        matches!(self, Self::LinuxX64)
    }
}

/// ソース文字列と基準ディレクトリを指定ターゲットの成果物バイト列へコンパイルする。
pub fn build_source_for_target(
    src: &str,
    base_dir: Option<&Path>,
    target: BuildTarget,
) -> R<Vec<u8>> {
    match target {
        BuildTarget::Js => crate::to_js_with_dir(src, base_dir).map(String::into_bytes),
        BuildTarget::Wasm => crate::to_wasm_with_dir(src, base_dir),
        BuildTarget::LinuxX64 => crate::to_native_with_dir(src, base_dir, TargetOs::LinuxX64),
        BuildTarget::WindowsX64 => crate::to_native_with_dir(src, base_dir, TargetOs::WindowsX64),
    }
}

/// 指定 `.hb` ファイルを指定ターゲットの成果物バイト列へコンパイルする（同ディレクトリの `<stem>.spec.hb` 自動適用）。
pub fn build_file_for_target(input_path: &Path, target: BuildTarget) -> R<Vec<u8>> {
    match target {
        BuildTarget::Js => crate::to_js_file(input_path).map(String::into_bytes),
        BuildTarget::Wasm => crate::to_wasm_file(input_path),
        BuildTarget::LinuxX64 => crate::to_native_file(input_path, TargetOs::LinuxX64),
        BuildTarget::WindowsX64 => crate::to_native_file(input_path, TargetOs::WindowsX64),
    }
}

/// 親ディレクトリを必要に応じて作成してバイト列を書き込み、`executable == true` なら Unix 実行権限を付与する。
pub fn write_artifact_file(out_path: &Path, bytes: &[u8], executable: bool) -> Result<(), String> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("ディレクトリを作成できません ({}): {e}", parent.display()))?;
    }
    fs::write(out_path, bytes)
        .map_err(|e| format!("ファイルを書き込めません ({}): {e}", out_path.display()))?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o755);
        fs::set_permissions(out_path, perms)
            .map_err(|e| format!("実行権限を設定できません ({}): {e}", out_path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(())
}

/// `hibana <script.hb>` および `hibana test` 実行時にホストが基底提供する `Build` / `Fs` / `Env` ケイパビリティ実装。
/// スクリプト側で `with Build(...)` / `with Fs(...)` / `with Env(...)` を被せた場合は動的ハンドラが優先される。
pub fn default_host_externs(base_dir: Option<&Path>) -> HostExterns {
    default_host_externs_with_args(base_dir, &[])
}

/// CLI 引数 `prog_args` 付きでホスト `Build` / `Fs` / `Env` ケイパビリティを構築する。
pub fn default_host_externs_with_args(
    base_dir: Option<&Path>,
    prog_args: &[String],
) -> HostExterns {
    let mut host = HostExterns::new();
    let root = base_dir.map(Path::to_path_buf);

    let captured_args: Vec<String> = prog_args.to_vec();
    host.register_effect("Env::args", move |args| {
        if !args.is_empty() {
            return Err("Env::args は引数を取りません".into());
        }
        Ok(HostValue::Vec(
            captured_args.iter().cloned().map(HostValue::Str).collect(),
        ))
    });

    host.register_effect("Env::var", |args| {
        let [HostValue::Str(key)] = args else {
            return Err("Env::var には (String) が必要です".into());
        };
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            return Ok(host_option_none());
        }
        match std::env::var(key) {
            Ok(val) => Ok(host_option_some(HostValue::Str(val))),
            Err(_) => Ok(host_option_none()),
        }
    });

    host.register_effect_outcome("Env::exit", |args| {
        let [HostValue::Int(code)] = args else {
            return Err("Env::exit には (int) が必要です".into());
        };
        Ok(HostEffectOutcome::Exit((*code & 0xFF) as i32))
    });

    let root_compile = root.clone();
    host.register_effect("Build::compile", move |args| {
        let [HostValue::Str(rel_path), HostValue::Str(target_name)] = args else {
            return Err("Build::compile には (String, String) が必要です".into());
        };
        let target = BuildTarget::parse(target_name).map_err(|e| e.to_string())?;
        let full_path = resolve_rel(root_compile.as_deref(), rel_path);
        let bytes = build_file_for_target(&full_path, target).map_err(|e| e.to_string())?;
        Ok(bytes_to_host_vec(&bytes))
    });

    let root_wasm = root.clone();
    host.register_effect("Build::compile_wasm", move |args| {
        let [HostValue::Str(rel_path), HostValue::Vec(raw_exports)] = args else {
            return Err("Build::compile_wasm には (String, Vec<String>) が必要です".into());
        };
        let mut exp_names = Vec::with_capacity(raw_exports.len());
        for item in raw_exports {
            let HostValue::Str(s) = item else {
                return Err("exports の要素は String が必要です".into());
            };
            exp_names.push(s.as_str());
        }
        let full_path = resolve_rel(root_wasm.as_deref(), rel_path);
        let art =
            crate::compile_wasm_library_file(&full_path, &exp_names).map_err(|e| e.to_string())?;
        Ok(HostValue::Struct(vec![
            ("first".into(), bytes_to_host_vec(&art.wasm_bytes)),
            ("second".into(), HostValue::Str(art.abi_json)),
        ]))
    });

    let root_exec = root.clone();
    host.register_effect("Build::write_executable", move |args| {
        let [HostValue::Str(rel_path), HostValue::Vec(raw_bytes)] = args else {
            return Err("Build::write_executable には (String, Vec<int>) が必要です".into());
        };
        let bytes = host_vec_to_bytes(raw_bytes)?;
        let out_path = resolve_rel(root_exec.as_deref(), rel_path);
        write_artifact_file(&out_path, &bytes, true)?;
        Ok(HostValue::Unit)
    });

    let root_fs_bytes = root.clone();
    host.register_effect("Fs::write_bytes", move |args| {
        let [HostValue::Str(rel_path), HostValue::Vec(raw_bytes)] = args else {
            return Err("Fs::write_bytes には (String, Vec<int>) が必要です".into());
        };
        let bytes = match host_vec_to_bytes(raw_bytes) {
            Ok(b) => b,
            Err(msg) => return Ok(host_result_err(msg)),
        };
        let out_path = resolve_rel(root_fs_bytes.as_deref(), rel_path);
        match write_artifact_file(&out_path, &bytes, false) {
            Ok(()) => Ok(host_result_ok(HostValue::Unit)),
            Err(msg) => Ok(host_result_err(msg)),
        }
    });

    let root_fs_read_bytes = root.clone();
    host.register_effect("Fs::read_bytes", move |args| {
        let [HostValue::Str(rel_path)] = args else {
            return Err("Fs::read_bytes には (String) が必要です".into());
        };
        if rel_path == "-" {
            let mut buf = Vec::new();
            return match io::stdin().read_to_end(&mut buf) {
                Ok(_) => Ok(host_result_ok(bytes_to_host_vec(&buf))),
                Err(e) => Ok(host_result_err(format!("標準入力を読めません: {e}"))),
            };
        }
        let in_path = resolve_rel(root_fs_read_bytes.as_deref(), rel_path);
        match fs::read(&in_path) {
            Ok(bytes) => Ok(host_result_ok(bytes_to_host_vec(&bytes))),
            Err(e) => Ok(host_result_err(format!(
                "ファイルを読めません ({}): {e}",
                in_path.display()
            ))),
        }
    });

    let root_fs_exists = root.clone();
    host.register_effect("Fs::exists", move |args| {
        let [HostValue::Str(rel_path)] = args else {
            return Err("Fs::exists には (String) が必要です".into());
        };
        let path = resolve_rel(root_fs_exists.as_deref(), rel_path);
        Ok(HostValue::Bool(path.exists()))
    });

    let root_fs_read = root.clone();
    host.register_effect("Fs::read_text", move |args| {
        let [HostValue::Str(rel_path)] = args else {
            return Err("Fs::read_text には (String) が必要です".into());
        };
        if rel_path == "-" {
            let mut buf = String::new();
            return match io::stdin().read_to_string(&mut buf) {
                Ok(_) => Ok(host_result_ok(HostValue::Str(buf))),
                Err(e) => Ok(host_result_err(format!("標準入力を読めません: {e}"))),
            };
        }
        let in_path = resolve_rel(root_fs_read.as_deref(), rel_path);
        match fs::read_to_string(&in_path) {
            Ok(text) => Ok(host_result_ok(HostValue::Str(text))),
            Err(e) => Ok(host_result_err(format!(
                "ファイルを読めません ({}): {e}",
                in_path.display()
            ))),
        }
    });

    let root_fs_write = root;
    host.register_effect("Fs::write_text", move |args| {
        let [HostValue::Str(rel_path), HostValue::Str(text)] = args else {
            return Err("Fs::write_text には (String, String) が必要です".into());
        };
        let out_path = resolve_rel(root_fs_write.as_deref(), rel_path);
        match write_artifact_file(&out_path, text.as_bytes(), false) {
            Ok(()) => Ok(host_result_ok(HostValue::Unit)),
            Err(msg) => Ok(host_result_err(msg)),
        }
    });

    host.register_effect("Http::send", |args| {
        let [req_val] = args else {
            return Err("Http::send には (Request) が必要です".into());
        };
        let req = match host_to_http_request(req_val) {
            Ok(r) => r,
            Err(msg) => return Ok(host_result_err(msg)),
        };
        match send_http(&req) {
            Ok(resp) => Ok(host_result_ok(http_response_to_host(resp))),
            Err(msg) => Ok(host_result_err(msg)),
        }
    });

    host
}

fn struct_field<'a>(
    entries: &'a [(String, HostValue)],
    name: &str,
) -> Result<&'a HostValue, String> {
    entries
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v)
        .ok_or_else(|| format!("Request のフィールド `{name}` が見つかりません"))
}

fn host_to_http_request(val: &HostValue) -> Result<HttpRequest, String> {
    let HostValue::Struct(entries) = val else {
        return Err("Http::send の引数は Request 構造体が必要です".into());
    };
    let method = match struct_field(entries, "method")? {
        HostValue::Enum { variant_index, .. } => match variant_index {
            0 => "GET",
            1 => "HEAD",
            2 => "POST",
            3 => "PUT",
            4 => "DELETE",
            5 => "PATCH",
            6 => "OPTIONS",
            other => return Err(format!("未知の Method バリアントです: {other}")),
        }
        .to_string(),
        _ => return Err("Request.method は Method 列挙体が必要です".into()),
    };
    let HostValue::Str(url) = struct_field(entries, "url")? else {
        return Err("Request.url は String が必要です".into());
    };
    let HostValue::Vec(raw_headers) = struct_field(entries, "headers")? else {
        return Err("Request.headers は Vec<Header> が必要です".into());
    };
    let mut headers = Vec::with_capacity(raw_headers.len());
    for item in raw_headers {
        let HostValue::Struct(hents) = item else {
            return Err("Header 要素が構造体ではありません".into());
        };
        let HostValue::Str(hname) = struct_field(hents, "name")? else {
            return Err("Header.name は String が必要です".into());
        };
        let HostValue::Str(hval) = struct_field(hents, "value")? else {
            return Err("Header.value は String が必要です".into());
        };
        headers.push((hname.clone(), hval.clone()));
    }
    let HostValue::Vec(raw_body) = struct_field(entries, "body")? else {
        return Err("Request.body は Vec<Byte> が必要です".into());
    };
    let body = host_vec_to_bytes(raw_body)?;
    let HostValue::Int(timeout_ms) = struct_field(entries, "timeout_ms")? else {
        return Err("Request.timeout_ms は int が必要です".into());
    };
    let HostValue::Bool(follow_redirects) = struct_field(entries, "follow_redirects")? else {
        return Err("Request.follow_redirects は bool が必要です".into());
    };
    let HostValue::Int(max_redirects) = struct_field(entries, "max_redirects")? else {
        return Err("Request.max_redirects は int が必要です".into());
    };
    let HostValue::Bool(insecure_skip_verify) = struct_field(entries, "insecure_skip_verify")?
    else {
        return Err("Request.insecure_skip_verify は bool が必要です".into());
    };
    Ok(HttpRequest {
        method,
        url: url.clone(),
        headers,
        body,
        timeout_ms: (*timeout_ms).max(0) as u64,
        follow_redirects: *follow_redirects,
        max_redirects: (*max_redirects).max(0) as usize,
        insecure_skip_verify: *insecure_skip_verify,
    })
}

fn http_response_to_host(resp: crate::net::HttpResponse) -> HostValue {
    let headers = HostValue::Vec(
        resp.headers
            .into_iter()
            .map(|(name, value)| {
                HostValue::Struct(vec![
                    ("name".into(), HostValue::Str(name)),
                    ("value".into(), HostValue::Str(value)),
                ])
            })
            .collect(),
    );
    HostValue::Struct(vec![
        ("status".into(), HostValue::Int(i64::from(resp.status))),
        ("url".into(), HostValue::Str(resp.url)),
        ("headers".into(), headers),
        ("body".into(), bytes_to_host_vec(&resp.body)),
    ])
}

fn host_option_none() -> HostValue {
    HostValue::Enum {
        variant_index: 0,
        fields: Vec::new(),
    }
}

fn host_option_some(val: HostValue) -> HostValue {
    HostValue::Enum {
        variant_index: 1,
        fields: vec![val],
    }
}

fn host_result_ok(val: HostValue) -> HostValue {
    HostValue::Enum {
        variant_index: 0,
        fields: vec![val],
    }
}

fn host_result_err(msg: String) -> HostValue {
    HostValue::Enum {
        variant_index: 1,
        fields: vec![HostValue::Str(msg)],
    }
}

fn resolve_rel(base_dir: Option<&Path>, path_str: &str) -> PathBuf {
    let p = Path::new(path_str);
    if p.is_relative()
        && let Some(base) = base_dir
    {
        return base.join(p);
    }
    p.to_path_buf()
}

fn bytes_to_host_vec(bytes: &[u8]) -> HostValue {
    HostValue::Vec(
        bytes
            .iter()
            .map(|&b| HostValue::Int(i64::from(b)))
            .collect(),
    )
}

fn host_vec_to_bytes(items: &[HostValue]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let HostValue::Int(n) = item else {
            return Err("バイト列の要素は int が必要です".into());
        };
        let b = u8::try_from(*n).map_err(|_| format!("バイト値が 0..=255 の範囲外です: {n}"))?;
        out.push(b);
    }
    Ok(out)
}
