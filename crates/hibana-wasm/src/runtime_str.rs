//! 純 WASM バイトコードの文字列・UTF-8・`Vec` 更新・`parse_int`・再帰フォーマット（`$show_any`）補助関数群。

use crate::encode::{BlockType, ValType, WasmFnBuilder};
use crate::layout::StaticDataPool;
use crate::runtime::RuntimeFnIds;

/// `$str_eq(a: i32, b: i32) -> i32`
pub fn build_str_eq() -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let len = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    f.local_get(0)
        .local_get(1)
        .op(0x46)
        .if_(BlockType::Empty)
        .i32_const(1)
        .return_()
        .end();
    f.local_get(0)
        .i32_load(0)
        .local_tee(len)
        .local_get(1)
        .i32_load(0)
        .op(0x47)
        .if_(BlockType::Empty)
        .i32_const(0)
        .return_()
        .end();
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i).local_get(len).op(0x4E).br_if(1);
    f.local_get(0)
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

/// `$str_cmp(a: i32, b: i32) -> i32` (`-1`, `0`, `+1` の辞書順 UTF-8 バイト比較)。
pub fn build_str_cmp() -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let la = f.alloc_local(ValType::I32);
    let lb = f.alloc_local(ValType::I32);
    let min_l = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let ba = f.alloc_local(ValType::I32);
    let bb = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_set(la);
    f.local_get(1).i32_load(0).local_set(lb);
    f.local_get(la)
        .local_get(lb)
        .local_get(la)
        .local_get(lb)
        .op(0x48) // lt_s
        .select()
        .local_set(min_l);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i).local_get(min_l).op(0x4E).br_if(1);
    f.local_get(0)
        .local_get(i)
        .op(0x6A)
        .i32_load8_u(4)
        .local_set(ba);
    f.local_get(1)
        .local_get(i)
        .op(0x6A)
        .i32_load8_u(4)
        .local_set(bb);
    f.local_get(ba)
        .local_get(bb)
        .op(0x49) // lt_u
        .if_(BlockType::Empty)
        .i32_const(-1)
        .return_()
        .end();
    f.local_get(ba)
        .local_get(bb)
        .op(0x4B) // gt_u
        .if_(BlockType::Empty)
        .i32_const(1)
        .return_()
        .end();
    f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    f.br(0).end().end();
    f.local_get(la)
        .local_get(lb)
        .op(0x48)
        .if_(BlockType::Empty)
        .i32_const(-1)
        .return_()
        .end();
    f.local_get(la)
        .local_get(lb)
        .op(0x4A)
        .if_(BlockType::Empty)
        .i32_const(1)
        .return_()
        .end();
    f.i32_const(0);
    f.finish_body()
}

/// `$str_cat(a: i32, b: i32) -> i32`
pub fn build_str_cat(rt: &RuntimeFnIds) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let la = f.alloc_local(ValType::I32);
    let lb = f.alloc_local(ValType::I32);
    let out = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_set(la);
    f.local_get(1).i32_load(0).local_set(lb);
    f.local_get(la)
        .local_get(lb)
        .op(0x6A)
        .i32_const(4)
        .op(0x6A)
        .call(rt.alloc)
        .local_set(out);
    f.local_get(out)
        .local_get(la)
        .local_get(lb)
        .op(0x6A)
        .i32_store(0);
    f.local_get(out)
        .i32_const(4)
        .op(0x6A)
        .local_get(0)
        .i32_const(4)
        .op(0x6A)
        .local_get(la)
        .call(rt.memcopy);
    f.local_get(out)
        .i32_const(4)
        .op(0x6A)
        .local_get(la)
        .op(0x6A)
        .local_get(1)
        .i32_const(4)
        .op(0x6A)
        .local_get(lb)
        .call(rt.memcopy);
    f.local_get(out);
    f.finish_body()
}

