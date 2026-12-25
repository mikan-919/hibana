//! Hibana v0.4 WASM ランタイム補助関数群（厳密 `parse_float`・UTF-8 バイト列相互変換・RFC 3629 検証）。

use crate::encode::{BlockType, ValType, WasmFnBuilder};
use crate::layout::StaticDataPool;
use crate::runtime::RuntimeFnIds;

/// `$parse_float(s: i32) -> i32` (`Result<float, String>`)
pub fn build_parse_float(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(1);
    let len = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let neg = f.alloc_local(ValType::I32);
    let ch = f.alloc_local(ValType::I32);
    let d = f.alloc_local(ValType::I32);
    let int_cnt = f.alloc_local(ValType::I32);
    let frac_cnt = f.alloc_local(ValType::I32);
    let exp_cnt = f.alloc_local(ValType::I32);
    let sig = f.alloc_local(ValType::I32);
    let mant = f.alloc_local(ValType::I64);
    let e10 = f.alloc_local(ValType::I32);
    let exp_neg = f.alloc_local(ValType::I32);
    let exp_acc = f.alloc_local(ValType::I32);
    let val = f.alloc_local(ValType::F64);
    let pow = f.alloc_local(ValType::F64);
    let res = f.alloc_local(ValType::I32);

    let emit_err = |fb: &mut WasmFnBuilder| {
        fb.i32_const(16).call(rt.alloc).local_set(res);
        fb.local_get(res).i32_const(1).i32_store(0);
        fb.local_get(res)
            .i32_const(pool.msg_parse_float_err as i32)
            .i32_store(8);
        fb.local_get(res).return_();
    };

    f.local_get(0).i32_load(0).local_tee(len).op(0x45);
    f.if_(BlockType::Empty);
    emit_err(&mut f);
    f.end();

    f.local_get(0).i32_load8_u(4).local_set(ch);
    f.local_get(ch)
        .i32_const(b'-' as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .i32_const(1)
        .local_set(neg)
        .i32_const(1)
        .local_set(i)
        .else_()
        .local_get(ch)
        .i32_const(b'+' as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .i32_const(1)
        .local_set(i)
        .end()
        .end();

    // Integer digits
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i).local_get(len).op(0x4E).br_if(1);
    f.local_get(0)
        .local_get(i)
        .op(0x6A)
        .i32_load8_u(4)
        .local_set(ch);
    f.local_get(ch)
        .i32_const(b'0' as i32)
        .op(0x49)
        .local_get(ch)
        .i32_const(b'9' as i32)
        .op(0x4B)
        .op(0x72)
        .br_if(1);
    f.local_get(int_cnt)
        .i32_const(1)
        .op(0x6A)
        .local_set(int_cnt);
    f.local_get(ch).i32_const(b'0' as i32).op(0x6B).local_set(d);
    f.local_get(mant)
        .i64_const(0)
        .op(0x52)
        .local_get(d)
        .i32_const(0)
        .op(0x47)
        .op(0x72)
        .if_(BlockType::Empty);
    {
        f.local_get(sig)
            .i32_const(18)
            .op(0x48)
            .if_(BlockType::Empty);
        {
            f.local_get(mant)
                .i64_const(10)
                .op(0x7E)
                .local_get(d)
                .op(0xAD)
                .op(0x7C)
                .local_set(mant);
            f.local_get(sig).i32_const(1).op(0x6A).local_set(sig);
        }
        f.else_();
        {
            f.local_get(sig)
                .i32_const(18)
                .op(0x46)
                .local_get(d)
                .i32_const(5)
                .op(0x4E)
                .op(0x71)
                .if_(BlockType::Empty)
                .local_get(mant)
                .i64_const(1)
                .op(0x7C)
                .local_set(mant)
                .end();
            f.local_get(sig).i32_const(1).op(0x6A).local_set(sig);
            f.local_get(e10).i32_const(1).op(0x6A).local_set(e10);
        }
        f.end();
    }
    f.end();
    f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    f.br(0).end().end();

    f.local_get(int_cnt).op(0x45).if_(BlockType::Empty);
    emit_err(&mut f);
    f.end();

    // Optional fractional digits
    f.local_get(i).local_get(len).op(0x48).if_(BlockType::Empty);
    {
        f.local_get(0)
            .local_get(i)
            .op(0x6A)
            .i32_load8_u(4)
            .i32_const(b'.' as i32)
            .op(0x46)
            .if_(BlockType::Empty);
        {
            f.local_get(i).i32_const(1).op(0x6A).local_set(i);
            f.block(BlockType::Empty).loop_(BlockType::Empty);
            f.local_get(i).local_get(len).op(0x4E).br_if(1);
            f.local_get(0)
                .local_get(i)
                .op(0x6A)
                .i32_load8_u(4)
                .local_set(ch);
            f.local_get(ch)
                .i32_const(b'0' as i32)
                .op(0x49)
                .local_get(ch)
                .i32_const(b'9' as i32)
                .op(0x4B)
                .op(0x72)
                .br_if(1);
            f.local_get(frac_cnt)
                .i32_const(1)
                .op(0x6A)
                .local_set(frac_cnt);
            f.local_get(ch).i32_const(b'0' as i32).op(0x6B).local_set(d);
            f.local_get(mant)
                .i64_const(0)
                .op(0x52)
                .local_get(d)
                .i32_const(0)
                .op(0x47)
                .op(0x72)
                .if_(BlockType::Empty);
            {
                f.local_get(sig)
                    .i32_const(18)
                    .op(0x48)
                    .if_(BlockType::Empty);
                {
                    f.local_get(mant)
                        .i64_const(10)
                        .op(0x7E)
                        .local_get(d)
                        .op(0xAD)
                        .op(0x7C)
                        .local_set(mant);
                    f.local_get(sig).i32_const(1).op(0x6A).local_set(sig);
                    f.local_get(e10).i32_const(1).op(0x6B).local_set(e10);
                }
                f.else_();
                {
                    f.local_get(sig)
                        .i32_const(18)
                        .op(0x46)
                        .local_get(d)
                        .i32_const(5)
                        .op(0x4E)
                        .op(0x71)
                        .if_(BlockType::Empty)
                        .local_get(mant)
                        .i64_const(1)
                        .op(0x7C)
                        .local_set(mant)
                        .end();
                    f.local_get(sig).i32_const(1).op(0x6A).local_set(sig);
                }
                f.end();
            }
            f.else_();
            {
                f.local_get(e10).i32_const(1).op(0x6B).local_set(e10);
            }
            f.end();
            f.local_get(i).i32_const(1).op(0x6A).local_set(i);
            f.br(0).end().end();

            f.local_get(frac_cnt).op(0x45).if_(BlockType::Empty);
            emit_err(&mut f);
            f.end();
        }
        f.end();
    }
    f.end();

    // Optional exponent
    f.local_get(i).local_get(len).op(0x48).if_(BlockType::Empty);
    {
        f.local_get(0)
            .local_get(i)
            .op(0x6A)
            .i32_load8_u(4)
            .local_set(ch);
        f.local_get(ch)
            .i32_const(b'e' as i32)
            .op(0x46)
            .local_get(ch)
            .i32_const(b'E' as i32)
            .op(0x46)
            .op(0x72)
            .if_(BlockType::Empty);
        {
            f.local_get(i).i32_const(1).op(0x6A).local_set(i);
            f.local_get(i).local_get(len).op(0x48).if_(BlockType::Empty);
            {
                f.local_get(0)
                    .local_get(i)
                    .op(0x6A)
                    .i32_load8_u(4)
                    .local_set(ch);
                f.local_get(ch)
                    .i32_const(b'-' as i32)
                    .op(0x46)
                    .if_(BlockType::Empty)
                    .i32_const(1)
                    .local_set(exp_neg)
                    .local_get(i)
                    .i32_const(1)
                    .op(0x6A)
                    .local_set(i)
                    .else_()
                    .local_get(ch)
                    .i32_const(b'+' as i32)
                    .op(0x46)
                    .if_(BlockType::Empty)
                    .local_get(i)
                    .i32_const(1)
                    .op(0x6A)
                    .local_set(i)
                    .end()
                    .end();
            }
            f.end();

            f.block(BlockType::Empty).loop_(BlockType::Empty);
            f.local_get(i).local_get(len).op(0x4E).br_if(1);
            f.local_get(0)
                .local_get(i)
                .op(0x6A)
                .i32_load8_u(4)
                .local_set(ch);
            f.local_get(ch)
                .i32_const(b'0' as i32)
                .op(0x49)
                .local_get(ch)
                .i32_const(b'9' as i32)
                .op(0x4B)
                .op(0x72)
                .br_if(1);
            f.local_get(exp_cnt)
                .i32_const(1)
                .op(0x6A)
                .local_set(exp_cnt);
            f.local_get(exp_acc)
                .i32_const(10000)
                .op(0x48)
                .if_(BlockType::Empty)
                .local_get(exp_acc)
                .i32_const(10)
                .op(0x6C)
                .local_get(ch)
                .i32_const(b'0' as i32)
                .op(0x6B)
                .op(0x6A)
                .local_set(exp_acc)
                .end();
            f.local_get(i).i32_const(1).op(0x6A).local_set(i);
            f.br(0).end().end();

            f.local_get(exp_cnt).op(0x45).if_(BlockType::Empty);
            emit_err(&mut f);
            f.end();

            f.local_get(e10)
                .local_get(exp_acc)
                .op(0x6B)
                .local_get(e10)
                .local_get(exp_acc)
                .op(0x6A)
                .local_get(exp_neg)
                .select()
                .local_set(e10);
        }
        f.end();
    }
    f.end();

    f.local_get(i).local_get(len).op(0x47).if_(BlockType::Empty);
    emit_err(&mut f);
    f.end();

    f.local_get(mant).op(0x50).if_(BlockType::Empty);
    {
        f.f64_const(-0.0)
            .f64_const(0.0)
            .local_get(neg)
            .select()
            .local_set(val);
        f.i32_const(16).call(rt.alloc).local_set(res);
        f.local_get(res).i32_const(0).i32_store(0);
        f.local_get(res).local_get(val).f64_store(8);
        f.local_get(res).return_();
    }
    f.end();

    f.local_get(e10)
        .i32_const(308)
        .op(0x4A)
        .if_(BlockType::Empty);
    emit_err(&mut f);
    f.end();

    f.local_get(mant).op(0xB9).local_set(val);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(e10).i32_const(22).op(0x4C).br_if(1);
    f.local_get(val)
        .f64_const(10_000_000_000_000_000_000_000.0)
        .op(0xA2)
        .local_set(val);
    f.local_get(e10).i32_const(22).op(0x6B).local_set(e10);
    f.local_get(val)
        .op(0xBD)
        .i64_const(52)
        .op(0x88)
        .i64_const(0x7FF)
        .op(0x83)
        .i64_const(0x7FF)
        .op(0x51)
        .if_(BlockType::Empty);
    emit_err(&mut f);
    f.end();
    f.br(0).end().end();

    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(e10).i32_const(-22).op(0x4E).br_if(1);
    f.local_get(val)
        .f64_const(10_000_000_000_000_000_000_000.0)
        .op(0xA3)
        .local_set(val);
    f.local_get(e10).i32_const(22).op(0x6A).local_set(e10);
    f.br(0).end().end();

    f.f64_const(1.0).local_set(pow);
    f.local_get(e10).i32_const(0).op(0x4A).if_(BlockType::Empty);
    {
        f.block(BlockType::Empty).loop_(BlockType::Empty);
        f.local_get(e10).op(0x45).br_if(1);
        f.local_get(pow).f64_const(10.0).op(0xA2).local_set(pow);
        f.local_get(e10).i32_const(1).op(0x6B).local_set(e10);
        f.br(0).end().end();
        f.local_get(val).local_get(pow).op(0xA2).local_set(val);
    }
    f.else_();
    {
        f.local_get(e10).i32_const(0).op(0x48).if_(BlockType::Empty);
        {
            f.block(BlockType::Empty).loop_(BlockType::Empty);
            f.local_get(e10).op(0x45).br_if(1);
            f.local_get(pow).f64_const(10.0).op(0xA2).local_set(pow);
            f.local_get(e10).i32_const(1).op(0x6A).local_set(e10);
            f.br(0).end().end();
            f.local_get(val).local_get(pow).op(0xA3).local_set(val);
        }
        f.end();
    }
    f.end();

    f.local_get(val)
        .op(0xBD)
        .i64_const(52)
        .op(0x88)
        .i64_const(0x7FF)
        .op(0x83)
        .i64_const(0x7FF)
        .op(0x51)
        .if_(BlockType::Empty);
    emit_err(&mut f);
    f.end();

    f.local_get(neg)
        .if_(BlockType::Empty)
        .local_get(val)
        .op(0x9A)
        .local_set(val)
        .end();

    f.i32_const(16).call(rt.alloc).local_set(res);
    f.local_get(res).i32_const(0).i32_store(0);
    f.local_get(res).local_get(val).f64_store(8);
    f.local_get(res);
    f.finish_body()
}

/// `$str_to_utf8_bytes(s: i32) -> i32` (`Vec<UInt8>`)
pub fn build_str_to_utf8_bytes(rt: &RuntimeFnIds) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(1);
    let blen = f.alloc_local(ValType::I32);
    let nbuf = f.alloc_local(ValType::I32);
    let hdr = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_set(blen);
    f.local_get(blen)
        .i32_const(8)
        .op(0x6A)
        .call(rt.alloc)
        .local_set(nbuf);
    f.local_get(nbuf).local_get(blen).i32_store(0);
    f.local_get(nbuf).i32_const(0).i32_store(4);
    f.local_get(nbuf)
        .i32_const(8)
        .op(0x6A)
        .local_get(0)
        .i32_const(4)
        .op(0x6A)
        .local_get(blen)
        .call(rt.memcopy);
    f.i32_const(16).call(rt.alloc).local_set(hdr);
    f.local_get(hdr).local_get(blen).i32_store(0);
    f.local_get(hdr).local_get(blen).i32_store(4);
    f.local_get(hdr).local_get(nbuf).i32_store(8);
    f.local_get(hdr).i32_const(0).i32_store(12);
    f.local_get(hdr);
    f.finish_body()
}

