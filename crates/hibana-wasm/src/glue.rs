//! WASM 実行ランナー（`main` 用 ESM）およびライブラリモード（ABI JSON・JS 接続コード・`.d.mts` 型定義）生成。

use crate::layout::FAILURE_OFFSET;
use hibana_core::FnId;

/// WASM ライブラリ境界で受け渡し可能な型スキーマ（ABI JSON / JS グルー / `.d.mts` 出力用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WasmBoundaryType {
    Unit,
    Bool,
    IntU8,
    Int32,
    Int,
    Float,
    Str,
    Vec(Box<WasmBoundaryType>),
    Struct {
        ctor_id: u32,
        fields: Vec<(String, WasmBoundaryType)>,
    },
    Result {
        ok_ctor_id: u32,
        ok: Box<WasmBoundaryType>,
        err_ctor_id: u32,
        err: Box<WasmBoundaryType>,
    },
}

/// ライブラリモードで公開する 1 関数の仕様。
#[derive(Debug, Clone)]
pub struct WasmExportSpec {
    pub name: String,
    pub core_fn_id: FnId,
    pub params: Vec<WasmBoundaryType>,
    pub ret: WasmBoundaryType,
}

/// ライブラリモードの出力成果物一式。
#[derive(Debug, Clone)]
pub struct WasmLibraryArtifact {
    pub wasm_bytes: Vec<u8>,
    pub abi_json: String,
    pub js_glue: String,
    pub dts: String,
}

impl WasmBoundaryType {
    pub fn to_abi_json(&self) -> String {
        match self {
            Self::Unit => "\"unit\"".into(),
            Self::Bool => "\"bool\"".into(),
            Self::IntU8 => "\"u8\"".into(),
            Self::Int32 => "\"i32\"".into(),
            Self::Int => "\"int\"".into(),
            Self::Float => "\"float\"".into(),
            Self::Str => "\"String\"".into(),
            Self::Vec(inner) => format!("{{\"vec\":{}}}", inner.to_abi_json()),
            Self::Struct { ctor_id, fields } => {
                let fs: Vec<String> = fields
                    .iter()
                    .map(|(k, t)| format!("[{},{}]", json_str(k), t.to_abi_json()))
                    .collect();
                format!("{{\"ctor\":{ctor_id},\"fields\":[{}]}}", fs.join(","))
            }
            Self::Result {
                ok_ctor_id,
                ok,
                err_ctor_id,
                err,
            } => format!(
                "{{\"result\":[[{},{}],[{},{}]]}}",
                ok_ctor_id,
                ok.to_abi_json(),
                err_ctor_id,
                err.to_abi_json()
            ),
        }
    }

    pub fn to_ts_type(&self) -> String {
        match self {
            Self::Unit => "undefined".into(),
            Self::Bool => "boolean".into(),
            Self::IntU8 | Self::Int32 | Self::Int | Self::Float => "number".into(),
            Self::Str => "string".into(),
            Self::Vec(inner) => format!("Array<{}>", inner.to_ts_type()),
            Self::Struct { fields, .. } => {
                if fields.is_empty() {
                    "Record<string, never>".into()
                } else {
                    let fs: Vec<String> = fields
                        .iter()
                        .map(|(k, t)| format!("{}: {};", json_str(k), t.to_ts_type()))
                        .collect();
                    format!("{{ {} }}", fs.join(" "))
                }
            }
            Self::Result { ok, err, .. } => format!(
                "{{ ok: true; value: {} }} | {{ ok: false; error: {} }}",
                ok.to_ts_type(),
                err.to_ts_type()
            ),
        }
    }
}

pub fn build_abi_json(exports: &[WasmExportSpec]) -> String {
    let exps: Vec<String> = exports
        .iter()
        .map(|e| {
            let ps: Vec<String> = e.params.iter().map(WasmBoundaryType::to_abi_json).collect();
            format!(
                "[{},[{}],{}]",
                json_str(&e.name),
                ps.join(","),
                e.ret.to_abi_json()
            )
        })
        .collect();
    format!(
        "{{\"exports\":[{}],\"imports\":[],\"failure_offset\":{}}}",
        exps.join(","),
        FAILURE_OFFSET
    )
}

