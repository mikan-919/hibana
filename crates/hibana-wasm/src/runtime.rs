//! 純 WASM バイトコードのランタイム補助関数群（アロケータ・エラー停止・64bit 境界検査・べき乗・文脈探索・構造等値）。

use crate::encode::{BlockType, ValType, WasmFnBuilder};
use crate::layout::{
    DESC_BOOL, DESC_ENUM, DESC_FLOAT, DESC_INT_32, DESC_INT_64, DESC_INT_U8, DESC_REF, DESC_STR,
    DESC_STRUCT, DESC_UNIT, DESC_VEC, FAILURE_OFFSET, G_HEAP_PTR, G_UNWIND_ACTIVE, StaticDataPool,
};

/// ランタイム関数の WASM 関数インデックス束。
#[derive(Debug, Clone, Copy, Default)]
pub struct RuntimeFnIds {
    pub imp_write: Option<u32>,
    pub imp_fpow: Option<u32>,
    pub imp_frem: Option<u32>,
    pub imp_ffmt: Option<u32>,
    pub alloc: u32,
    pub reset: u32,
    pub fail: u32,
    pub memcopy: u32,
    pub chku8: u32,
    pub chk32: u32,
    pub chk53: u32,
    pub add64_chk: u32,
    pub sub64_chk: u32,
    pub mul64_chk: u32,
    pub div64: u32,
    pub rem64: u32,
    pub neg64_chk: u32,
    pub ipow64: u32,
    pub fchk: u32,
    pub fdiv: u32,
    pub fsqrt: u32,
    pub ffloor: u32,
    pub fceil: u32,
    pub fround: u32,
    pub find_ctx: u32,
    pub root_println: u32,
    pub root_eprintln: u32,
    pub str_eq: u32,
    pub str_cmp: u32,
    pub str_cat: u32,
    pub utf8_len: u32,
    pub str_slice: u32,
    pub str_starts_with: u32,
    pub str_ends_with: u32,
    pub str_contains: u32,
    pub str_index_of: u32,
    pub str_split: u32,
    pub str_code: u32,
    pub char_from_code: u32,
    pub parse_int: u32,
    pub parse_float: u32,
    pub str_to_utf8_bytes: u32,
    pub str_from_utf8_bytes: u32,
    pub i64_str: u32,
    pub quote_str: u32,
    pub show_any: u32,
    pub deep_eq_any: u32,
    pub vec_push_u8: u32,
    pub vec_push_32: u32,
    pub vec_push_64: u32,
    pub vec_set_u8: u32,
    pub vec_set_32: u32,
    pub vec_set_64: u32,
}

/// `$alloc(size: i32) -> i32`: 8 バイト境界のバンプアロケータ（不足時は `memory.grow`）。
pub fn build_alloc(heap_init: u32) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(1);
    let aligned = f.alloc_local(ValType::I32);
    let base = f.alloc_local(ValType::I32);
    let next = f.alloc_local(ValType::I32);
    let need_pages = f.alloc_local(ValType::I32);
    let _ = heap_init;

    // aligned = (max(size, 1) + 7) & !7
    f.local_get(0)
        .i32_const(1)
        .local_get(0)
        .i32_const(1)
        .op(0x4A) // i32.gt_s
        .select()
        .i32_const(7)
        .op(0x6A) // i32.add
        .i32_const(-8)
        .op(0x71) // i32.and
        .local_set(aligned);

    f.global_get(G_HEAP_PTR).local_tee(base);
    f.local_get(aligned).op(0x6A).local_tee(next); // next = base + aligned

    // if next > memory.size * 65536 => memory.grow
    f.memory_size().i32_const(16).op(0x74); // shl 16
    f.op(0x4B); // i32.gt_u
    f.if_(BlockType::Empty);
    {
        // need_pages = ((next - memory.size*65536) + 65535) >> 16, min 4 pages
        f.local_get(next)
            .memory_size()
            .i32_const(16)
            .op(0x74)
            .op(0x6B) // sub
            .i32_const(65535)
            .op(0x6A)
            .i32_const(16)
            .op(0x76) // shr_u
            .i32_const(4)
            .op(0x6A) // +4 pages headroom
            .local_set(need_pages);
        f.local_get(need_pages)
            .memory_grow()
            .i32_const(-1)
            .op(0x46) // eq
            .if_(BlockType::Empty)
            .unreachable()
            .end();
    }
    f.end();

    f.local_get(next).global_set(G_HEAP_PTR);
    f.local_get(base);
    f.finish_body()
}

