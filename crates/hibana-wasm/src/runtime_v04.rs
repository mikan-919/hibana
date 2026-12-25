//! Hibana v0.4 WASM ランタイム補助関数群（`Stderr`・`ceil`/`round`・文字列検索・`char_from_code`）。

use crate::encode::{BlockType, ValType, WasmFnBuilder};
use crate::layout::StaticDataPool;
use crate::runtime::RuntimeFnIds;

/// `$root_eprintln(msg_ptr: i32, outer_ctx: i32, env_ptr: i32) -> i32`
pub fn build_root_eprintln(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(3);
    if let Some(write_fn) = rt.imp_write {
        f.i32_const(2)
            .local_get(0)
            .i32_const(4)
            .op(0x6A)
            .local_get(0)
            .i32_load(0)
            .call(write_fn);
        f.i32_const(2)
            .i32_const((pool.str_newline + 4) as i32)
            .i32_const(1)
            .call(write_fn);
    }
    f.i32_const(0);
    f.finish_body()
}

/// `$fceil(x: f64, line: i32) -> i64`
pub fn build_fceil(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let cl = f.alloc_local(ValType::F64);
    f.local_get(0)
        .op(0xBD)
        .i64_const(52)
        .op(0x88)
        .i64_const(0x7FF)
        .op(0x83)
        .i64_const(0x7FF)
        .op(0x51)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(1)
        .call(rt.fail)
        .end();
    f.local_get(0).op(0x9B).local_set(cl);
    f.local_get(cl)
        .f64_const(-9_223_372_036_854_775_808.0)
        .op(0x63)
        .local_get(cl)
        .f64_const(9_223_372_036_854_775_808.0)
        .op(0x66)
        .op(0x72)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(1)
        .call(rt.fail)
        .end();
    f.local_get(cl).op(0xB0);
    f.finish_body()
}

/// `$fround(x: f64, line: i32) -> i64` (half-away-from-zero)
pub fn build_fround(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let ax = f.alloc_local(ValType::F64);
    let fl = f.alloc_local(ValType::F64);
    let mag = f.alloc_local(ValType::F64);
    let r = f.alloc_local(ValType::F64);

    f.local_get(0)
        .op(0xBD)
        .i64_const(52)
        .op(0x88)
        .i64_const(0x7FF)
        .op(0x83)
        .i64_const(0x7FF)
        .op(0x51)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(1)
        .call(rt.fail)
        .end();

    f.local_get(0).op(0x99).local_tee(ax).op(0x9C).local_set(fl);
    f.local_get(fl)
        .f64_const(1.0)
        .op(0xA0)
        .local_get(fl)
        .local_get(ax)
        .local_get(fl)
        .op(0xA1)
        .f64_const(0.5)
        .op(0x66)
        .select()
        .local_set(mag);

    f.local_get(mag)
        .op(0x9A)
        .local_get(mag)
        .local_get(0)
        .f64_const(0.0)
        .op(0x63)
        .select()
        .local_set(r);

    f.local_get(r)
        .f64_const(-9_223_372_036_854_775_808.0)
        .op(0x63)
        .local_get(r)
        .f64_const(9_223_372_036_854_775_808.0)
        .op(0x66)
        .op(0x72)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_overflow as i32)
        .local_get(1)
        .call(rt.fail)
        .end();
    f.local_get(r).op(0xB0);
    f.finish_body()
}

/// `$str_ends_with(s: i32, sfx: i32) -> i32`
pub fn build_str_ends_with() -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let ls = f.alloc_local(ValType::I32);
    let lp = f.alloc_local(ValType::I32);
    let off = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_set(ls);
    f.local_get(1).i32_load(0).local_set(lp);
    f.local_get(lp)
        .local_get(ls)
        .op(0x4A)
        .if_(BlockType::Empty)
        .i32_const(0)
        .return_()
        .end();
    f.local_get(ls).local_get(lp).op(0x6B).local_set(off);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i).local_get(lp).op(0x4E).br_if(1);
    f.local_get(0)
        .local_get(off)
        .op(0x6A)
        .local_get(i)
        .op(0x6A)
        .i32_load8_u(4)
        .local_get(1)
        .local_get(i)
        .op(0x6A)
        .i32_load8_u(4)
        .op(0x47)
        .if_(BlockType::Empty)
        .i32_const(0)
        .return_()
        .end();
    f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    f.br(0).end().end();
    f.i32_const(1);
    f.finish_body()
}

