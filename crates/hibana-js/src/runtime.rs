//! 生成 JavaScript に埋め込むランタイム補助関数群。

pub(crate) const JS_RUNTIME_PRELUDE: &str = r#""use strict";
const $I64_MIN = -9223372036854775808n;
const $I64_MAX = 9223372036854775807n;
const $I53_MIN = -9007199254740991;
const $I53_MAX = 9007199254740991;
const $I32_MIN = -2147483648;
const $I32_MAX = 2147483647;
const $UTF8_ENC = new TextEncoder();
const $UTF8_DEC = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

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

class $Vec {
  constructor(b, l) {
    this.b = b;
    this.length = l;
  }
}

function $vasarr(v) {
  return v instanceof $Vec ? v.b.slice(0, v.length) : v;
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

function $fabs(x) {
  return x === 0 ? 0 : Math.abs(x);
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
  return BigInt(f === 0 ? 0 : f);
}

function $fceilBig(x, line) {
  const c = Math.ceil(x);
  if (!Number.isFinite(c) || c < -9223372036854775808 || c >= 9223372036854775808) {
    $fail("オーバーフロー", line);
  }
  return BigInt(c === 0 ? 0 : c);
}

function $froundBig(x, line) {
  if (!Number.isFinite(x)) $fail("オーバーフロー", line);
  const ax = Math.abs(x);
  const fl = Math.floor(ax);
  const mag = (ax - fl >= 0.5) ? (fl + 1) : fl;
  const r = x < 0 ? -mag : mag;
  if (r < -9223372036854775808 || r >= 9223372036854775808) {
    $fail("オーバーフロー", line);
  }
  return BigInt(r === 0 ? 0 : r);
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

function $indexOfOpt(s, needle) {
  const pos = s.indexOf(needle);
  if (pos < 0) return { $t: 0, f: [] };
  let cp = 0n;
  for (let i = 0; i < pos; ) {
    const c = s.charCodeAt(i);
    i += (c >= 0xd800 && c <= 0xdbff && i + 1 < pos && (s.charCodeAt(i + 1) & 0xfc00) === 0xdc00) ? 2 : 1;
    cp += 1n;
  }
  return { $t: 1, f: [cp] };
}

function $strCode(s, asBig) {
  if (s.length === 0) return asBig ? -1n : -1;
  const cp = s.codePointAt(0);
  return asBig ? BigInt(cp) : cp;
}

function $charFromCodeRes(cp) {
  const b = BigInt(cp);
  if (b < 0n || b > 0x10ffffn || (b >= 0xd800n && b <= 0xdfffn)) {
    return { $t: 1, f: ["不正な Unicode スカラ値"] };
  }
  return { $t: 0, f: [String.fromCodePoint(Number(b))] };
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

function $parseFloatRes(s) {
  if (typeof s !== "string" || !/^[+-]?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/.test(s)) {
    return { $t: 1, f: ["小数として読めない"] };
  }
  const v = Number(s);
  if (!Number.isFinite(v)) {
    return { $t: 1, f: ["小数として読めない"] };
  }
  return { $t: 0, f: [v] };
}

function $toUtf8Bytes(s) {
  return $UTF8_ENC.encode(s);
}

function $fromUtf8BytesRes(bytes) {
  let u8;
  if (bytes instanceof Uint8Array) {
    u8 = bytes;
  } else {
    const len = bytes.length;
    const vb = bytes instanceof $Vec ? bytes.b : bytes;
    u8 = new Uint8Array(len);
    for (let i = 0; i < len; i++) {
      const el = vb[i];
      if (typeof el === "bigint") {
        if (el < 0n || el > 255n) return { $t: 1, f: ["不正な UTF-8 バイト列"] };
        u8[i] = Number(el);
      } else {
        if (!Number.isInteger(el) || el < 0 || el > 255) return { $t: 1, f: ["不正な UTF-8 バイト列"] };
        u8[i] = el;
      }
    }
  }
  try {
    return { $t: 0, f: [$UTF8_DEC.decode(u8)] };
  } catch (_) {
    return { $t: 1, f: ["不正な UTF-8 バイト列"] };
  }
}

function $cput(up, op, fn) {
  return { op, fn, up };
}

const $ROOT_OPS = {
  "Console::println": (msg) => { console.log(msg); },
  "Stderr::eprintln": (msg) => {
    if (typeof process !== "undefined" && process.stderr) {
      process.stderr.write(String(msg) + "\n");
    } else {
      console.error(msg);
    }
  },
  "Env::args": () => (typeof process !== "undefined" && Array.isArray(process.argv)) ? process.argv.slice(2) : [],
  "Env::var": (key) => {
    if (typeof process !== "undefined" && process.env && Object.prototype.hasOwnProperty.call(process.env, key) && process.env[key] !== undefined) {
      return { $t: 1, f: [String(process.env[key])] };
    }
    return { $t: 0, f: [] };
  },
  "Env::exit": (code) => {
    const c = Number(BigInt(code) & 255n);
    process.exit(c);
  },
  "Fs::exists": (path) => {
    const fs = process.getBuiltinModule("node:fs");
    return fs.existsSync(path);
  },
  "Fs::read_bytes": (path) => {
    try {
      const fs = process.getBuiltinModule("node:fs");
      const buf = fs.readFileSync(path === "-" ? 0 : path);
      return { $t: 0, f: [Uint8Array.from(buf)] };
    } catch (e) {
      return { $t: 1, f: ["ファイルを読めません (" + path + "): " + (e && e.message ? e.message : String(e))] };
    }
  },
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
      const vb = bytes instanceof $Vec ? bytes.b : bytes;
      const u8 = new Uint8Array(bytes.length);
      for (let i = 0; i < bytes.length; i++) {
        const el = vb[i];
        const n = typeof el === "bigint" ? (el >= 0n && el <= 255n ? Number(el) : -1) : Number(el);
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
  "Http::send": async (req) => {
    const methods = ["GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS"];
    let method = methods[req[0].$t] || "GET";
    let curUrlStr = String(req[1]);
    let hdrList = $vasarr(req[2]).map((h) => [String(h[0]), String(h[1])]);
    let bodyBytes = Uint8Array.from($vasarr(req[3]));
    const rawTimeout = Number(req[4]);
    const timeoutMs = rawTimeout > 0 ? rawTimeout : 30000;
    const followRedirects = Boolean(req[5]);
    const maxRedirects = Number(req[6]);
    const skipVerify = Boolean(req[7]);
    const hasNodeHttp = typeof process !== "undefined" && typeof process.getBuiltinModule === "function";

    const doOneNode = (m, uObj, hdrs, body) => new Promise((resolve, reject) => {
      const isHttps = uObj.protocol === "https:";
      const mod = process.getBuiltinModule(isHttps ? "node:https" : "node:http");
      const outHdrs = {};
      let hasUa = false;
      let hasAe = false;
      for (const [k, v] of hdrs) {
        const lk = k.toLowerCase();
        if (lk === "host" || lk === "content-length") continue;
        if (lk === "user-agent") hasUa = true;
        if (lk === "accept-encoding") hasAe = true;
        if (Object.prototype.hasOwnProperty.call(outHdrs, k)) {
          outHdrs[k] = Array.isArray(outHdrs[k]) ? [...outHdrs[k], v] : [outHdrs[k], v];
        } else {
          outHdrs[k] = v;
        }
      }
      if (!hasUa) outHdrs["User-Agent"] = "hibana/0.5";
      if (!hasAe) outHdrs["Accept-Encoding"] = "identity";
      if (body.length > 0 || m === "POST" || m === "PUT" || m === "PATCH") {
        outHdrs["Content-Length"] = String(body.length);
      }
      const opts = {
        protocol: uObj.protocol,
        hostname: uObj.hostname.startsWith("[") && uObj.hostname.endsWith("]") ? uObj.hostname.slice(1, -1) : uObj.hostname,
        port: uObj.port ? Number(uObj.port) : (isHttps ? 443 : 80),
        path: (uObj.pathname || "/") + (uObj.search || ""),
        method: m,
        headers: outHdrs,
        agent: false,
        rejectUnauthorized: !skipVerify,
      };
      let settled = false;
      const r = mod.request(opts, (res) => {
        const chunks = [];
        res.on("data", (c) => { if (m !== "HEAD") chunks.push(Buffer.from(c)); });
        res.on("end", () => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          const raw = res.rawHeaders || [];
          const respHdrs = [];
          for (let i = 0; i + 1 < raw.length; i += 2) {
            respHdrs.push([String(raw[i]), String(raw[i + 1])]);
          }
          const total = chunks.reduce((a, b) => a + b.length, 0);
          const merged = new Uint8Array(total);
          let off = 0;
          for (const c of chunks) { merged.set(c, off); off += c.length; }
          resolve({ status: res.statusCode || 200, headers: respHdrs, body: merged });
        });
        res.on("error", (err) => {
          if (!settled) { settled = true; clearTimeout(timer); reject(err); }
        });
      });
      const timer = setTimeout(() => {
        if (!settled) { settled = true; r.destroy(); reject(new Error("HTTP リクエストがタイムアウトしました")); }
      }, timeoutMs);
      r.on("error", (err) => {
        if (!settled) { settled = true; clearTimeout(timer); reject(err); }
      });
      if (body.length > 0 && m !== "GET" && m !== "HEAD") r.write(body);
      r.end();
    });

    const doOneFetch = async (m, uStr, hdrs, body) => {
      const h = new Headers();
      for (const [k, v] of hdrs) h.append(k, v);
      const init = {
        method: m,
        headers: h,
        redirect: "manual",
        signal: typeof AbortSignal !== "undefined" && AbortSignal.timeout ? AbortSignal.timeout(timeoutMs) : undefined,
      };
      if (body.length > 0 && m !== "GET" && m !== "HEAD") init.body = body;
      const resp = await fetch(uStr, init);
      const respHdrs = [];
      if (typeof resp.headers.getSetCookie === "function") {
        for (const sc of resp.headers.getSetCookie()) respHdrs.push(["set-cookie", sc]);
      }
      resp.headers.forEach((v, k) => {
        if (k.toLowerCase() !== "set-cookie" || respHdrs.length === 0) respHdrs.push([k, v]);
      });
      const ab = m === "HEAD" ? new ArrayBuffer(0) : await resp.arrayBuffer();
      return { status: resp.status, headers: respHdrs, body: new Uint8Array(ab) };
    };

    try {
      let hops = 0;
      while (true) {
        let uObj;
        try { uObj = new URL(curUrlStr); } catch (_) {
          return { $t: 1, f: ["不正な URL です: " + curUrlStr] };
        }
        if (uObj.protocol !== "http:" && uObj.protocol !== "https:") {
          return { $t: 1, f: ["未対応の URL スキームです: " + uObj.protocol] };
        }
        const ans = hasNodeHttp
          ? await doOneNode(method, uObj, hdrList, bodyBytes)
          : await doOneFetch(method, uObj.toString(), hdrList, bodyBytes);
        const st = ans.status;
        if (st < 100 || st > 599) {
          return { $t: 1, f: ["不正な HTTP ステータスコードです: " + st] };
        }
        const isRedir = st === 301 || st === 302 || st === 303 || st === 307 || st === 308;
        let loc = null;
        for (const [hk, hv] of ans.headers) {
          if (hk.toLowerCase() === "location") { loc = hv; break; }
        }
        if (!followRedirects || !isRedir || loc === null) {
          return { $t: 0, f: [[st, uObj.toString(), ans.headers, ans.body]] };
        }
        if (hops >= maxRedirects) {
          return { $t: 1, f: ["リダイレクト回数が上限 (" + maxRedirects + ") を超えました"] };
        }
        const nextObj = new URL(loc, uObj);
        if (nextObj.origin !== uObj.origin) {
          hdrList = hdrList.filter(([hk]) => {
            const lk = hk.toLowerCase();
            return lk !== "authorization" && lk !== "cookie";
          });
        }
        if (st === 303 || ((st === 301 || st === 302) && method === "POST")) {
          method = "GET";
          bodyBytes = new Uint8Array(0);
          hdrList = hdrList.filter(([hk]) => {
            const lk = hk.toLowerCase();
            return lk !== "content-type" && lk !== "content-length";
          });
        }
        curUrlStr = nextObj.toString();
        hops += 1;
      }
    } catch (e) {
      return { $t: 1, f: ["HTTP 通信エラー: " + (e && e.message ? e.message : String(e))] };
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
      const vb = v instanceof $Vec ? v.b : v;
      for (let i = 0; i < v.length; i++) out.push($toHost(vb[i], rep.e, ctx, line));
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
  const len = v.length;
  const buf = v.buffer;
  if (v.byteOffset === 0 && buf.$u === len && len < buf.byteLength) {
    buf.$u = len + 1;
    const r = new Uint8Array(buf, 0, len + 1);
    r[len] = e;
    return r;
  }
  const cap = Math.max((len + 1) * 2, 16);
  const nbuf = new ArrayBuffer(cap);
  nbuf.$u = len + 1;
  const r = new Uint8Array(nbuf, 0, len + 1);
  r.set(v);
  r[len] = e;
  return r;
}

function $i32push(v, e) {
  const len = v.length;
  const buf = v.buffer;
  if (v.byteOffset === 0 && buf.$u === len && (len + 1) * 4 <= buf.byteLength) {
    buf.$u = len + 1;
    const r = new Int32Array(buf, 0, len + 1);
    r[len] = e;
    return r;
  }
  const cap = Math.max((len + 1) * 2, 16);
  const nbuf = new ArrayBuffer(cap * 4);
  nbuf.$u = len + 1;
  const r = new Int32Array(nbuf, 0, len + 1);
  r.set(v);
  r[len] = e;
  return r;
}

function $arrpush(v, e) {
  if (v instanceof $Vec) {
    const b = v.b;
    const len = v.length;
    if (b.length === len) {
      b.push(e);
      return new $Vec(b, len + 1);
    }
    const nb = b.slice(0, len);
    nb.push(e);
    return new $Vec(nb, len + 1);
  }
  const nb = v.slice();
  nb.push(e);
  return new $Vec(nb, nb.length);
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
  const r = v instanceof $Vec ? v.b.slice(0, v.length) : [...v];
  r[i] = e;
  return r;
}

function $vget(v, i, line) {
  if (i < 0 || i >= v.length) $fail("配列の添字が範囲外", line);
  return v instanceof $Vec ? v.b[i] : v[i];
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
  const aIsArr = Array.isArray(a) || (a instanceof $Vec);
  const bIsArr = Array.isArray(b) || (b instanceof $Vec);
  if (aIsArr && bIsArr) {
    if (a.length !== b.length) return false;
    const ab = a instanceof $Vec ? a.b : a;
    const bb = b instanceof $Vec ? b.b : b;
    for (let i = 0; i < a.length; i++) if (!$deepEq(ab[i], bb[i])) return false;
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
      const vb = v instanceof $Vec ? v.b : v;
      for (let i = 0; i < v.length; i++) out.push($show(vb[i], rep.e));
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