/// `$utf8_len(s: i32) -> i64`: UTF-8 コードポイント数（`(b & 0xC0) != 0x80` の個数）。
pub fn build_utf8_len() -> Vec<u8> {
    let mut f = WasmFnBuilder::new(1);
    let blen = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let cnt = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_set(blen);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i).local_get(blen).op(0x4E).br_if(1);
    f.local_get(0)
        .local_get(i)
        .op(0x6A)
        .i32_load8_u(4)
        .i32_const(0xC0)
        .op(0x71)
        .i32_const(0x80)
        .op(0x47) // != 0x80
        .if_(BlockType::Empty)
        .local_get(cnt)
        .i32_const(1)
        .op(0x6A)
        .local_set(cnt)
        .end();
    f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    f.br(0).end().end();
    f.local_get(cnt).op(0xAC); // i64.extend_i32_s
    f.finish_body()
}

/// `$str_starts_with(s: i32, pfx: i32) -> i32`
pub fn build_str_starts_with() -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let ls = f.alloc_local(ValType::I32);
    let lp = f.alloc_local(ValType::I32);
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
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i).local_get(lp).op(0x4E).br_if(1);
    f.local_get(0)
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

/// `$str_code(s: i32) -> i64`: 先頭 UTF-8 スカラ値（空なら `-1`）。
pub fn build_str_code() -> Vec<u8> {
    let mut f = WasmFnBuilder::new(1);
    let blen = f.alloc_local(ValType::I32);
    let b0 = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_tee(blen).op(0x45);
    f.if_(BlockType::Empty).i64_const(-1).return_().end();
    f.local_get(0).i32_load8_u(4).local_tee(b0);
    f.i32_const(0x80)
        .op(0x49)
        .if_(BlockType::Empty)
        .local_get(b0)
        .op(0xAD)
        .return_()
        .end();
    f.local_get(b0)
        .i32_const(0xE0)
        .op(0x71)
        .i32_const(0xC0)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(b0)
        .i32_const(0x1F)
        .op(0x71)
        .i32_const(6)
        .op(0x74)
        .local_get(0)
        .i32_load8_u(5)
        .i32_const(0x3F)
        .op(0x71)
        .op(0x72)
        .op(0xAD)
        .return_()
        .end();
    f.local_get(b0)
        .i32_const(0xF0)
        .op(0x71)
        .i32_const(0xE0)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(b0)
        .i32_const(0x0F)
        .op(0x71)
        .i32_const(12)
        .op(0x74)
        .local_get(0)
        .i32_load8_u(5)
        .i32_const(0x3F)
        .op(0x71)
        .i32_const(6)
        .op(0x74)
        .op(0x72)
        .local_get(0)
        .i32_load8_u(6)
        .i32_const(0x3F)
        .op(0x71)
        .op(0x72)
        .op(0xAD)
        .return_()
        .end();
    f.local_get(b0)
        .i32_const(0x07)
        .op(0x71)
        .i32_const(18)
        .op(0x74)
        .local_get(0)
        .i32_load8_u(5)
        .i32_const(0x3F)
        .op(0x71)
        .i32_const(12)
        .op(0x74)
        .op(0x72)
        .local_get(0)
        .i32_load8_u(6)
        .i32_const(0x3F)
        .op(0x71)
        .i32_const(6)
        .op(0x74)
        .op(0x72)
        .local_get(0)
        .i32_load8_u(7)
        .i32_const(0x3F)
        .op(0x71)
        .op(0x72)
        .op(0xAD);
    f.finish_body()
}

