//! `.rodata` / `.rdata` 静的データプール（64bit 文字列リテラル・位置独立 `RepDesc`・基底コンテキスト）。

use crate::lir::RegClass;
use hibana_core::{CONSOLE_PRINTLN_OP, IntRep, PhysicalRep, Program};
use std::collections::HashMap;

/// 基底 `Console::println` ハンドラ文脈ノードの `.rodata` 先頭オフセット（40 bytes: `[0u64; 5]`）。
pub const ROOT_CONSOLE_CTX_OFF: u32 = 0;

/// `RepDesc` 種別タグ（64bit `rt_show_any` / `rt_deep_eq_any` が参照）。
pub const DESC_UNIT: u32 = 0;
pub const DESC_BOOL: u32 = 1;
pub const DESC_INT_U8: u32 = 2;
pub const DESC_INT_64: u32 = 4;
pub const DESC_FLOAT: u32 = 5;
pub const DESC_STR: u32 = 6;
pub const DESC_REF: u32 = 7;
pub const DESC_FN: u32 = 8;
pub const DESC_VEC: u32 = 9;
pub const DESC_STRUCT: u32 = 10;
pub const DESC_ENUM: u32 = 11;

/// `PhysicalRep` をアンボクシングされた 64bit レジスタクラスへ写像する。
pub fn reg_class(rep: &PhysicalRep) -> RegClass {
    match rep {
        PhysicalRep::Float64 => RegClass::Xmm,
        _ => RegClass::Gpr,
    }
}

/// `Vec<T>` の要素ストライド（`UInt8` は 1B、それ以外は 8B）。
pub fn vec_elem_stride(elem_rep: &PhysicalRep) -> u32 {
    match elem_rep {
        PhysicalRep::Int(IntRep::UInt8) => 1,
        _ => 8,
    }
}

/// `.rodata` / `.rdata` セクションビルダ（全内部参照は `RODATA_BASE` からの 32bit 相対オフセット）。
pub struct RodataPool {
    buf: Vec<u8>,
    strings: HashMap<String, u32>,
    descs: HashMap<PhysicalRep, u32>,
    op_ids: HashMap<String, i64>,
    next_op_id: i64,
    pub msg_overflow: u32,
    pub msg_div_zero: u32,
    pub msg_neg_exp: u32,
    pub msg_non_finite: u32,
    pub msg_sqrt_neg: u32,
    pub msg_slice_oob: u32,
    pub msg_vec_oob: u32,
    pub msg_no_arm: u32,
    pub msg_unhandled_op: u32,
    pub msg_parse_int_err: u32,
    pub msg_parse_float_err: u32,
    pub msg_bad_scalar: u32,
    pub msg_bad_utf8: u32,
    pub msg_neg_sleep: u32,
    pub msg_oom: u32,
    pub msg_io_read: u32,
    pub msg_io_write: u32,
    pub msg_bad_byte: u32,
    pub msg_net_io: u32,
    pub msg_net_timeout: u32,
    pub msg_winhttp: u32,
    pub str_winhttp_ua_w: u32,
    pub str_empty: u32,
    pub str_unit: u32,
    pub str_true: u32,
    pub str_false: u32,
    pub str_fn: u32,
    pub str_ref: u32,
    pub str_lbrack: u32,
    pub str_rbrack: u32,
    pub str_comma_sp: u32,
    pub str_lparen: u32,
    pub str_rparen: u32,
    pub str_lbrace_sp: u32,
    pub str_sp_rbrace: u32,
    pub str_empty_brace: u32,
    pub str_colon_sp: u32,
    pub str_newline: u32,
    pub str_line_prefix: u32,
    pub str_neg_zero: u32,
    pub str_zero: u32,
    pub str_zero_dot: u32,
    pub str_dot: u32,
    pub str_minus: u32,
}

impl Default for RodataPool {
    fn default() -> Self {
        Self::new()
    }
}

