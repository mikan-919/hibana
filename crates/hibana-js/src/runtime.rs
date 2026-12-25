//! 生成 JavaScript に埋め込むランタイム補助関数群。

pub(crate) const JS_RUNTIME_PRELUDE: &str = r#""use strict";
const $I64_MIN = -9223372036854775808n;
const $I64_MAX = 9223372036854775807n;
const $I53_MIN = -9007199254740991;
const $I53_MAX = 9007199254740991;
const $I32_MIN = -2147483648;
const $I32_MAX = 2147483647;

class $RuntimeError extends Error {
  constructor(msg, line) {
    super(msg);
    this.line = line;
  }
}

class $Exit {
  constructor(id, val) {
    this.id = id;
    this.val = val;
  }
}

function $fail(msg, line) {
  throw new $RuntimeError(msg, line);
}

function $chk64(x, line) {
  if (x < $I64_MIN || x > $I64_MAX) $fail("オーバーフロー", line);
  return x;
}

function $chk53(x, line) {
  if (!Number.isSafeInteger(x)) $fail("オーバーフロー", line);
  return x === 0 ? 0 : x;
}

function $chk32(x, line) {
  if (!Number.isInteger(x) || x < $I32_MIN || x > $I32_MAX) $fail("オーバーフロー", line);
  return x === 0 ? 0 : x;
}

function $chku8(x, line) {
  if (!Number.isInteger(x) || x < 0 || x > 255) $fail("オーバーフロー", line);
  return x === 0 ? 0 : x;
}

function $chkBigToNum(x, min, max, line) {
  if (x < BigInt(min) || x > BigInt(max)) $fail("オーバーフロー", line);
  const n = Number(x);
  return n === 0 ? 0 : n;
}

function $idivNum(a, b, line) {
  if (b === 0) $fail("0 で除算した", line);
  const r = Math.trunc(a / b);
  return r === 0 ? 0 : r;
}

function $iremNum(a, b, line) {
  if (b === 0) $fail("0 で除算した", line);
  const r = a % b;
  return r === 0 ? 0 : r;
}

function $idivBig(a, b, checked, line) {
  if (b === 0n) $fail("0 で除算した", line);
  const r = a / b;
  return checked ? $chk64(r, line) : r;
}

function $iremBig(a, b, checked, line) {
  if (b === 0n) $fail("0 で除算した", line);
  const r = a % b;
  return checked ? $chk64(r, line) : r;
}

function $ipowBig(base, exp, line) {
  if (exp < 0n) $fail("負の指数", line);
  if (exp === 0n || base === 1n) return 1n;
  if (base === -1n) return (exp & 1n) === 0n ? 1n : -1n;
  if (base === 0n) return 0n;
  let acc = 1n;
  let b = base;
  let e = exp;
  while (e > 0n) {
    if ((e & 1n) === 1n) acc = $chk64(acc * b, line);
    e >>= 1n;
    if (e > 0n) b = $chk64(b * b, line);
  }
  return acc;
}

function $ipowNum(base, exp, min, max, line) {
  const r = $ipowBig(BigInt(base), BigInt(exp), line);
  return $chkBigToNum(r, min, max, line);
}

function $fchk(x, line) {
  if (!Number.isFinite(x)) $fail("float の演算結果が有限でない", line);
  return x;
}

function $fdiv(a, b, line) {
  if (b === 0) $fail("0 で除算した", line);
  return $fchk(a / b, line);
}

function $frem(a, b, line) {
  if (b === 0) $fail("0 で除算した", line);
  return $fchk(a % b, line);
}

function $fsqrt(x, line) {
  if (x < 0) $fail("sqrt の引数が負", line);
  return $fchk(Math.sqrt(x), line);
}

function $ffloorBig(x, line) {
  const f = Math.floor(x);
  if (!Number.isFinite(f) || f < -9223372036854775808 || f >= 9223372036854775808) {
    $fail("オーバーフロー", line);
  }
  return BigInt(f);
}

function $split(s, sep) {
  return sep === "" ? Array.from(s) : s.split(sep);
}

function $slice(s, i, j, line) {
  const cs = Array.from(s);
  const bi = BigInt(i);
  const bj = BigInt(j);
  const len = BigInt(cs.length);
  if (bi < 0n || bj < bi || bj > len) $fail("slice の範囲外", line);
  return cs.slice(Number(bi), Number(bj)).join("");
}

function $strCode(s, asBig) {
  if (s.length === 0) return asBig ? -1n : -1;
  const cp = s.codePointAt(0);
  return asBig ? BigInt(cp) : cp;
}

function $parseIntRes(s) {
  if (typeof s !== "string" || s.length === 0) {
    return { $t: 1, f: ["整数として読めない"] };
  }
  const digits = s.startsWith("-") ? s.slice(1) : s;
  if (digits.length === 0 || !/^[0-9]+$/.test(digits)) {
    return { $t: 1, f: ["整数として読めない"] };
  }
  const n = BigInt(s);
  if (n < $I64_MIN || n > $I64_MAX) {
    return { $t: 1, f: ["整数として読めない"] };
  }
  return { $t: 0, f: [n === 0n ? 0n : n] };
}