/// `$str_slice(s: i32, start: i64, end: i64, line: i32) -> i32`
pub fn build_str_slice(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(4);
    let blen = f.alloc_local(ValType::I32);
    let st = f.alloc_local(ValType::I32);
    let en = f.alloc_local(ValType::I32);
    let bi = f.alloc_local(ValType::I32);
    let ci = f.alloc_local(ValType::I32);
    let b_start = f.alloc_local(ValType::I32);
    let b_end = f.alloc_local(ValType::I32);
    let out = f.alloc_local(ValType::I32);

    f.local_get(1)
        .i64_const(0)
        .op(0x53)
        .local_get(2)
        .local_get(1)
        .op(0x53)
        .op(0x72)
        .local_get(2)
        .i64_const(i64::from(i32::MAX))
        .op(0x55)
        .op(0x72)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_slice_oob as i32)
        .local_get(3)
        .call(rt.fail)
        .end();

    f.local_get(0).i32_load(0).local_set(blen);
    f.local_get(1).op(0xA7).local_set(st);
    f.local_get(2).op(0xA7).local_set(en);
    f.i32_const(-1).local_set(b_start);
    f.i32_const(-1).local_set(b_end);

    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(bi).local_get(blen).op(0x4E).br_if(1);
    f.local_get(0)
        .local_get(bi)
        .op(0x6A)
        .i32_load8_u(4)
        .i32_const(0xC0)
        .op(0x71)
        .i32_const(0x80)
        .op(0x47)
        .if_(BlockType::Empty);
    {
        f.local_get(ci)
            .local_get(st)
            .op(0x46)
            .if_(BlockType::Empty)
            .local_get(bi)
            .local_set(b_start)
            .end();
        f.local_get(ci)
            .local_get(en)
            .op(0x46)
            .if_(BlockType::Empty)
            .local_get(bi)
            .local_set(b_end)
            .end();
        f.local_get(ci).i32_const(1).op(0x6A).local_set(ci);
    }
    f.end();
    f.local_get(bi).i32_const(1).op(0x6A).local_set(bi);
    f.br(0).end().end();

    f.local_get(ci)
        .local_get(st)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(blen)
        .local_set(b_start)
        .end();
    f.local_get(ci)
        .local_get(en)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(blen)
        .local_set(b_end)
        .end();

    f.local_get(b_start)
        .i32_const(0)
        .op(0x48)
        .local_get(b_end)
        .i32_const(0)
        .op(0x48)
        .op(0x72)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_slice_oob as i32)
        .local_get(3)
        .call(rt.fail)
        .end();

    f.local_get(b_end)
        .local_get(b_start)
        .op(0x6B)
        .local_set(blen);
    f.local_get(blen)
        .i32_const(4)
        .op(0x6A)
        .call(rt.alloc)
        .local_set(out);
    f.local_get(out).local_get(blen).i32_store(0);
    f.local_get(out)
        .i32_const(4)
        .op(0x6A)
        .local_get(0)
        .i32_const(4)
        .op(0x6A)
        .local_get(b_start)
        .op(0x6A)
        .local_get(blen)
        .call(rt.memcopy);
    f.local_get(out);
    f.finish_body()
}