/// `__hibana_reset()`: 失敗オフセットとアンワインド状態をクリアする（ヒープ上の永続値は保持）。
pub fn build_reset() -> Vec<u8> {
    let mut f = WasmFnBuilder::new(0);
    f.i32_const(FAILURE_OFFSET as i32).i64_const(0).i64_store(0);
    f.i32_const(0).global_set(G_UNWIND_ACTIVE);
    f.finish_body()
}

/// `$fail(msg_ptr: i32, line: i32)`: `FAILURE_OFFSET` に記録して `unreachable` トラップを発火する。
pub fn build_fail() -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    f.i32_const(FAILURE_OFFSET as i32).local_get(0).i32_store(0);
    f.i32_const((FAILURE_OFFSET + 4) as i32)
        .local_get(1)
        .i32_store(0);
    f.unreachable();
    f.finish_body()
}

/// `$memcopy(dst: i32, src: i32, len: i32)`: バイト単位コピー。
pub fn build_memcopy() -> Vec<u8> {
    let mut f = WasmFnBuilder::new(3);
    let i = f.alloc_local(ValType::I32);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i).local_get(2).op(0x4E).br_if(1); // i >= len => break (ge_s)
    f.local_get(0)
        .local_get(i)
        .op(0x6A)
        .local_get(1)
        .local_get(i)
        .op(0x6A)
        .i32_load8_u(0)
        .i32_store8(0);
    f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    f.br(0).end().end();
    f.finish_body()
}

/// `$chku8(x: i32, line: i32) -> i32`: `0 <= x <= 255` 検査。
pub fn build_chku8(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    // unsigned comparison x >u 255 catches both x < 0 and x > 255!
    f.local_get(0)
        .i32_const(255)
        .op(0x4B) // i32.gt_u
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(1)
        .call(rt.fail)
        .end();
    f.local_get(0);
    f.finish_body()
}

/// `$chk32(x: i64, line: i32) -> i32`: `i32::MIN <= x <= i32::MAX` 検査＋縮小。
pub fn build_chk32(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    f.local_get(0)
        .i64_const(i64::from(i32::MIN))
        .op(0x53) // i64.lt_s
        .local_get(0)
        .i64_const(i64::from(i32::MAX))
        .op(0x55) // i64.gt_s
        .op(0x72) // i32.or
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(1)
        .call(rt.fail)
        .end();
    f.local_get(0).op(0xA7); // i32.wrap_i64
    f.finish_body()
}

/// `$chk53(x: i64, line: i32) -> i64`: `-(2^53 - 1) <= x <= 2^53 - 1` 検査。
pub fn build_chk53(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    f.local_get(0)
        .i64_const(-9_007_199_254_740_991)
        .op(0x53)
        .local_get(0)
        .i64_const(9_007_199_254_740_991)
        .op(0x55)
        .op(0x72)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(1)
        .call(rt.fail)
        .end();
    f.local_get(0);
    f.finish_body()
}

/// `$add64_chk(a: i64, b: i64, line: i32) -> i64`
pub fn build_add64_chk(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(3);
    let r = f.alloc_local(ValType::I64);
    f.local_get(0).local_get(1).op(0x7C).local_set(r); // i64.add
    // ((a ^ r) & (b ^ r)) < 0
    f.local_get(0)
        .local_get(r)
        .op(0x85) // i64.xor
        .local_get(1)
        .local_get(r)
        .op(0x85)
        .op(0x83) // i64.and
        .i64_const(0)
        .op(0x53) // i64.lt_s
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(2)
        .call(rt.fail)
        .end();
    f.local_get(r);
    f.finish_body()
}

/// `$sub64_chk(a: i64, b: i64, line: i32) -> i64`
pub fn build_sub64_chk(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(3);
    let r = f.alloc_local(ValType::I64);
    f.local_get(0).local_get(1).op(0x7D).local_set(r); // i64.sub
    // ((a ^ b) & (a ^ r)) < 0
    f.local_get(0)
        .local_get(1)
        .op(0x85)
        .local_get(0)
        .local_get(r)
        .op(0x85)
        .op(0x83)
        .i64_const(0)
        .op(0x53)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(2)
        .call(rt.fail)
        .end();
    f.local_get(r);
    f.finish_body()
}