function $cput(up, op, fn) {
  return { op, fn, up };
}

const $ROOT_OPS = {
  "Console::println": (msg) => { console.log(msg); },
  "Env::args": () => (typeof process !== "undefined" && Array.isArray(process.argv)) ? process.argv.slice(2) : [],
  "Fs::read_text": (path) => {
    try {
      const fs = process.getBuiltinModule("node:fs");
      const text = fs.readFileSync(path === "-" ? 0 : path, "utf8");
      return { $t: 0, f: [text] };
    } catch (e) {
      return { $t: 1, f: ["ファイルを読めません (" + path + "): " + (e && e.message ? e.message : String(e))] };
    }
  },
  "Fs::write_text": (path, text) => {
    try {
      const fs = process.getBuiltinModule("node:fs");
      const nodePath = process.getBuiltinModule("node:path");
      const dir = nodePath.dirname(path);
      if (dir && dir !== "." && dir !== path) fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(path, text, "utf8");
      return { $t: 0, f: [undefined] };
    } catch (e) {
      return { $t: 1, f: ["ファイルを書き込めません (" + path + "): " + (e && e.message ? e.message : String(e))] };
    }
  },
  "Fs::write_bytes": (path, bytes) => {
    try {
      const fs = process.getBuiltinModule("node:fs");
      const nodePath = process.getBuiltinModule("node:path");
      const dir = nodePath.dirname(path);
      if (dir && dir !== "." && dir !== path) fs.mkdirSync(dir, { recursive: true });
      const u8 = new Uint8Array(bytes.length);
      for (let i = 0; i < bytes.length; i++) {
        const n = Number(bytes[i]);
        if (!Number.isInteger(n) || n < 0 || n > 255) {
          return { $t: 1, f: ["バイト値が 0..=255 の範囲外です"] };
        }
        u8[i] = n;
      }
      fs.writeFileSync(path, u8);
      return { $t: 0, f: [undefined] };
    } catch (e) {
      return { $t: 1, f: ["ファイルを書き込めません (" + path + "): " + (e && e.message ? e.message : String(e))] };
    }
  },
};

function $cperform(ctx, op, args, line) {
  let c = ctx;
  while (c !== null && c !== undefined) {
    if (c.root) {
      const rfn = $ROOT_OPS[op];
      if (rfn) return rfn(...args);
      break;
    }
    if (c.op === op) return c.fn(...args);
    c = c.up;
  }
  $fail("未提供の要求操作: " + op, line);
}

const $ROOT_CONSOLE_CTX = {
  root: true,
  up: null,
};

function $sleepMs(ms, line) {
  const n = Number(ms);
  if (n < 0) $fail("sleep_ms の引数が負", line);
  return new Promise((resolve) => setTimeout(resolve, n));
}

function $toHost(v, rep, ctx, line) {
  switch (rep.k) {
    case "unit": return undefined;
    case "bool":
    case "float":
    case "str": return v;
    case "int":
      if (typeof v === "bigint") {
        return (v >= -9007199254740991n && v <= 9007199254740991n) ? Number(v) : v;
      }
      return v;
    case "vec": {
      const out = [];
      for (let i = 0; i < v.length; i++) out.push($toHost(v[i], rep.e, ctx, line));
      return out;
    }
    case "struct": {
      const d = $STRUCTS[rep.s];
      if (d.tuple) return d.fields.map((f, i) => $toHost(v[i], f[1], ctx, line));
      const obj = {};
      for (let i = 0; i < d.fields.length; i++) {
        obj[d.fields[i][0]] = $toHost(v[i], d.fields[i][1], ctx, line);
      }
      return obj;
    }
    case "fn": {
      return (...hargs) => {
        const cargs = rep.p.map((pr, i) => $fromHost(hargs[i], pr, line));
        const res = v(...cargs, ctx);
        if (res && typeof res.then === "function") {
          return res.then((r) => $toHost(r, rep.r, ctx, line));
        }
        return $toHost(res, rep.r, ctx, line);
      };
    }
    default: return v;
  }
}

function $fromHost(v, rep, line) {
  switch (rep.k) {
    case "unit": return undefined;
    case "bool":
      if (typeof v !== "boolean") $fail("外部関数の戻り値が bool ではありません", line);
      return v;
    case "float":
      if (typeof v !== "number") $fail("外部関数の戻り値が float ではありません", line);
      return $fchk(v, line);
    case "str":
      if (typeof v !== "string") $fail("外部関数の戻り値が String ではありません", line);
      return v;
    case "int": {
      if (rep.w === "i64") {
        if (typeof v === "bigint") return $chk64(v, line);
        if (typeof v === "number" && Number.isSafeInteger(v)) return BigInt(v);
        $fail("外部関数の戻り値が int ではありません", line);
      }
      const num = typeof v === "bigint" ? Number(v) : v;
      if (typeof num !== "number") $fail("外部関数の戻り値が int ではありません", line);
      if (rep.w === "u8") return $chku8(num, line);
      if (rep.w === "i32") return $chk32(num, line);
      return $chk53(num, line);
    }
    case "vec": {
      if (!Array.isArray(v) && !ArrayBuffer.isView(v)) {
        $fail("外部関数の戻り値が配列ではありません", line);
      }
      const mapped = Array.from(v, (el) => $fromHost(el, rep.e, line));
      if (rep.e.k === "int" && rep.e.w === "u8") return Uint8Array.from(mapped);
      if (rep.e.k === "int" && rep.e.w === "i32") return Int32Array.from(mapped);
      return mapped;
    }
    case "struct": {
      const d = $STRUCTS[rep.s];
      if (v === null || typeof v !== "object") $fail("外部関数の戻り値が構造体ではありません", line);
      if (Array.isArray(v)) {
        return d.fields.map((f, i) => $fromHost(v[i], f[1], line));
      }
      return d.fields.map((f) => $fromHost(v[f[0]], f[1], line));
    }
    default: return v;
  }
}