/// `$str_split(s: i32, sep: i32) -> i32` (`sep == ""` は UTF-8 1 文字分割 = `chars(s)` 兼用)。
pub fn build_str_split(rt: &RuntimeFnIds) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let ls = f.alloc_local(ValType::I32);
    let lp = f.alloc_local(ValType::I32);
    let vec = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let j = f.alloc_local(ValType::I32);
    let seg_start = f.alloc_local(ValType::I32);
    let matched = f.alloc_local(ValType::I32);
    let sub = f.alloc_local(ValType::I32);
    let sub_len = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_set(ls);
    f.local_get(1).i32_load(0).local_set(lp);
    // empty Vec<String>: [len=0, cap=0, buf=0, pad=0] (16B)
    f.i32_const(16)
        .call(rt.alloc)
        .local_tee(vec)
        .i64_const(0)
        .i64_store(0);
    f.local_get(vec).i64_const(0).i64_store(8);

    f.local_get(lp).op(0x45).if_(BlockType::Empty);
    {
        // UTF-8 codepoint-by-codepoint split
        f.block(BlockType::Empty).loop_(BlockType::Empty);
        f.local_get(i).local_get(ls).op(0x4E).br_if(1);
        f.local_get(i).i32_const(1).op(0x6A).local_set(j);
        f.block(BlockType::Empty).loop_(BlockType::Empty);
        f.local_get(j).local_get(ls).op(0x4E).br_if(1);
        f.local_get(0)
            .local_get(j)
            .op(0x6A)
            .i32_load8_u(4)
            .i32_const(0xC0)
            .op(0x71)
            .i32_const(0x80)
            .op(0x47)
            .br_if(1);
        f.local_get(j).i32_const(1).op(0x6A).local_set(j);
        f.br(0).end().end();
        f.local_get(j).local_get(i).op(0x6B).local_set(sub_len);
        f.local_get(sub_len)
            .i32_const(4)
            .op(0x6A)
            .call(rt.alloc)
            .local_set(sub);
        f.local_get(sub).local_get(sub_len).i32_store(0);
        f.local_get(sub)
            .i32_const(4)
            .op(0x6A)
            .local_get(0)
            .i32_const(4)
            .op(0x6A)
            .local_get(i)
            .op(0x6A)
            .local_get(sub_len)
            .call(rt.memcopy);
        f.local_get(vec)
            .local_get(sub)
            .call(rt.vec_push_32)
            .local_set(vec);
        f.local_get(j).local_set(i);
        f.br(0).end().end();
        f.local_get(vec).return_();
    }
    f.end();

    // Non-empty separator split
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i)
        .local_get(lp)
        .op(0x6A)
        .local_get(ls)
        .op(0x4A) // i + lp > ls => break
        .br_if(1);
    f.i32_const(1).local_set(matched);
    f.i32_const(0).local_set(j);
    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(j).local_get(lp).op(0x4E).br_if(1);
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
        .local_set(matched)
        .br(2)
        .end();
    f.local_get(j).i32_const(1).op(0x6A).local_set(j);
    f.br(0).end().end();

    f.local_get(matched).if_(BlockType::Empty);
    {
        f.local_get(i)
            .local_get(seg_start)
            .op(0x6B)
            .local_set(sub_len);
        f.local_get(sub_len)
            .i32_const(4)
            .op(0x6A)
            .call(rt.alloc)
            .local_set(sub);
        f.local_get(sub).local_get(sub_len).i32_store(0);
        f.local_get(sub)
            .i32_const(4)
            .op(0x6A)
            .local_get(0)
            .i32_const(4)
            .op(0x6A)
            .local_get(seg_start)
            .op(0x6A)
            .local_get(sub_len)
            .call(rt.memcopy);
        f.local_get(vec)
            .local_get(sub)
            .call(rt.vec_push_32)
            .local_set(vec);
        f.local_get(i)
            .local_get(lp)
            .op(0x6A)
            .local_tee(i)
            .local_set(seg_start);
    }
    f.else_();
    {
        f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    }
    f.end();
    f.br(0).end().end();

    // Final trailing segment
    f.local_get(ls)
        .local_get(seg_start)
        .op(0x6B)
        .local_set(sub_len);
    f.local_get(sub_len)
        .i32_const(4)
        .op(0x6A)
        .call(rt.alloc)
        .local_set(sub);
    f.local_get(sub).local_get(sub_len).i32_store(0);
    f.local_get(sub)
        .i32_const(4)
        .op(0x6A)
        .local_get(0)
        .i32_const(4)
        .op(0x6A)
        .local_get(seg_start)
        .op(0x6A)
        .local_get(sub_len)
        .call(rt.memcopy);
    f.local_get(vec).local_get(sub).call(rt.vec_push_32);
    f.finish_body()
}

