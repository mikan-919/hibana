//! `PhysicalRep` のアンボクシング対応付けと静的データ領域（文字列リテラル・型記述子 `RepDesc`）構築。

use crate::encode::ValType;
use hibana_core::{CONSOLE_PRINTLN_OP, IntRep, PhysicalRep, Program, STDERR_EPRINTLN_OP};
use std::collections::HashMap;

/// 失敗情報を記録する線形メモリアドレス（ABI JSON の `failure_offset: 24`）。
/// `[24..28] = msg_str_ptr: u32`, `[28..32] = line: u32`。
pub const FAILURE_OFFSET: u32 = 24;
/// 基底 `Console::println` ハンドラ文脈ノードの固定アドレス（20 bytes: `32..52`）。
pub const ROOT_CONSOLE_CTX_PTR: u32 = 32;
/// 基底 `Stderr::eprintln` ハンドラ文脈ノードの固定アドレス（20 bytes: `56..76`）。
pub const ROOT_STDERR_CTX_PTR: u32 = 56;
/// 静的リテラル・記述子の開始オフセット。
pub const DATA_PAYLOAD_START: u32 = 80;

/// WASM グローバル変数インデックス。
pub const G_HEAP_PTR: u32 = 0;
pub const G_UNWIND_ACTIVE: u32 = 1;
pub const G_UNWIND_HID: u32 = 2;
pub const G_UNWIND_I64: u32 = 3;
pub const G_UNWIND_F64: u32 = 4;

/// `RepDesc` の種別タグ（`$show_any` と `$deep_eq_any` が参照）。
pub const DESC_UNIT: u32 = 0;
pub const DESC_BOOL: u32 = 1;
pub const DESC_INT_U8: u32 = 2;
pub const DESC_INT_32: u32 = 3;
pub const DESC_INT_64: u32 = 4;
pub const DESC_FLOAT: u32 = 5;
pub const DESC_STR: u32 = 6;
pub const DESC_REF: u32 = 7;
pub const DESC_FN: u32 = 8;
pub const DESC_VEC: u32 = 9;
pub const DESC_STRUCT: u32 = 10;
pub const DESC_ENUM: u32 = 11;

/// `PhysicalRep` をアンボクシングされた WASM `ValType` に写像する。
pub fn val_type(rep: &PhysicalRep) -> ValType {
    match rep {
        PhysicalRep::Unit
        | PhysicalRep::Never
        | PhysicalRep::Bool
        | PhysicalRep::Int(IntRep::UInt8 | IntRep::Int32)
        | PhysicalRep::Str
        | PhysicalRep::Vec(_)
        | PhysicalRep::Ref(_)
        | PhysicalRep::Struct(_)
        | PhysicalRep::Enum(_)
        | PhysicalRep::Fn { .. } => ValType::I32,
        PhysicalRep::Int(IntRep::Int53 | IntRep::Int64) => ValType::I64,
        PhysicalRep::Float64 => ValType::F64,
    }
}

/// `Vec<T>` 内の 1 要素あたりのバイト幅（`UInt8` は 1B、`Int32`/`Bool`/ポインタは 4B、`Int53`/`Int64`/`Float64` は 8B）。
pub fn vec_elem_stride(elem_rep: &PhysicalRep) -> u32 {
    match elem_rep {
        PhysicalRep::Int(IntRep::UInt8) => 1,
        PhysicalRep::Int(IntRep::Int53 | IntRep::Int64) | PhysicalRep::Float64 => 8,
        _ => 4,
    }
}

/// 線形メモリの静的データセグメントビルダ（`DATA_START = 8` から連続配置）。
pub struct StaticDataPool {
    /// オフセット `8` を先頭とするバイト列。
    buf: Vec<u8>,
    strings: HashMap<String, u32>,
    descs: HashMap<PhysicalRep, u32>,
    op_ids: HashMap<String, i32>,
    next_op_id: i32,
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
}