function $callExtSync(fn, name, args, retRep, line) {
  if (typeof fn !== "function") $fail("外部関数 " + name + " が見つかりません", line);
  try {
    const r = fn(...args);
    return $fromHost(r, retRep, line);
  } catch (e) {
    if (e instanceof $RuntimeError || e instanceof $Exit) throw e;
    $fail(e && e.message ? e.message : String(e), line);
  }
}

async function $callExtAsync(fn, name, args, retRep, line) {
  if (typeof fn !== "function") $fail("外部関数 " + name + " が見つかりません", line);
  try {
    const r = await fn(...args);
    return $fromHost(r, retRep, line);
  } catch (e) {
    if (e instanceof $RuntimeError || e instanceof $Exit) throw e;
    $fail(e && e.message ? e.message : String(e), line);
  }
}

function $u8push(v, e) {
  const r = new Uint8Array(v.length + 1);
  r.set(v);
  r[v.length] = e;
  return r;
}

function $i32push(v, e) {
  const r = new Int32Array(v.length + 1);
  r.set(v);
  r[v.length] = e;
  return r;
}

function $u8set(v, i, e, line) {
  if (i < 0 || i >= v.length) $fail("配列の添字が範囲外", line);
  const r = new Uint8Array(v);
  r[i] = e;
  return r;
}

function $i32set(v, i, e, line) {
  if (i < 0 || i >= v.length) $fail("配列の添字が範囲外", line);
  const r = new Int32Array(v);
  r[i] = e;
  return r;
}

function $arrset(v, i, e, line) {
  if (i < 0 || i >= v.length) $fail("配列の添字が範囲外", line);
  const r = [...v];
  r[i] = e;
  return r;
}

function $vget(v, i, line) {
  if (i < 0 || i >= v.length) $fail("配列の添字が範囲外", line);
  return v[i];
}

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

function $qstr(s) {
  return JSON.stringify(s).replace(/[\u007f-\u009f]/g, (c) => "\\u00" + c.charCodeAt(0).toString(16).padStart(2, "0"));
}

function $deepEq(a, b) {
  if (a === b) return true;
  if (a === null || b === null || a === undefined || b === undefined) return false;
  if (typeof a === "object" && typeof b === "object" && ("$ref" in a || "$ref" in b)) {
    return a === b;
  }
  if (ArrayBuffer.isView(a) && ArrayBuffer.isView(b)) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
  }
  if (Array.isArray(a) && Array.isArray(b)) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (!$deepEq(a[i], b[i])) return false;
    return true;
  }
  if (typeof a === "object" && typeof b === "object" && "$t" in a && "$t" in b) {
    return a.$t === b.$t && $deepEq(a.f, b.f);
  }
  return false;
}

function $show(v, rep) {
  switch (rep.k) {
    case "unit": return "()";
    case "bool": return String(v);
    case "int": return String(v);
    case "float": return $numstr(v);
    case "str": return $qstr(v);
    case "fn": return "<fn>";
    case "ref": return "<ref>";
    case "vec": {
      const out = [];
      for (let i = 0; i < v.length; i++) out.push($show(v[i], rep.e));
      return "[" + out.join(", ") + "]";
    }
    case "struct": {
      const d = $STRUCTS[rep.s];
      if (d.tuple) {
        return d.name + "(" + d.fields.map((f, i) => $show(v[i], f[1])).join(", ") + ")";
      }
      if (d.fields.length === 0) return d.name + " {}";
      return d.name + " { " + d.fields.map((f, i) => f[0] + ": " + $show(v[i], f[1])).join(", ") + " }";
    }
    case "enum": {
      const ed = $ENUMS[rep.e];
      const vd = ed.variants[v.$t];
      if (vd.fields.length === 0) return vd.name;
      return vd.name + "(" + vd.fields.map((fr, i) => $show(v.f[i], fr)).join(", ") + ")";
    }
    default: return String(v);
  }
}

function $reportError(e) {
  if (e instanceof $RuntimeError) {
    const body = e.line > 0 ? ("行 " + e.line + ": " + e.message) : e.message;
    console.error("実行時エラー: " + body);
  } else {
    console.error("実行時エラー: " + (e && e.message ? e.message : String(e)));
  }
  if (typeof process !== "undefined") process.exitCode = 1;
}
"#;