/// `$parse_int(s: i32) -> i32`: `Result<int, String>` (`[tag: i32][pad: i32][payload: 8B]`)。
pub fn build_parse_int(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(1);
    let len = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let neg = f.alloc_local(ValType::I32);
    let ch = f.alloc_local(ValType::I32);
    let acc = f.alloc_local(ValType::I64); // accumulate negative magnitude so i64::MIN fits!
    let limit = f.alloc_local(ValType::I64);
    let res = f.alloc_local(ValType::I32);

    let emit_err = |fb: &mut WasmFnBuilder| {
        fb.i32_const(16).call(rt.alloc).local_set(res);
        fb.local_get(res).i32_const(1).i32_store(0);
        fb.local_get(res)
            .i32_const(pool.msg_parse_int_err as i32)
            .i32_store(8);
        fb.local_get(res).return_();
    };

    f.local_get(0).i32_load(0).local_tee(len).op(0x45);
    f.if_(BlockType::Empty);
    emit_err(&mut f);
    f.end();

    f.i64_const(-i64::MAX).local_set(limit); // -9223372036854775807
    f.local_get(0)
        .i32_load8_u(4)
        .i32_const(b'-' as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .i32_const(1)
        .local_set(neg)
        .i32_const(1)
        .local_set(i)
        .i64_const(i64::MIN)
        .local_set(limit)
        .end();

    f.local_get(i).local_get(len).op(0x4E).if_(BlockType::Empty);
    emit_err(&mut f);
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
        .if_(BlockType::Empty);
    emit_err(&mut f);
    f.end();

    // check acc < limit / 10
    f.local_get(acc)
        .local_get(limit)
        .i64_const(10)
        .op(0x7F)
        .op(0x53)
        .if_(BlockType::Empty);
    emit_err(&mut f);
    f.end();
    f.local_get(acc).i64_const(10).op(0x7E).local_set(acc);
    // digit = (ch - '0') as i64; check acc < limit + digit
    f.local_get(acc)
        .local_get(limit)
        .local_get(ch)
        .i32_const(b'0' as i32)
        .op(0x6B)
        .op(0xAD)
        .op(0x7C)
        .op(0x53)
        .if_(BlockType::Empty);
    emit_err(&mut f);
    f.end();
    f.local_get(acc)
        .local_get(ch)
        .i32_const(b'0' as i32)
        .op(0x6B)
        .op(0xAD)
        .op(0x7D)
        .local_set(acc);
    f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    f.br(0).end().end();

    f.i32_const(16).call(rt.alloc).local_set(res);
    f.local_get(res).i32_const(0).i32_store(0);
    f.local_get(res)
        .local_get(acc)
        .i64_const(0)
        .local_get(acc)
        .op(0x7D)
        .local_get(neg)
        .select()
        .i64_store(8);
    f.local_get(res);
    f.finish_body()
}

/// `$i64_str(n: i64) -> i32`: 符号付き 10 進文字列化。
pub fn build_i64_str(rt: &RuntimeFnIds) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(1);
    let scratch = f.alloc_local(ValType::I32);
    let pos = f.alloc_local(ValType::I32);
    let u = f.alloc_local(ValType::I64);
    let d = f.alloc_local(ValType::I64);
    let out = f.alloc_local(ValType::I32);
    let slen = f.alloc_local(ValType::I32);

    f.i32_const(24).call(rt.alloc).local_set(scratch);
    f.i32_const(24).local_set(pos);
    f.local_get(0).local_set(u);

    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(u).i64_const(10).op(0x81).local_set(d); // rem_s
    f.local_get(d)
        .i64_const(0)
        .op(0x53)
        .if_(BlockType::Empty)
        .i64_const(0)
        .local_get(d)
        .op(0x7D)
        .local_set(d)
        .end();
    f.local_get(pos).i32_const(1).op(0x6B).local_set(pos);
    f.local_get(scratch)
        .local_get(pos)
        .op(0x6A)
        .local_get(d)
        .op(0xA7)
        .i32_const(b'0' as i32)
        .op(0x6A)
        .i32_store8(0);
    f.local_get(u).i64_const(10).op(0x7F).local_set(u);
    f.local_get(u).i64_const(0).op(0x52).br_if(0);
    f.end().end();

    f.local_get(0)
        .i64_const(0)
        .op(0x53)
        .if_(BlockType::Empty)
        .local_get(pos)
        .i32_const(1)
        .op(0x6B)
        .local_set(pos)
        .local_get(scratch)
        .local_get(pos)
        .op(0x6A)
        .i32_const(b'-' as i32)
        .i32_store8(0)
        .end();

    f.i32_const(24).local_get(pos).op(0x6B).local_set(slen);
    f.local_get(slen)
        .i32_const(4)
        .op(0x6A)
        .call(rt.alloc)
        .local_set(out);
    f.local_get(out).local_get(slen).i32_store(0);
    f.local_get(out)
        .i32_const(4)
        .op(0x6A)
        .local_get(scratch)
        .local_get(pos)
        .op(0x6A)
        .local_get(slen)
        .call(rt.memcopy);
    f.local_get(out);
    f.finish_body()
}