/// `$mul64_chk(a: i64, b: i64, line: i32) -> i64`
pub fn build_mul64_chk(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(3);
    let r = f.alloc_local(ValType::I64);
    f.local_get(0).local_get(1).op(0x7E).local_set(r); // i64.mul
    // if (a == -1 && b == MIN) || (b == -1 && a == MIN) => fail
    f.local_get(0)
        .i64_const(-1)
        .op(0x51) // i64.eq
        .local_get(1)
        .i64_const(i64::MIN)
        .op(0x51)
        .op(0x71) // i32.and
        .local_get(1)
        .i64_const(-1)
        .op(0x51)
        .local_get(0)
        .i64_const(i64::MIN)
        .op(0x51)
        .op(0x71)
        .op(0x72) // i32.or
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(2)
        .call(rt.fail)
        .end();
    // if a != 0 && a != -1 { if (r / a) != b => fail }
    f.local_get(0)
        .i64_const(0)
        .op(0x52) // ne
        .local_get(0)
        .i64_const(-1)
        .op(0x52)
        .op(0x71)
        .if_(BlockType::Empty)
        .local_get(r)
        .local_get(0)
        .op(0x7F) // i64.div_s
        .local_get(1)
        .op(0x52) // ne
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(2)
        .call(rt.fail)
        .end()
        .end();
    f.local_get(r);
    f.finish_body()
}

/// `$div64(a: i64, b: i64, checked: i32, line: i32) -> i64`
pub fn build_div64(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(4);
    f.local_get(1)
        .op(0x50) // i64.eqz
        .if_(BlockType::Empty)
        .i32_const(pool.msg_div_zero as i32)
        .local_get(3)
        .call(rt.fail)
        .end();
    f.local_get(0)
        .i64_const(i64::MIN)
        .op(0x51)
        .local_get(1)
        .i64_const(-1)
        .op(0x51)
        .op(0x71)
        .if_(BlockType::Empty)
        .local_get(2)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(3)
        .call(rt.fail)
        .end()
        .i64_const(i64::MIN)
        .return_()
        .end();
    f.local_get(0).local_get(1).op(0x7F); // i64.div_s
    f.finish_body()
}

/// `$rem64(a: i64, b: i64, checked: i32, line: i32) -> i64`
pub fn build_rem64(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(4);
    f.local_get(1)
        .op(0x50)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_div_zero as i32)
        .local_get(3)
        .call(rt.fail)
        .end();
    f.local_get(0)
        .i64_const(i64::MIN)
        .op(0x51)
        .local_get(1)
        .i64_const(-1)
        .op(0x51)
        .op(0x71)
        .if_(BlockType::Empty)
        .i64_const(0)
        .return_()
        .end();
    f.local_get(0).local_get(1).op(0x81); // i64.rem_s
    f.finish_body()
}

/// `$neg64_chk(a: i64, line: i32) -> i64`
pub fn build_neg64_chk(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    f.local_get(0)
        .i64_const(i64::MIN)
        .op(0x51)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(1)
        .call(rt.fail)
        .end();
    f.i64_const(0).local_get(0).op(0x7D); // 0 - a
    f.finish_body()
}