impl RodataPool {
    pub fn new() -> Self {
        // 先頭 40 バイト: ROOT_CONSOLE_CTX = [op_id=0, code=0, env=0, outer=0, up=0]
        let buf = vec![0u8; 40];
        let mut op_ids = HashMap::new();
        op_ids.insert(CONSOLE_PRINTLN_OP.to_string(), 0);

        let mut pool = Self {
            buf,
            strings: HashMap::new(),
            descs: HashMap::new(),
            op_ids,
            next_op_id: 1,
            msg_overflow: 0,
            msg_div_zero: 0,
            msg_neg_exp: 0,
            msg_non_finite: 0,
            msg_sqrt_neg: 0,
            msg_slice_oob: 0,
            msg_vec_oob: 0,
            msg_no_arm: 0,
            msg_unhandled_op: 0,
            msg_parse_int_err: 0,
            msg_parse_float_err: 0,
            msg_bad_scalar: 0,
            msg_bad_utf8: 0,
            msg_neg_sleep: 0,
            msg_oom: 0,
            msg_io_read: 0,
            msg_io_write: 0,
            msg_bad_byte: 0,
            msg_net_io: 0,
            msg_net_timeout: 0,
            msg_winhttp: 0,
            str_winhttp_ua_w: 0,
            str_empty: 0,
            str_unit: 0,
            str_true: 0,
            str_false: 0,
            str_fn: 0,
            str_ref: 0,
            str_lbrack: 0,
            str_rbrack: 0,
            str_comma_sp: 0,
            str_lparen: 0,
            str_rparen: 0,
            str_lbrace_sp: 0,
            str_sp_rbrace: 0,
            str_empty_brace: 0,
            str_colon_sp: 0,
            str_newline: 0,
            str_line_prefix: 0,
            str_neg_zero: 0,
            str_zero: 0,
            str_zero_dot: 0,
            str_dot: 0,
            str_minus: 0,
        };
        pool.msg_overflow = pool.intern_str("オーバーフロー");
        pool.msg_div_zero = pool.intern_str("0 で除算した");
        pool.msg_neg_exp = pool.intern_str("負の指数");
        pool.msg_non_finite = pool.intern_str("float の演算結果が有限でない");
        pool.msg_sqrt_neg = pool.intern_str("sqrt の引数が負");
        pool.msg_slice_oob = pool.intern_str("slice の範囲外");
        pool.msg_vec_oob = pool.intern_str("配列の添字が範囲外");
        pool.msg_no_arm = pool.intern_str("一致する match の腕がありません");
        pool.msg_unhandled_op = pool.intern_str("未提供の要求操作");
        pool.msg_parse_int_err = pool.intern_str("整数として読めない");
        pool.msg_parse_float_err = pool.intern_str("小数として読めない");
        pool.msg_bad_scalar = pool.intern_str("不正な Unicode スカラ値");
        pool.msg_bad_utf8 = pool.intern_str("不正な UTF-8 バイト列");
        pool.msg_neg_sleep = pool.intern_str("sleep_ms の待機時間は 0 以上が必要です");
        pool.msg_oom = pool.intern_str("メモリ確保に失敗した");
        pool.msg_io_read = pool.intern_str("ファイルを読めません");
        pool.msg_io_write = pool.intern_str("ファイルを書き込めません");
        pool.msg_bad_byte = pool.intern_str("バイト値が 0..=255 の範囲外です");
        pool.msg_net_io = pool.intern_str("ネットワーク通信エラーが発生しました");
        pool.msg_net_timeout =
            pool.intern_str("ネットワーク接続または送受信がタイムアウトしました");
        pool.msg_winhttp = pool.intern_str("WinHTTP リクエストに失敗しました");
        pool.str_winhttp_ua_w = pool.intern_raw_aligned(&[
            b'h', 0, b'i', 0, b'b', 0, b'a', 0, b'n', 0, b'a', 0, b'/', 0, b'0', 0, b'.', 0, b'5',
            0, 0, 0,
        ]);
        pool.str_empty = pool.intern_str("");
        pool.str_unit = pool.intern_str("()");
        pool.str_true = pool.intern_str("true");
        pool.str_false = pool.intern_str("false");
        pool.str_fn = pool.intern_str("<fn>");
        pool.str_ref = pool.intern_str("<ref>");
        pool.str_lbrack = pool.intern_str("[");
        pool.str_rbrack = pool.intern_str("]");
        pool.str_comma_sp = pool.intern_str(", ");
        pool.str_lparen = pool.intern_str("(");
        pool.str_rparen = pool.intern_str(")");
        pool.str_lbrace_sp = pool.intern_str(" { ");
        pool.str_sp_rbrace = pool.intern_str(" }");
        pool.str_empty_brace = pool.intern_str(" {}");
        pool.str_colon_sp = pool.intern_str(": ");
        pool.str_newline = pool.intern_str("\n");
        pool.str_line_prefix = pool.intern_str("行 ");
        pool.str_neg_zero = pool.intern_str("-0");
        pool.str_zero = pool.intern_str("0");
        pool.str_zero_dot = pool.intern_str("0.");
        pool.str_dot = pool.intern_str(".");
        pool.str_minus = pool.intern_str("-");
        pool
    }

    fn align8(&mut self) {
        while !self.buf.len().is_multiple_of(8) {
            self.buf.push(0);
        }
    }

    /// 8 バイト境界整合された生バイト列（UTF-16LE 固定文字列など）を `.rodata` に配置しオフセットを返す。
    pub fn intern_raw_aligned(&mut self, raw: &[u8]) -> u32 {
        self.align8();
        let off = self.buf.len() as u32;
        self.buf.extend_from_slice(raw);
        self.align8();
        off
    }

    /// 64bit 文字列オブジェクト `[byte_len: u64][utf8_bytes...]` を配置し `.rodata` オフセットを返す。
    pub fn intern_str(&mut self, s: &str) -> u32 {
        if let Some(&off) = self.strings.get(s) {
            return off;
        }
        self.align8();
        let off = self.buf.len() as u32;
        self.buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        self.buf.extend_from_slice(s.as_bytes());
        self.align8();
        self.strings.insert(s.to_string(), off);
        off
    }