impl Default for StaticDataPool {
    fn default() -> Self {
        Self::new()
    }
}

impl StaticDataPool {
    pub fn new() -> Self {
        // オフセット 8..80 の予約ヘッダを構築
        let mut buf = vec![0u8; (DATA_PAYLOAD_START - 8) as usize];
        // ROOT_CONSOLE_CTX_PTR = 32 -> buf[24..44]:
        // op_id = 0, table_idx = 0 (table[0] == root_println), env_ptr = 0, outer_ctx = 0, up_ctx = ROOT_STDERR_CTX_PTR
        let root_off = (ROOT_CONSOLE_CTX_PTR - 8) as usize;
        buf[root_off..root_off + 4].copy_from_slice(&0i32.to_le_bytes());
        buf[root_off + 4..root_off + 8].copy_from_slice(&0i32.to_le_bytes());
        buf[root_off + 16..root_off + 20]
            .copy_from_slice(&(ROOT_STDERR_CTX_PTR as i32).to_le_bytes());
        // ROOT_STDERR_CTX_PTR = 56 -> buf[48..68]:
        // op_id = 1, table_idx = 1 (table[1] == root_eprintln), env_ptr = 0, outer_ctx = 0, up_ctx = 0
        let err_off = (ROOT_STDERR_CTX_PTR - 8) as usize;
        buf[err_off..err_off + 4].copy_from_slice(&1i32.to_le_bytes());
        buf[err_off + 4..err_off + 8].copy_from_slice(&1i32.to_le_bytes());

        let mut op_ids = HashMap::new();
        op_ids.insert(CONSOLE_PRINTLN_OP.to_string(), 0);
        op_ids.insert(STDERR_EPRINTLN_OP.to_string(), 1);

        let mut pool = Self {
            buf,
            strings: HashMap::new(),
            descs: HashMap::new(),
            op_ids,
            next_op_id: 2,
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
        pool
    }

    fn align8(&mut self) {
        while !(8 + self.buf.len()).is_multiple_of(8) {
            self.buf.push(0);
        }
    }

    /// 文字列リテラル `[byte_len: u32][utf8_bytes...]` を静的領域に配置し、メモリアドレスを返す。
    pub fn intern_str(&mut self, s: &str) -> u32 {
        if let Some(&ptr) = self.strings.get(s) {
            return ptr;
        }
        self.align8();
        let ptr = 8 + self.buf.len() as u32;
        self.buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
        self.buf.extend_from_slice(s.as_bytes());
        self.align8();
        self.strings.insert(s.to_string(), ptr);
        ptr
    }

    pub fn intern_op_id(&mut self, op_name: &str) -> i32 {
        if let Some(&id) = self.op_ids.get(op_name) {
            return id;
        }
        let id = self.next_op_id;
        self.next_op_id += 1;
        self.op_ids.insert(op_name.to_string(), id);
        id
    }

    /// `PhysicalRep` の実行時型記述子 `RepDesc` を静的領域に配置し、アドレスを返す。
    pub fn intern_desc(&mut self, program: &Program, rep: &PhysicalRep) -> u32 {
        if let Some(&ptr) = self.descs.get(rep) {
            return ptr;
        }
        match rep {
            PhysicalRep::Unit | PhysicalRep::Never => self.push_words(rep, &[DESC_UNIT]),
            PhysicalRep::Bool => self.push_words(rep, &[DESC_BOOL]),
            PhysicalRep::Int(IntRep::UInt8) => self.push_words(rep, &[DESC_INT_U8]),
            PhysicalRep::Int(IntRep::Int32) => self.push_words(rep, &[DESC_INT_32]),
            PhysicalRep::Int(IntRep::Int53 | IntRep::Int64) => self.push_words(rep, &[DESC_INT_64]),
            PhysicalRep::Float64 => self.push_words(rep, &[DESC_FLOAT]),
            PhysicalRep::Str => self.push_words(rep, &[DESC_STR]),
            PhysicalRep::Ref(_) => self.push_words(rep, &[DESC_REF]),
            PhysicalRep::Fn { .. } => self.push_words(rep, &[DESC_FN]),
            PhysicalRep::Vec(elem) => {
                let ed = self.intern_desc(program, elem);
                self.push_words(rep, &[DESC_VEC, ed])
            }
            PhysicalRep::Struct(sid) => {
                let Some(sdef) = program.struct_def(*sid) else {
                    return self.push_words(rep, &[DESC_UNIT]);
                };
                // 自己再帰・相互再帰構造体で無限再帰しないよう、先に領域予約と `descs` 登録を行う。
                let mut init = vec![0u32; 4 + sdef.fields.len() * 2];
                init[0] = DESC_STRUCT;
                init[1] = u32::from(sdef.is_tuple);
                init[3] = sdef.fields.len() as u32;
                let (ptr, base_idx) = self.reserve_words(rep, &init);
                let name_ptr = self.intern_str(&sdef.name);
                self.patch_word(base_idx + 8, name_ptr);
                for (i, (fname, frep)) in sdef.fields.iter().enumerate() {
                    let fn_ptr = self.intern_str(fname);
                    let fd_ptr = self.intern_desc(program, frep);
                    self.patch_word(base_idx + 16 + i * 8, fn_ptr);
                    self.patch_word(base_idx + 20 + i * 8, fd_ptr);
                }
                ptr
            }
            PhysicalRep::Enum(eid) => {
                let Some(edef) = program.enum_def(*eid) else {
                    return self.push_words(rep, &[DESC_UNIT]);
                };
                // 自己再帰・相互再帰列挙型（例: `VNode -> Vec<VNode> -> VNode`）を解決できるよう先行予約する。
                let mut init = vec![0u32; 2 + edef.variants.len()];
                init[0] = DESC_ENUM;
                init[1] = edef.variants.len() as u32;
                let (ptr, base_idx) = self.reserve_words(rep, &init);
                for (v_idx, vdef) in edef.variants.iter().enumerate() {
                    let vn_ptr = self.intern_str(&vdef.name);
                    let mut fdescs = Vec::with_capacity(vdef.fields.len());
                    for frep in &vdef.fields {
                        fdescs.push(self.intern_desc(program, frep));
                    }
                    self.align8();
                    let vinfo_ptr = 8 + self.buf.len() as u32;
                    self.buf.extend_from_slice(&vn_ptr.to_le_bytes());
                    self.buf
                        .extend_from_slice(&(fdescs.len() as u32).to_le_bytes());
                    for fd in fdescs {
                        self.buf.extend_from_slice(&fd.to_le_bytes());
                    }
                    self.patch_word(base_idx + 8 + v_idx * 4, vinfo_ptr);
                }
                ptr
            }
        }
    }

    fn reserve_words(&mut self, key: &PhysicalRep, words: &[u32]) -> (u32, usize) {
        self.align8();
        let base_idx = self.buf.len();
        let ptr = 8 + base_idx as u32;
        for w in words {
            self.buf.extend_from_slice(&w.to_le_bytes());
        }
        self.descs.insert(key.clone(), ptr);
        (ptr, base_idx)
    }

    fn patch_word(&mut self, byte_offset: usize, val: u32) {
        self.buf[byte_offset..byte_offset + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn push_words(&mut self, key: &PhysicalRep, words: &[u32]) -> u32 {
        self.reserve_words(key, words).0
    }

    /// 静的データを確定し、`(オフセット 8 からのバイト列, ヒープ開始オフセット)` を返す。
    pub fn finalize(mut self) -> (Vec<u8>, u32) {
        while !(8 + self.buf.len()).is_multiple_of(16) {
            self.buf.push(0);
        }
        let heap_base = 8 + self.buf.len() as u32;
        self.buf[0..4].copy_from_slice(&heap_base.to_le_bytes());
        (self.buf, heap_base)
    }
}