/// `main` を持つ `.wasm` バイナリを Node.js で直接実行する ESM ランナーコードを生成する。
pub fn emit_wasm_main_runner_mjs(wasm_rel_path: &str) -> String {
    format!(
        r#"import {{ readFileSync }} from "node:fs";
{COMMON_JS_HELPERS}
const wasmBytes = readFileSync(new URL({path_lit}, import.meta.url));
let memoryRef = null;
const hostImports = $makeHibanaImports(() => memoryRef, {{}});
const {{ instance }} = await WebAssembly.instantiate(wasmBytes, {{ hibana: hostImports }});
memoryRef = instance.exports.memory;
memoryRef.__alloc = instance.exports.__hibana_alloc;
try {{
  instance.exports.main();
}} catch (e) {{
  const errText = $extractFailure(memoryRef, {fail_off}, e);
  console.error(errText);
  process.exitCode = 1;
}}
"#,
        path_lit = json_str(wasm_rel_path),
        fail_off = FAILURE_OFFSET,
    )
}

/// ライブラリモード用の JS 接続モジュール（`.mjs`）を生成する。
pub fn build_library_js_glue(abi_json: &str) -> String {
    format!(
        r#"const abi = {abi_json};
{COMMON_JS_HELPERS}

function $encodeVal(val, schema, getMem, alloc) {{
  if (schema === "unit") {{
    if (val !== undefined) throw new TypeError("unit は undefined が必要");
    return 0;
  }}
  if (schema === "bool") {{
    if (typeof val !== "boolean") throw new TypeError("真偽値が必要");
    return val ? 1 : 0;
  }}
  if (schema === "u8") {{
    const n = typeof val === "bigint" ? Number(val) : val;
    if (typeof n !== "number" || !Number.isInteger(n) || n < 0 || n > 255) throw new RangeError("0..=255 の整数が必要");
    return BigInt(n);
  }}
  if (schema === "i32") {{
    const n = typeof val === "bigint" ? Number(val) : val;
    if (typeof n !== "number" || !Number.isInteger(n) || n < -2147483648 || n > 2147483647) throw new RangeError("i32 範囲の整数が必要");
    return BigInt(n);
  }}
  if (schema === "int") {{
    if (typeof val === "bigint") {{
      if (val < -9223372036854775808n || val > 9223372036854775807n) throw new RangeError("オーバーフロー");
      return val;
    }}
    if (typeof val !== "number" || !Number.isSafeInteger(val)) throw new TypeError("安全な整数が必要");
    return BigInt(val === 0 ? 0 : val);
  }}
  if (schema === "float") {{
    if (typeof val !== "number" || !Number.isFinite(val)) throw new TypeError("有限な float が必要");
    return val;
  }}
  if (schema === "String") {{
    if (typeof val !== "string") throw new TypeError("文字列が必要");
    return $writeStr(val, getMem, alloc);
  }}
  if (schema && typeof schema === "object" && "vec" in schema) {{
    if (!Array.isArray(val)) throw new TypeError("配列が必要");
    const elemSchema = schema.vec;
    const stride = elemSchema === "u8" ? 1 : ((elemSchema === "int" || elemSchema === "float") ? 8 : 4);
    const encoded = val.map((el) => $encodeVal(el, elemSchema, getMem, alloc));
    const nbuf = alloc(8 + val.length * stride);
    const hdr = alloc(16);
    const dv = new DataView(getMem().buffer);
    dv.setUint32(nbuf, val.length, true);
    dv.setUint32(nbuf + 4, 0, true);
    dv.setUint32(hdr, val.length, true);
    dv.setUint32(hdr + 4, val.length, true);
    dv.setUint32(hdr + 8, nbuf, true);
    dv.setUint32(hdr + 12, 0, true);
    for (let i = 0; i < encoded.length; i++) {{
      const off = nbuf + 8 + i * stride;
      if (elemSchema === "u8") dv.setUint8(off, Number(encoded[i]));
      else if (elemSchema === "i32") dv.setInt32(off, Number(encoded[i]), true);
      else if (elemSchema === "int") dv.setBigInt64(off, BigInt(encoded[i]), true);
      else if (elemSchema === "float") dv.setFloat64(off, encoded[i], true);
      else dv.setInt32(off, Number(encoded[i]), true);
    }}
    return hdr;
  }}
  if (schema && typeof schema === "object" && "fields" in schema) {{
    if (val === null || typeof val !== "object" || Array.isArray(val)) throw new TypeError("オブジェクトが必要");
    const encFields = schema.fields.map(([fname, fschema]) => {{
      if (!(fname in val)) throw new TypeError("フィールドが必要: " + fname);
      return [fschema, $encodeVal(val[fname], fschema, getMem, alloc)];
    }});
    const ptr = alloc(Math.max(1, encFields.length) * 8);
    const dv = new DataView(getMem().buffer);
    for (let i = 0; i < encFields.length; i++) {{
      const [fs, fv] = encFields[i];
      const off = ptr + i * 8;
      if (fs === "float") dv.setFloat64(off, fv, true);
      else dv.setBigInt64(off, BigInt(fv), true);
    }}
    return ptr;
  }}
  throw new TypeError("未対応の境界型");
}}

function $decodeSlot8(dv, mem, off, schema) {{
  if (schema === "int" || schema === "i32" || schema === "u8") return $bigToSafeNum(dv.getBigInt64(off, true));
  if (schema === "float") return dv.getFloat64(off, true);
  const raw32 = dv.getInt32(off, true);
  return $decodeVal(raw32, schema, mem);
}}

function $bigToSafeNum(b) {{
  if (b >= -9007199254740991n && b <= 9007199254740991n) return Number(b);
  return b;
}}

function $decodeVal(raw, schema, mem) {{
  if (schema === "unit") return undefined;
  if (schema === "bool") return raw !== 0;
  if (schema === "int" || schema === "i32" || schema === "u8") return typeof raw === "bigint" ? $bigToSafeNum(raw) : raw;
  if (schema === "float") return raw;
  const dv = new DataView(mem.buffer);
  if (schema === "String") return $readStr(mem, raw);
  if (schema && typeof schema === "object" && "vec" in schema) {{
    const elemSchema = schema.vec;
    const len = dv.getUint32(raw, true);
    const bufPtr = dv.getUint32(raw + 8, true);
    const stride = elemSchema === "u8" ? 1 : ((elemSchema === "int" || elemSchema === "float") ? 8 : 4);
    const out = [];
    for (let i = 0; i < len; i++) {{
      const off = bufPtr + 8 + i * stride;
      if (elemSchema === "u8") out.push(dv.getUint8(off));
      else if (elemSchema === "i32") out.push(dv.getInt32(off, true));
      else if (elemSchema === "int") out.push($bigToSafeNum(dv.getBigInt64(off, true)));
      else if (elemSchema === "float") out.push(dv.getFloat64(off, true));
      else out.push($decodeVal(dv.getInt32(off, true), elemSchema, mem));
    }}
    return out;
  }}
  if (schema && typeof schema === "object" && "fields" in schema) {{
    const obj = {{}};
    schema.fields.forEach(([fname, fschema], i) => {{
      obj[fname] = $decodeSlot8(dv, mem, raw + i * 8, fschema);
    }});
    return obj;
  }}
  if (schema && typeof schema === "object" && "result" in schema) {{
    const tag = dv.getInt32(raw, true);
    const okSchema = schema.result[0][1];
    const errSchema = schema.result[1][1];
    if (tag === 0) return {{ ok: true, value: $decodeSlot8(dv, mem, raw + 8, okSchema) }};
    return {{ ok: false, error: $decodeSlot8(dv, mem, raw + 8, errSchema) }};
  }}
  return raw;
}}

export async function instantiate(bytes, imports = {{}}) {{
  let memoryRef = null;
  const hostImports = $makeHibanaImports(() => memoryRef, imports);
  const wasmImports = {{ ...imports, hibana: hostImports }};
  const instantiated = bytes instanceof WebAssembly.Module
    ? await WebAssembly.instantiate(bytes, wasmImports)
    : (await WebAssembly.instantiate(bytes, wasmImports)).instance;
  memoryRef = instantiated.exports.memory;
  memoryRef.__alloc = instantiated.exports.__hibana_alloc;
  const alloc = instantiated.exports.__hibana_alloc;
  const reset = instantiated.exports.__hibana_reset;
  let active = false;
  const api = Object.create(null);

  for (const [fnName, paramSchemas, retSchema] of abi.exports) {{
    const rawFn = instantiated.exports[fnName];
    api[fnName] = (...args) => {{
      if (active) throw new Error("同じ WASM インスタンスへ再入できない");
      if (args.length !== paramSchemas.length) throw new TypeError("引数の数が違う");
      active = true;
      try {{
        reset?.();
        const wasmArgs = paramSchemas.map((s, idx) => $encodeVal(args[idx], s, () => memoryRef, alloc));
        const res = rawFn(...wasmArgs);
        return $decodeVal(res, retSchema, memoryRef);
      }} catch (e) {{
        if (e instanceof WebAssembly.RuntimeError && memoryRef) {{
          throw new Error($extractFailure(memoryRef, abi.failure_offset, e));
        }}
        throw e;
      }} finally {{
        reset?.();
        active = false;
      }}
    }};
  }}
  return api;
}}
"#
    )
}