/// `$str_contains(s: i32, needle: i32) -> i32`
pub fn build_str_contains() -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let ls = f.alloc_local(ValType::I32);
    let ln = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let j = f.alloc_local(ValType::I32);
    let ok = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_set(ls);
    f.local_get(1).i32_load(0).local_tee(ln).op(0x45);
    f.if_(BlockType::Empty).i32_const(1).return_().end();
    f.local_get(ln)
        .local_get(ls)
        .op(0x4A)
        .if_(BlockType::Empty)
        .i32_const(0)
        .return_()
        .end();

    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i)
        .local_get(ln)
        .op(0x6A)
        .local_get(ls)
        .op(0x4A)
        .br_if(1);
    f.i32_const(1).local_set(ok);
    f.i32_const(0).local_set(j);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(j).local_get(ln).op(0x4E).br_if(1);
    f.local_get(0)
        .local_get(i)
        .op(0x6A)
        .local_get(j)
        .op(0x6A)
        .i32_load8_u(4)
        .local_get(1)
        .local_get(j)
        .op(0x6A)
        .i32_load8_u(4)
        .op(0x47)
        .if_(BlockType::Empty)
        .i32_const(0)
        .local_set(ok)
        .br(2)
        .end();
    f.local_get(j).i32_const(1).op(0x6A).local_set(j);
    f.br(0).end().end();

    f.local_get(ok)
        .if_(BlockType::Empty)
        .i32_const(1)
        .return_()
        .end();
    f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    f.br(0).end().end();
    f.i32_const(0);
    f.finish_body()
}

/// `$str_index_of(s: i32, needle: i32) -> i32` (`Option<int[i >= 0]>`)
pub fn build_str_index_of(rt: &RuntimeFnIds) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let ls = f.alloc_local(ValType::I32);
    let ln = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let j = f.alloc_local(ValType::I32);
    let ok = f.alloc_local(ValType::I32);
    let cp = f.alloc_local(ValType::I64);
    let res = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_set(ls);
    f.local_get(1).i32_load(0).local_set(ln);
    f.local_get(ln)
        .local_get(ls)
        .op(0x4A)
        .if_(BlockType::Empty)
        .i32_const(8)
        .call(rt.alloc)
        .local_tee(res)
        .i32_const(0)
        .i32_store(0)
        .local_get(res)
        .return_()
        .end();

    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i)
        .local_get(ln)
        .op(0x6A)
        .local_get(ls)
        .op(0x4A)
        .br_if(1);
    f.i32_const(1).local_set(ok);
    f.i32_const(0).local_set(j);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(j).local_get(ln).op(0x4E).br_if(1);
    f.local_get(0)
        .local_get(i)
        .op(0x6A)
        .local_get(j)
        .op(0x6A)
        .i32_load8_u(4)
        .local_get(1)
        .local_get(j)
        .op(0x6A)
        .i32_load8_u(4)
        .op(0x47)
        .if_(BlockType::Empty)
        .i32_const(0)
        .local_set(ok)
        .br(2)
        .end();
    f.local_get(j).i32_const(1).op(0x6A).local_set(j);
    f.br(0).end().end();

    f.local_get(ok).if_(BlockType::Empty);
    {
        f.i32_const(16).call(rt.alloc).local_set(res);
        f.local_get(res).i32_const(1).i32_store(0);
        f.local_get(res).local_get(cp).i64_store(8);
        f.local_get(res).return_();
    }
    f.end();

    f.local_get(i).local_get(ls).op(0x48).if_(BlockType::Empty);
    {
        f.local_get(0)
            .local_get(i)
            .op(0x6A)
            .i32_load8_u(4)
            .i32_const(0xC0)
            .op(0x71)
            .i32_const(0x80)
            .op(0x47)
            .if_(BlockType::Empty)
            .local_get(cp)
            .i64_const(1)
            .op(0x7C)
            .local_set(cp)
            .end();
    }
    f.end();
    f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    f.br(0).end().end();

    f.i32_const(8).call(rt.alloc).local_set(res);
    f.local_get(res).i32_const(0).i32_store(0);
    f.local_get(res);
    f.finish_body()
}