/// `$str_from_utf8_bytes(vec: i32, stride: i32) -> i32` (`Result<String, String>`)
pub fn build_str_from_utf8_bytes(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let len = f.alloc_local(ValType::I32);
    let vbuf = f.alloc_local(ValType::I32);
    let s = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let v64 = f.alloc_local(ValType::I64);
    let b0 = f.alloc_local(ValType::I32);
    let b1 = f.alloc_local(ValType::I32);
    let b2 = f.alloc_local(ValType::I32);
    let b3 = f.alloc_local(ValType::I32);
    let res = f.alloc_local(ValType::I32);

    let emit_err = |fb: &mut WasmFnBuilder| {
        fb.i32_const(16).call(rt.alloc).local_set(res);
        fb.local_get(res).i32_const(1).i32_store(0);
        fb.local_get(res)
            .i32_const(pool.msg_bad_utf8 as i32)
            .i32_store(8);
        fb.local_get(res).return_();
    };

    f.local_get(0).i32_load(0).local_set(len);
    f.local_get(0).i32_load(8).local_set(vbuf);
    f.local_get(len)
        .i32_const(4)
        .op(0x6A)
        .call(rt.alloc)
        .local_set(s);
    f.local_get(s).local_get(len).i32_store(0);

    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i).local_get(len).op(0x4E).br_if(1);
    f.local_get(1)
        .i32_const(1)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(vbuf)
        .local_get(i)
        .op(0x6A)
        .i32_load8_u(8)
        .local_set(b0)
        .else_()
        .local_get(1)
        .i32_const(4)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(vbuf)
        .local_get(i)
        .i32_const(4)
        .op(0x6C)
        .op(0x6A)
        .i32_load(8)
        .local_tee(b0)
        .i32_const(255)
        .op(0x4B)
        .if_(BlockType::Empty);
    emit_err(&mut f);
    f.end()
        .else_()
        .local_get(vbuf)
        .local_get(i)
        .i32_const(8)
        .op(0x6C)
        .op(0x6A)
        .i64_load(8)
        .local_tee(v64)
        .i64_const(255)
        .op(0x56)
        .if_(BlockType::Empty);
    emit_err(&mut f);
    f.end().local_get(v64).op(0xA7).local_set(b0).end().end();
    f.local_get(s)
        .local_get(i)
        .op(0x6A)
        .local_get(b0)
        .i32_store8(4);
    f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    f.br(0).end().end();

    f.i32_const(0).local_set(i);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i).local_get(len).op(0x4E).br_if(1);
    f.local_get(s)
        .local_get(i)
        .op(0x6A)
        .i32_load8_u(4)
        .local_set(b0);

    f.local_get(b0)
        .i32_const(0x7F)
        .op(0x4D)
        .if_(BlockType::Empty);
    {
        f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    }
    f.else_();
    {
        f.local_get(b0)
            .i32_const(0xC2)
            .op(0x4F)
            .local_get(b0)
            .i32_const(0xDF)
            .op(0x4D)
            .op(0x71)
            .if_(BlockType::Empty);
        {
            f.local_get(i)
                .i32_const(2)
                .op(0x6A)
                .local_get(len)
                .op(0x4A)
                .if_(BlockType::Empty);
            emit_err(&mut f);
            f.end();
            f.local_get(s)
                .local_get(i)
                .op(0x6A)
                .i32_load8_u(5)
                .i32_const(0xC0)
                .op(0x71)
                .i32_const(0x80)
                .op(0x47)
                .if_(BlockType::Empty);
            emit_err(&mut f);
            f.end();
            f.local_get(i).i32_const(2).op(0x6A).local_set(i);
        }
        f.else_();
        {
            f.local_get(b0)
                .i32_const(0xE0)
                .op(0x4F)
                .local_get(b0)
                .i32_const(0xEF)
                .op(0x4D)
                .op(0x71)
                .if_(BlockType::Empty);
            {
                f.local_get(i)
                    .i32_const(3)
                    .op(0x6A)
                    .local_get(len)
                    .op(0x4A)
                    .if_(BlockType::Empty);
                emit_err(&mut f);
                f.end();
                f.local_get(s)
                    .local_get(i)
                    .op(0x6A)
                    .i32_load8_u(5)
                    .local_set(b1);
                f.local_get(s)
                    .local_get(i)
                    .op(0x6A)
                    .i32_load8_u(6)
                    .local_set(b2);
                f.local_get(b1)
                    .i32_const(0xC0)
                    .op(0x71)
                    .i32_const(0x80)
                    .op(0x47)
                    .local_get(b2)
                    .i32_const(0xC0)
                    .op(0x71)
                    .i32_const(0x80)
                    .op(0x47)
                    .op(0x72)
                    .local_get(b0)
                    .i32_const(0xE0)
                    .op(0x46)
                    .local_get(b1)
                    .i32_const(0xA0)
                    .op(0x49)
                    .op(0x71)
                    .op(0x72)
                    .local_get(b0)
                    .i32_const(0xED)
                    .op(0x46)
                    .local_get(b1)
                    .i32_const(0xA0)
                    .op(0x4F)
                    .op(0x71)
                    .op(0x72)
                    .if_(BlockType::Empty);
                emit_err(&mut f);
                f.end();
                f.local_get(i).i32_const(3).op(0x6A).local_set(i);
            }
            f.else_();
            {
                f.local_get(b0)
                    .i32_const(0xF0)
                    .op(0x4F)
                    .local_get(b0)
                    .i32_const(0xF4)
                    .op(0x4D)
                    .op(0x71)
                    .if_(BlockType::Empty);
                {
                    f.local_get(i)
                        .i32_const(4)
                        .op(0x6A)
                        .local_get(len)
                        .op(0x4A)
                        .if_(BlockType::Empty);
                    emit_err(&mut f);
                    f.end();
                    f.local_get(s)
                        .local_get(i)
                        .op(0x6A)
                        .i32_load8_u(5)
                        .local_set(b1);
                    f.local_get(s)
                        .local_get(i)
                        .op(0x6A)
                        .i32_load8_u(6)
                        .local_set(b2);
                    f.local_get(s)
                        .local_get(i)
                        .op(0x6A)
                        .i32_load8_u(7)
                        .local_set(b3);
                    f.local_get(b1)
                        .i32_const(0xC0)
                        .op(0x71)
                        .i32_const(0x80)
                        .op(0x47)
                        .local_get(b2)
                        .i32_const(0xC0)
                        .op(0x71)
                        .i32_const(0x80)
                        .op(0x47)
                        .op(0x72)
                        .local_get(b3)
                        .i32_const(0xC0)
                        .op(0x71)
                        .i32_const(0x80)
                        .op(0x47)
                        .op(0x72)
                        .local_get(b0)
                        .i32_const(0xF0)
                        .op(0x46)
                        .local_get(b1)
                        .i32_const(0x90)
                        .op(0x49)
                        .op(0x71)
                        .op(0x72)
                        .local_get(b0)
                        .i32_const(0xF4)
                        .op(0x46)
                        .local_get(b1)
                        .i32_const(0x90)
                        .op(0x4F)
                        .op(0x71)
                        .op(0x72)
                        .if_(BlockType::Empty);
                    emit_err(&mut f);
                    f.end();
                    f.local_get(i).i32_const(4).op(0x6A).local_set(i);
                }
                f.else_();
                {
                    emit_err(&mut f);
                }
                f.end();
            }
            f.end();
        }
        f.end();
    }
    f.end();
    f.br(0).end().end();

    f.i32_const(16).call(rt.alloc).local_set(res);
    f.local_get(res).i32_const(0).i32_store(0);
    f.local_get(res).local_get(s).i32_store(8);
    f.local_get(res);
    f.finish_body()
}