/// ライブラリモード用の TypeScript 型定義（`.d.mts`）を生成する。
pub fn build_library_dts(exports: &[WasmExportSpec]) -> String {
    let mut methods = Vec::with_capacity(exports.len());
    for exp in exports {
        let params: Vec<String> = exp
            .params
            .iter()
            .enumerate()
            .map(|(i, t)| format!("arg{i}: {}", t.to_ts_type()))
            .collect();
        methods.push(format!(
            "  {}: ({}) => {};",
            json_str(&exp.name),
            params.join(", "),
            exp.ret.to_ts_type()
        ));
    }
    let body = if methods.is_empty() {
        "{}".to_string()
    } else {
        format!("{{\n{}\n}}", methods.join("\n"))
    };
    format!(
        r#"export type Imports = WebAssembly.Imports & {{
  hibana?: {{
    print?: (message: string) => void;
    error?: (message: string) => void;
  }};
}};

export function instantiate(
  bytes: BufferSource | WebAssembly.Module,
  imports?: Imports
): Promise<{body}>;
"#
    )
}

const COMMON_JS_HELPERS: &str = r#"const $utf8Dec = new TextDecoder("utf-8");
const $utf8Enc = new TextEncoder();

function $numstr(v) {
  if (Object.is(v, -0)) return "-0";
  const s = String(v);
  if (!s.includes("e") && !s.includes("E")) return s;
  const [mantissa, exponent] = s.toLowerCase().split("e");
  const sign = v < 0 ? "-" : "";
  const m = mantissa.replace("-", "");
  const digits = m.replace(".", "");
  const point = (m.includes(".") ? m.indexOf(".") : m.length) + (+exponent);
  if (point <= 0) return sign + "0." + "0".repeat(-point) + digits;
  if (point >= digits.length) return sign + digits + "0".repeat(point - digits.length);
  return sign + digits.slice(0, point) + "." + digits.slice(point);
}