/// `$ipow64(base: i64, exp: i64, line: i32) -> i64`
pub fn build_ipow64(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(3);
    let acc = f.alloc_local(ValType::I64);
    let b = f.alloc_local(ValType::I64);
    let e = f.alloc_local(ValType::I64);

    f.local_get(1)
        .i64_const(0)
        .op(0x53) // exp < 0
        .if_(BlockType::Empty)
        .i32_const(pool.msg_neg_exp as i32)
        .local_get(2)
        .call(rt.fail)
        .end();
    f.local_get(1)
        .op(0x50)
        .local_get(0)
        .i64_const(1)
        .op(0x51)
        .op(0x72)
        .if_(BlockType::Empty)
        .i64_const(1)
        .return_()
        .end();
    f.local_get(0)
        .i64_const(-1)
        .op(0x51)
        .if_(BlockType::Empty)
        .i64_const(1)
        .i64_const(-1)
        .local_get(1)
        .i64_const(1)
        .op(0x83) // exp & 1
        .op(0x50) // == 0
        .select()
        .return_()
        .end();
    f.local_get(0)
        .op(0x50)
        .if_(BlockType::Empty)
        .i64_const(0)
        .return_()
        .end();

    f.i64_const(1).local_set(acc);
    f.local_get(0).local_set(b);
    f.local_get(1).local_set(e);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(e).op(0x50).br_if(1); // e == 0 => break
    f.local_get(e)
        .i64_const(1)
        .op(0x83)
        .i64_const(1)
        .op(0x51)
        .if_(BlockType::Empty)
        .local_get(acc)
        .local_get(b)
        .local_get(2)
        .call(rt.mul64_chk)
        .local_set(acc)
        .end();
    f.local_get(e).i64_const(1).op(0x88).local_set(e); // shr_u
    f.local_get(e)
        .i64_const(0)
        .op(0x56) // gt_u
        .if_(BlockType::Empty)
        .local_get(b)
        .local_get(b)
        .local_get(2)
        .call(rt.mul64_chk)
        .local_set(b)
        .end();
    f.br(0).end().end();
    f.local_get(acc);
    f.finish_body()
}

/// `$fchk(x: f64, line: i32) -> f64`
pub fn build_fchk(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    f.local_get(0)
        .op(0xBD) // i64.reinterpret_f64
        .i64_const(52)
        .op(0x88) // shr_u
        .i64_const(0x7FF)
        .op(0x83)
        .i64_const(0x7FF)
        .op(0x51)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_non_finite as i32)
        .local_get(1)
        .call(rt.fail)
        .end();
    f.local_get(0);
    f.finish_body()
}

/// `$fdiv(a: f64, b: f64, line: i32) -> f64`
pub fn build_fdiv(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(3);
    f.local_get(1)
        .f64_const(0.0)
        .op(0x61) // f64.eq
        .if_(BlockType::Empty)
        .i32_const(pool.msg_div_zero as i32)
        .local_get(2)
        .call(rt.fail)
        .end();
    f.local_get(0)
        .local_get(1)
        .op(0xA3) // f64.div
        .local_get(2)
        .call(rt.fchk);
    f.finish_body()
}

/// `$fsqrt(x: f64, line: i32) -> f64`
pub fn build_fsqrt(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    f.local_get(0)
        .f64_const(0.0)
        .op(0x63) // f64.lt
        .if_(BlockType::Empty)
        .i32_const(pool.msg_sqrt_neg as i32)
        .local_get(1)
        .call(rt.fail)
        .end();
    f.local_get(0).op(0x9F).local_get(1).call(rt.fchk); // f64.sqrt
    f.finish_body()
}

/// `$ffloor(x: f64, line: i32) -> i64`
pub fn build_ffloor(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let fl = f.alloc_local(ValType::F64);
    f.local_get(0)
        .op(0x9C)
        .local_get(1)
        .call(rt.fchk)
        .local_set(fl); // f64.floor
    f.local_get(fl)
        .f64_const(-9_223_372_036_854_775_808.0)
        .op(0x63) // lt
        .local_get(fl)
        .f64_const(9_223_372_036_854_775_808.0)
        .op(0x66) // ge
        .op(0x72)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(1)
        .call(rt.fail)
        .end();
    f.local_get(fl).op(0xB0); // i64.trunc_f64_s
    f.finish_body()
}

/// `$find_ctx(ctx: i32, op_id: i32, line: i32) -> i32`
pub fn build_find_ctx(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(3);
    let cur = f.alloc_local(ValType::I32);
    f.local_get(0).local_set(cur);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(cur).op(0x45).br_if(1); // cur == 0 => break
    f.local_get(cur)
        .i32_load(0)
        .local_get(1)
        .op(0x46) // op_id match
        .if_(BlockType::Empty)
        .local_get(cur)
        .return_()
        .end();
    f.local_get(cur).i32_load(16).local_set(cur); // up_ctx
    f.br(0).end().end();
    f.i32_const(pool.msg_unhandled_op as i32)
        .local_get(2)
        .call(rt.fail);
    f.i32_const(0);
    f.finish_body()
}