    pub fn intern_op_id(&mut self, op_name: &str) -> i64 {
        if let Some(&id) = self.op_ids.get(op_name) {
            return id;
        }
        let id = self.next_op_id;
        self.next_op_id += 1;
        self.op_ids.insert(op_name.to_string(), id);
        id
    }

    /// 位置独立 `RepDesc`（`u32` ワード配列、参照はすべて `.rodata` 先頭からの `u32` オフセット）を配置する。
    pub fn intern_desc(&mut self, program: &Program, rep: &PhysicalRep) -> u32 {
        if let Some(&off) = self.descs.get(rep) {
            return off;
        }
        match rep {
            PhysicalRep::Unit | PhysicalRep::Never => self.push_words(rep, &[DESC_UNIT]),
            PhysicalRep::Bool => self.push_words(rep, &[DESC_BOOL]),
            PhysicalRep::Int(IntRep::UInt8) => self.push_words(rep, &[DESC_INT_U8]),
            PhysicalRep::Int(_) => self.push_words(rep, &[DESC_INT_64]),
            PhysicalRep::Float64 => self.push_words(rep, &[DESC_FLOAT]),
            PhysicalRep::Str => self.push_words(rep, &[DESC_STR]),
            PhysicalRep::Ref(_) => self.push_words(rep, &[DESC_REF]),
            PhysicalRep::Fn { .. } => self.push_words(rep, &[DESC_FN]),
            PhysicalRep::Vec(elem) => {
                let elem_off = self.intern_desc(program, elem);
                let stride = vec_elem_stride(elem);
                self.push_words(rep, &[DESC_VEC, stride, elem_off])
            }
            PhysicalRep::Struct(sid) => {
                let Some(sdef) = program.struct_def(*sid) else {
                    return self.push_words(rep, &[DESC_UNIT]);
                };
                // 自己再帰・相互再帰構造体の前方参照を解決できるよう先に領域予約と `descs` 登録を行う。
                let mut init = vec![0u32; 4 + sdef.fields.len() * 2];
                init[0] = DESC_STRUCT;
                init[2] = u32::from(sdef.is_tuple);
                init[3] = sdef.fields.len() as u32;
                let off = self.reserve_words(rep, &init);
                let base = off as usize;
                let name_off = self.intern_str(&sdef.name);
                self.patch_word(base + 4, name_off);
                for (i, (fname, frep)) in sdef.fields.iter().enumerate() {
                    let fn_off = self.intern_str(fname);
                    let fd_off = self.intern_desc(program, frep);
                    self.patch_word(base + 16 + i * 8, fn_off);
                    self.patch_word(base + 20 + i * 8, fd_off);
                }
                off
            }
            PhysicalRep::Enum(eid) => {
                let Some(edef) = program.enum_def(*eid) else {
                    return self.push_words(rep, &[DESC_UNIT]);
                };
                // 自己再帰・相互再帰列挙型（例: `VNode -> Vec<VNode> -> VNode`）を解決できるよう先行予約する。
                let mut init = vec![0u32; 2 + edef.variants.len()];
                init[0] = DESC_ENUM;
                init[1] = edef.variants.len() as u32;
                let off = self.reserve_words(rep, &init);
                let base = off as usize;
                for (v_idx, v) in edef.variants.iter().enumerate() {
                    let vname_off = self.intern_str(&v.name);
                    let mut f_descs = Vec::with_capacity(v.fields.len());
                    for frep in &v.fields {
                        f_descs.push(self.intern_desc(program, frep));
                    }
                    self.align8();
                    let vinfo_off = self.buf.len() as u32;
                    self.buf.extend_from_slice(&vname_off.to_le_bytes());
                    self.buf
                        .extend_from_slice(&(f_descs.len() as u32).to_le_bytes());
                    for fd in f_descs {
                        self.buf.extend_from_slice(&fd.to_le_bytes());
                    }
                    self.patch_word(base + 8 + v_idx * 4, vinfo_off);
                }
                off
            }
        }
    }

    fn reserve_words(&mut self, key: &PhysicalRep, words: &[u32]) -> u32 {
        self.align8();
        let off = self.buf.len() as u32;
        for w in words {
            self.buf.extend_from_slice(&w.to_le_bytes());
        }
        self.descs.insert(key.clone(), off);
        off
    }

    fn patch_word(&mut self, byte_offset: usize, val: u32) {
        self.buf[byte_offset..byte_offset + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn push_words(&mut self, key: &PhysicalRep, words: &[u32]) -> u32 {
        self.reserve_words(key, words)
    }

    pub fn into_bytes(mut self) -> Vec<u8> {
        while !self.buf.len().is_multiple_of(16) {
            self.buf.push(0);
        }
        self.buf
    }
}