/// `$char_from_code(cp: i64) -> i32` (`Result<String, String>`)
pub fn build_char_from_code(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(1);
    let c = f.alloc_local(ValType::I32);
    let s = f.alloc_local(ValType::I32);
    let res = f.alloc_local(ValType::I32);

    f.local_get(0)
        .i64_const(0)
        .op(0x53)
        .local_get(0)
        .i64_const(0x10FFFF)
        .op(0x55)
        .op(0x72)
        .local_get(0)
        .i64_const(0xD800)
        .op(0x59)
        .local_get(0)
        .i64_const(0xDFFF)
        .op(0x57)
        .op(0x71)
        .op(0x72)
        .if_(BlockType::Empty);
    {
        f.i32_const(16).call(rt.alloc).local_set(res);
        f.local_get(res).i32_const(1).i32_store(0);
        f.local_get(res)
            .i32_const(pool.msg_bad_scalar as i32)
            .i32_store(8);
        f.local_get(res).return_();
    }
    f.end();

    f.local_get(0).op(0xA7).local_set(c);
    f.i32_const(8).call(rt.alloc).local_set(s);
    f.local_get(c)
        .i32_const(0x7F)
        .op(0x4D)
        .if_(BlockType::Empty);
    {
        f.local_get(s).i32_const(1).i32_store(0);
        f.local_get(s).local_get(c).i32_store8(4);
    }
    f.else_();
    {
        f.local_get(c)
            .i32_const(0x7FF)
            .op(0x4D)
            .if_(BlockType::Empty);
        {
            f.local_get(s).i32_const(2).i32_store(0);
            f.local_get(s)
                .local_get(c)
                .i32_const(6)
                .op(0x76)
                .i32_const(0xC0)
                .op(0x72)
                .i32_store8(4);
            f.local_get(s)
                .local_get(c)
                .i32_const(0x3F)
                .op(0x71)
                .i32_const(0x80)
                .op(0x72)
                .i32_store8(5);
        }
        f.else_();
        {
            f.local_get(c)
                .i32_const(0xFFFF)
                .op(0x4D)
                .if_(BlockType::Empty);
            {
                f.local_get(s).i32_const(3).i32_store(0);
                f.local_get(s)
                    .local_get(c)
                    .i32_const(12)
                    .op(0x76)
                    .i32_const(0xE0)
                    .op(0x72)
                    .i32_store8(4);
                f.local_get(s)
                    .local_get(c)
                    .i32_const(6)
                    .op(0x76)
                    .i32_const(0x3F)
                    .op(0x71)
                    .i32_const(0x80)
                    .op(0x72)
                    .i32_store8(5);
                f.local_get(s)
                    .local_get(c)
                    .i32_const(0x3F)
                    .op(0x71)
                    .i32_const(0x80)
                    .op(0x72)
                    .i32_store8(6);
            }
            f.else_();
            {
                f.local_get(s).i32_const(4).i32_store(0);
                f.local_get(s)
                    .local_get(c)
                    .i32_const(18)
                    .op(0x76)
                    .i32_const(0xF0)
                    .op(0x72)
                    .i32_store8(4);
                f.local_get(s)
                    .local_get(c)
                    .i32_const(12)
                    .op(0x76)
                    .i32_const(0x3F)
                    .op(0x71)
                    .i32_const(0x80)
                    .op(0x72)
                    .i32_store8(5);
                f.local_get(s)
                    .local_get(c)
                    .i32_const(6)
                    .op(0x76)
                    .i32_const(0x3F)
                    .op(0x71)
                    .i32_const(0x80)
                    .op(0x72)
                    .i32_store8(6);
                f.local_get(s)
                    .local_get(c)
                    .i32_const(0x3F)
                    .op(0x71)
                    .i32_const(0x80)
                    .op(0x72)
                    .i32_store8(7);
            }
            f.end();
        }
        f.end();
    }
    f.end();

    f.i32_const(16).call(rt.alloc).local_set(res);
    f.local_get(res).i32_const(0).i32_store(0);
    f.local_get(res).local_get(s).i32_store(8);
    f.local_get(res);
    f.finish_body()
}