function $readStr(mem, ptr) {
  const dv = new DataView(mem.buffer);
  const len = dv.getUint32(ptr, true);
  return $utf8Dec.decode(new Uint8Array(mem.buffer, ptr + 4, len));
}

function $writeStr(str, getMem, alloc) {
  const bytes = $utf8Enc.encode(str);
  const ptr = alloc(4 + bytes.length);
  const mem = getMem();
  new DataView(mem.buffer).setUint32(ptr, bytes.length, true);
  new Uint8Array(mem.buffer).set(bytes, ptr + 4);
  return ptr;
}

function $extractFailure(mem, failOffset, fallbackErr) {
  if (mem) {
    const dv = new DataView(mem.buffer);
    const msgPtr = dv.getUint32(failOffset, true);
    const line = dv.getUint32(failOffset + 4, true);
    if (msgPtr !== 0) {
      dv.setUint32(failOffset, 0, true);
      dv.setUint32(failOffset + 4, 0, true);
      const msg = $readStr(mem, msgPtr);
      return line > 0 ? ("実行時エラー: 行 " + line + ": " + msg) : ("実行時エラー: " + msg);
    }
  }
  return "実行時エラー: " + (fallbackErr && fallbackErr.message ? fallbackErr.message : String(fallbackErr));
}

function $makeHibanaImports(getMem, userImports) {
  let stdoutBuf = "";
  let stderrBuf = "";
  return {
    write(fd, ptr, len) {
      const mem = getMem();
      const chunk = $utf8Dec.decode(new Uint8Array(mem.buffer, ptr, len));
      if (fd === 2) {
        if (userImports?.hibana?.error) {
          stderrBuf += chunk;
          let nl;
          while ((nl = stderrBuf.indexOf("\n")) !== -1) {
            userImports.hibana.error(stderrBuf.slice(0, nl));
            stderrBuf = stderrBuf.slice(nl + 1);
          }
        } else if (typeof process !== "undefined" && process.stderr) {
          process.stderr.write(chunk);
        } else {
          console.error(chunk);
        }
      } else {
        if (userImports?.hibana?.print) {
          stdoutBuf += chunk;
          let nl;
          while ((nl = stdoutBuf.indexOf("\n")) !== -1) {
            userImports.hibana.print(stdoutBuf.slice(0, nl));
            stdoutBuf = stdoutBuf.slice(nl + 1);
          }
        } else if (typeof process !== "undefined" && process.stdout) {
          process.stdout.write(chunk);
        } else {
          console.log(chunk);
        }
      }
    },
    fpow(a, b) {
      return a ** b;
    },
    frem(a, b) {
      return a % b;
    },
    ffmt(x) {
      const mem = getMem();
      const s = $numstr(x);
      // Use exported __hibana_alloc via closure bound through memory owner or bump global at [8]
      const bytes = $utf8Enc.encode(s);
      const ptr = mem.__alloc(4 + bytes.length);
      new DataView(mem.buffer).setUint32(ptr, bytes.length, true);
      new Uint8Array(mem.buffer).set(bytes, ptr + 4);
      return ptr;
    },
  };
}"#;

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