/// `$root_println(msg_ptr: i32, outer_ctx: i32, env_ptr: i32) -> i32`
pub fn build_root_println(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(3);
    if let Some(write_fn) = rt.imp_write {
        // write(1, msg_ptr + 4, load32(msg_ptr))
        f.i32_const(1)
            .local_get(0)
            .i32_const(4)
            .op(0x6A)
            .local_get(0)
            .i32_load(0)
            .call(write_fn);
        // write(1, newline + 4, 1)
        f.i32_const(1)
            .i32_const((pool.str_newline + 4) as i32)
            .i32_const(1)
            .call(write_fn);
    }
    f.i32_const(0);
    f.finish_body()
}

/// `$deep_eq_any(a_bits: i64, b_bits: i64, desc_ptr: i32) -> i32`
pub fn build_deep_eq_any(rt: &RuntimeFnIds) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(3);
    let kind = f.alloc_local(ValType::I32);
    let pa = f.alloc_local(ValType::I32);
    let pb = f.alloc_local(ValType::I32);
    let n = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let sub_desc = f.alloc_local(ValType::I32);
    let sub_kind = f.alloc_local(ValType::I32);

    f.local_get(2).i32_load(0).local_set(kind);
    // Unit
    f.local_get(kind)
        .i32_const(DESC_UNIT as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .i32_const(1)
        .return_()
        .end();
    // Bool / IntU8 / Int32 / Int64 / Ref
    f.local_get(kind)
        .i32_const(DESC_BOOL as i32)
        .op(0x46)
        .local_get(kind)
        .i32_const(DESC_INT_U8 as i32)
        .op(0x46)
        .op(0x72)
        .local_get(kind)
        .i32_const(DESC_INT_32 as i32)
        .op(0x46)
        .op(0x72)
        .local_get(kind)
        .i32_const(DESC_INT_64 as i32)
        .op(0x46)
        .op(0x72)
        .local_get(kind)
        .i32_const(DESC_REF as i32)
        .op(0x46)
        .op(0x72)
        .if_(BlockType::Empty)
        .local_get(0)
        .local_get(1)
        .op(0x51) // i64.eq
        .return_()
        .end();
    // Float64 (IEEE 754 f64.eq so -0.0 == +0.0)
    f.local_get(kind)
        .i32_const(DESC_FLOAT as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(0)
        .op(0xBF) // f64.reinterpret_i64
        .local_get(1)
        .op(0xBF)
        .op(0x61) // f64.eq
        .return_()
        .end();
    // Str
    f.local_get(0).op(0xA7).local_set(pa);
    f.local_get(1).op(0xA7).local_set(pb);
    f.local_get(kind)
        .i32_const(DESC_STR as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(pa)
        .local_get(pb)
        .call(rt.str_eq)
        .return_()
        .end();
    // Vec: [DESC_VEC, elem_desc]
    f.local_get(kind)
        .i32_const(DESC_VEC as i32)
        .op(0x46)
        .if_(BlockType::Empty);
    {
        f.local_get(pa)
            .i32_load(0)
            .local_tee(n)
            .local_get(pb)
            .i32_load(0)
            .op(0x47) // ne
            .if_(BlockType::Empty)
            .i32_const(0)
            .return_()
            .end();
        f.local_get(2)
            .i32_load(4)
            .local_tee(sub_desc)
            .i32_load(0)
            .local_set(sub_kind);
        f.i32_const(0).local_set(i);
        f.block(BlockType::Empty).loop_(BlockType::Empty);
        f.local_get(i).local_get(n).op(0x4E).br_if(1);
        emit_load_vec_elem_as_i64(&mut f, pa, i, sub_kind);
        emit_load_vec_elem_as_i64(&mut f, pb, i, sub_kind);
        f.local_get(sub_desc)
            .call(rt.deep_eq_any)
            .op(0x45) // eqz
            .if_(BlockType::Empty)
            .i32_const(0)
            .return_()
            .end();
        f.local_get(i).i32_const(1).op(0x6A).local_set(i);
        f.br(0).end().end();
        f.i32_const(1).return_();
    }
    f.end();
    // Struct: [DESC_STRUCT, is_tuple, name_ptr, field_count, (fname, fdesc)*]
    f.local_get(kind)
        .i32_const(DESC_STRUCT as i32)
        .op(0x46)
        .if_(BlockType::Empty);
    {
        f.local_get(2).i32_load(12).local_set(n);
        f.i32_const(0).local_set(i);
        f.block(BlockType::Empty).loop_(BlockType::Empty);
        f.local_get(i).local_get(n).op(0x4E).br_if(1);
        // field_desc at desc_ptr + 16 + i*8 + 4
        f.local_get(2)
            .local_get(i)
            .i32_const(8)
            .op(0x6C)
            .op(0x6A)
            .i32_load(20)
            .local_set(sub_desc);
        f.local_get(pa)
            .local_get(i)
            .i32_const(8)
            .op(0x6C)
            .op(0x6A)
            .i64_load(0);
        f.local_get(pb)
            .local_get(i)
            .i32_const(8)
            .op(0x6C)
            .op(0x6A)
            .i64_load(0);
        f.local_get(sub_desc)
            .call(rt.deep_eq_any)
            .op(0x45)
            .if_(BlockType::Empty)
            .i32_const(0)
            .return_()
            .end();
        f.local_get(i).i32_const(1).op(0x6A).local_set(i);
        f.br(0).end().end();
        f.i32_const(1).return_();
    }
    f.end();
    // Enum: [DESC_ENUM, variant_count, vinfo_ptr*]
    f.local_get(kind)
        .i32_const(DESC_ENUM as i32)
        .op(0x46)
        .if_(BlockType::Empty);
    {
        f.local_get(pa)
            .i32_load(0)
            .local_get(pb)
            .i32_load(0)
            .op(0x47)
            .if_(BlockType::Empty)
            .i32_const(0)
            .return_()
            .end();
        // vinfo_ptr = load32(desc_ptr + 8 + tag * 4)
        f.local_get(2)
            .local_get(pa)
            .i32_load(0)
            .i32_const(4)
            .op(0x6C)
            .op(0x6A)
            .i32_load(8)
            .local_set(sub_desc);
        f.local_get(sub_desc).i32_load(4).local_set(n);
        f.i32_const(0).local_set(i);
        f.block(BlockType::Empty).loop_(BlockType::Empty);
        f.local_get(i).local_get(n).op(0x4E).br_if(1);
        f.local_get(pa)
            .local_get(i)
            .i32_const(8)
            .op(0x6C)
            .op(0x6A)
            .i64_load(8);
        f.local_get(pb)
            .local_get(i)
            .i32_const(8)
            .op(0x6C)
            .op(0x6A)
            .i64_load(8);
        f.local_get(sub_desc)
            .local_get(i)
            .i32_const(4)
            .op(0x6C)
            .op(0x6A)
            .i32_load(8)
            .call(rt.deep_eq_any)
            .op(0x45)
            .if_(BlockType::Empty)
            .i32_const(0)
            .return_()
            .end();
        f.local_get(i).i32_const(1).op(0x6A).local_set(i);
        f.br(0).end().end();
        f.i32_const(1).return_();
    }
    f.end();
    f.i32_const(0);
    f.finish_body()
}

pub(crate) fn emit_load_vec_elem_as_i64(
    f: &mut WasmFnBuilder,
    vec_local: u32,
    idx_local: u32,
    elem_kind_local: u32,
) {
    // UInt8 => 1 byte unsigned; Int64 / Float => 8 bytes; others => 4 bytes signed
    f.local_get(elem_kind_local)
        .i32_const(DESC_INT_U8 as i32)
        .op(0x46)
        .if_(BlockType::Val(ValType::I64));
    {
        f.local_get(vec_local)
            .i32_load(8)
            .local_get(idx_local)
            .op(0x6A)
            .i32_load8_u(8)
            .op(0xAD); // i64.extend_i32_u
    }
    f.else_();
    {
        f.local_get(elem_kind_local)
            .i32_const(DESC_INT_64 as i32)
            .op(0x46)
            .local_get(elem_kind_local)
            .i32_const(DESC_FLOAT as i32)
            .op(0x46)
            .op(0x72)
            .if_(BlockType::Val(ValType::I64));
        {
            f.local_get(vec_local)
                .i32_load(8)
                .local_get(idx_local)
                .i32_const(8)
                .op(0x6C)
                .op(0x6A)
                .i64_load(8);
        }
        f.else_();
        {
            f.local_get(vec_local)
                .i32_load(8)
                .local_get(idx_local)
                .i32_const(4)
                .op(0x6C)
                .op(0x6A)
                .i32_load(8)
                .op(0xAC); // i64.extend_i32_s
        }
        f.end();
    }
    f.end();
}
