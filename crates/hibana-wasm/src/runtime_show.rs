//! 純 WASM バイトコードの引用符エスケープ・再帰値フォーマット（`$show_any`）・`Vec` 更新補助関数群。

use crate::encode::{BlockType, ValType, WasmFnBuilder};
use crate::layout::{
    DESC_BOOL, DESC_ENUM, DESC_FLOAT, DESC_FN, DESC_INT_32, DESC_INT_64, DESC_INT_U8, DESC_REF,
    DESC_STR, DESC_STRUCT, DESC_UNIT, DESC_VEC, StaticDataPool,
};
use crate::runtime::{RuntimeFnIds, emit_load_vec_elem_as_i64};

/// `$quote_str(s: i32) -> i32`: 二重引用符付きエスケープ文字列（`\"`, `\\`, `\n`, `\r`, `\t`）。
pub fn build_quote_str(rt: &RuntimeFnIds) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(1);
    let len = f.alloc_local(ValType::I32);
    let buf = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let w = f.alloc_local(ValType::I32);
    let b = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_set(len);
    f.local_get(len)
        .i32_const(2)
        .op(0x6C)
        .i32_const(8)
        .op(0x6A)
        .call(rt.alloc)
        .local_set(buf);
    f.local_get(buf).i32_const(b'"' as i32).i32_store8(4);
    f.i32_const(1).local_set(w);

    f.block(BlockType::Empty).loop_(BlockType::Empty);
    f.local_get(i).local_get(len).op(0x4E).br_if(1);
    f.local_get(0)
        .local_get(i)
        .op(0x6A)
        .i32_load8_u(4)
        .local_set(b);
    f.local_get(b)
        .i32_const(b'"' as i32)
        .op(0x46)
        .local_get(b)
        .i32_const(b'\\' as i32)
        .op(0x46)
        .op(0x72)
        .if_(BlockType::Empty)
        .local_get(buf)
        .local_get(w)
        .op(0x6A)
        .i32_const(b'\\' as i32)
        .i32_store8(4)
        .local_get(buf)
        .local_get(w)
        .op(0x6A)
        .local_get(b)
        .i32_store8(5)
        .local_get(w)
        .i32_const(2)
        .op(0x6A)
        .local_set(w)
        .else_()
        .local_get(b)
        .i32_const(b'\n' as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(buf)
        .local_get(w)
        .op(0x6A)
        .i32_const(b'\\' as i32)
        .i32_store8(4)
        .local_get(buf)
        .local_get(w)
        .op(0x6A)
        .i32_const(b'n' as i32)
        .i32_store8(5)
        .local_get(w)
        .i32_const(2)
        .op(0x6A)
        .local_set(w)
        .else_()
        .local_get(b)
        .i32_const(b'\t' as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(buf)
        .local_get(w)
        .op(0x6A)
        .i32_const(b'\\' as i32)
        .i32_store8(4)
        .local_get(buf)
        .local_get(w)
        .op(0x6A)
        .i32_const(b't' as i32)
        .i32_store8(5)
        .local_get(w)
        .i32_const(2)
        .op(0x6A)
        .local_set(w)
        .else_()
        .local_get(b)
        .i32_const(b'\r' as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(buf)
        .local_get(w)
        .op(0x6A)
        .i32_const(b'\\' as i32)
        .i32_store8(4)
        .local_get(buf)
        .local_get(w)
        .op(0x6A)
        .i32_const(b'r' as i32)
        .i32_store8(5)
        .local_get(w)
        .i32_const(2)
        .op(0x6A)
        .local_set(w)
        .else_()
        .local_get(buf)
        .local_get(w)
        .op(0x6A)
        .local_get(b)
        .i32_store8(4)
        .local_get(w)
        .i32_const(1)
        .op(0x6A)
        .local_set(w)
        .end()
        .end()
        .end()
        .end();
    f.local_get(i).i32_const(1).op(0x6A).local_set(i);
    f.br(0).end().end();

    f.local_get(buf)
        .local_get(w)
        .op(0x6A)
        .i32_const(b'"' as i32)
        .i32_store8(4);
    f.local_get(w).i32_const(1).op(0x6A).local_set(w);
    f.local_get(buf).local_get(w).i32_store(0);
    f.local_get(buf);
    f.finish_body()
}

/// `$show_any(bits: i64, desc_ptr: i32) -> i32`: 任意値の再帰的文字列表現生成。
pub fn build_show_any(rt: &RuntimeFnIds, pool: &StaticDataPool) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let kind = f.alloc_local(ValType::I32);
    let ptr = f.alloc_local(ValType::I32);
    let n = f.alloc_local(ValType::I32);
    let i = f.alloc_local(ValType::I32);
    let acc = f.alloc_local(ValType::I32);
    let sub_desc = f.alloc_local(ValType::I32);
    let sub_kind = f.alloc_local(ValType::I32);

    f.local_get(1).i32_load(0).local_set(kind);
    f.local_get(kind)
        .i32_const(DESC_UNIT as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .i32_const(pool.str_unit as i32)
        .return_()
        .end();
    f.local_get(kind)
        .i32_const(DESC_BOOL as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .i32_const(pool.str_true as i32)
        .i32_const(pool.str_false as i32)
        .local_get(0)
        .i64_const(0)
        .op(0x52)
        .select()
        .return_()
        .end();
    f.local_get(kind)
        .i32_const(DESC_INT_U8 as i32)
        .op(0x46)
        .local_get(kind)
        .i32_const(DESC_INT_32 as i32)
        .op(0x46)
        .op(0x72)
        .local_get(kind)
        .i32_const(DESC_INT_64 as i32)
        .op(0x46)
        .op(0x72)
        .if_(BlockType::Empty)
        .local_get(0)
        .call(rt.i64_str)
        .return_()
        .end();
    f.local_get(kind)
        .i32_const(DESC_FLOAT as i32)
        .op(0x46)
        .if_(BlockType::Empty);
    if let Some(ffmt) = rt.imp_ffmt {
        f.local_get(0).op(0xBF).call(ffmt).return_();
    } else {
        f.i32_const(pool.str_unit as i32).return_();
    }
    f.end();
    f.local_get(kind)
        .i32_const(DESC_STR as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .local_get(0)
        .op(0xA7)
        .call(rt.quote_str)
        .return_()
        .end();
    f.local_get(kind)
        .i32_const(DESC_REF as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .i32_const(pool.str_ref as i32)
        .return_()
        .end();
    f.local_get(kind)
        .i32_const(DESC_FN as i32)
        .op(0x46)
        .if_(BlockType::Empty)
        .i32_const(pool.str_fn as i32)
        .return_()
        .end();

    f.local_get(0).op(0xA7).local_set(ptr);

    f.local_get(kind)
        .i32_const(DESC_VEC as i32)
        .op(0x46)
        .if_(BlockType::Empty);
    {
        f.local_get(ptr).i32_load(0).local_set(n);
        f.local_get(1)
            .i32_load(4)
            .local_tee(sub_desc)
            .i32_load(0)
            .local_set(sub_kind);
        f.i32_const(pool.str_lbrack as i32).local_set(acc);
        f.i32_const(0).local_set(i);
        f.block(BlockType::Empty).loop_(BlockType::Empty);
        f.local_get(i).local_get(n).op(0x4E).br_if(1);
        f.local_get(i)
            .i32_const(0)
            .op(0x4A)
            .if_(BlockType::Empty)
            .local_get(acc)
            .i32_const(pool.str_comma_sp as i32)
            .call(rt.str_cat)
            .local_set(acc)
            .end();
        f.local_get(acc);
        emit_load_vec_elem_as_i64(&mut f, ptr, i, sub_kind);
        f.local_get(sub_desc)
            .call(rt.show_any)
            .call(rt.str_cat)
            .local_set(acc);
        f.local_get(i).i32_const(1).op(0x6A).local_set(i);
        f.br(0).end().end();
        f.local_get(acc)
            .i32_const(pool.str_rbrack as i32)
            .call(rt.str_cat)
            .return_();
    }
    f.end();

    f.local_get(kind)
        .i32_const(DESC_STRUCT as i32)
        .op(0x46)
        .if_(BlockType::Empty);
    {
        f.local_get(1).i32_load(8).local_set(acc);
        f.local_get(1).i32_load(12).local_set(n);
        f.local_get(1).i32_load(4).if_(BlockType::Empty);
        {
            f.local_get(acc)
                .i32_const(pool.str_lparen as i32)
                .call(rt.str_cat)
                .local_set(acc);
            f.i32_const(0).local_set(i);
            f.block(BlockType::Empty).loop_(BlockType::Empty);
            f.local_get(i).local_get(n).op(0x4E).br_if(1);
            f.local_get(i)
                .i32_const(0)
                .op(0x4A)
                .if_(BlockType::Empty)
                .local_get(acc)
                .i32_const(pool.str_comma_sp as i32)
                .call(rt.str_cat)
                .local_set(acc)
                .end();
            f.local_get(acc);
            f.local_get(ptr)
                .local_get(i)
                .i32_const(8)
                .op(0x6C)
                .op(0x6A)
                .i64_load(0);
            f.local_get(1)
                .local_get(i)
                .i32_const(8)
                .op(0x6C)
                .op(0x6A)
                .i32_load(20)
                .call(rt.show_any)
                .call(rt.str_cat)
                .local_set(acc);
            f.local_get(i).i32_const(1).op(0x6A).local_set(i);
            f.br(0).end().end();
            f.local_get(acc)
                .i32_const(pool.str_rparen as i32)
                .call(rt.str_cat)
                .return_();
        }
        f.end();

        f.local_get(n).op(0x45).if_(BlockType::Empty);
        f.local_get(acc)
            .i32_const(pool.str_empty_brace as i32)
            .call(rt.str_cat)
            .return_();
        f.end();

        f.local_get(acc)
            .i32_const(pool.str_lbrace_sp as i32)
            .call(rt.str_cat)
            .local_set(acc);
        f.i32_const(0).local_set(i);
        f.block(BlockType::Empty).loop_(BlockType::Empty);
        f.local_get(i).local_get(n).op(0x4E).br_if(1);
        f.local_get(i)
            .i32_const(0)
            .op(0x4A)
            .if_(BlockType::Empty)
            .local_get(acc)
            .i32_const(pool.str_comma_sp as i32)
            .call(rt.str_cat)
            .local_set(acc)
            .end();
        f.local_get(acc)
            .local_get(1)
            .local_get(i)
            .i32_const(8)
            .op(0x6C)
            .op(0x6A)
            .i32_load(16)
            .call(rt.str_cat)
            .i32_const(pool.str_colon_sp as i32)
            .call(rt.str_cat);
        f.local_get(ptr)
            .local_get(i)
            .i32_const(8)
            .op(0x6C)
            .op(0x6A)
            .i64_load(0);
        f.local_get(1)
            .local_get(i)
            .i32_const(8)
            .op(0x6C)
            .op(0x6A)
            .i32_load(20)
            .call(rt.show_any)
            .call(rt.str_cat)
            .local_set(acc);
        f.local_get(i).i32_const(1).op(0x6A).local_set(i);
        f.br(0).end().end();
        f.local_get(acc)
            .i32_const(pool.str_sp_rbrace as i32)
            .call(rt.str_cat)
            .return_();
    }
    f.end();

    f.local_get(kind)
        .i32_const(DESC_ENUM as i32)
        .op(0x46)
        .if_(BlockType::Empty);
    {
        f.local_get(1)
            .local_get(ptr)
            .i32_load(0)
            .i32_const(4)
            .op(0x6C)
            .op(0x6A)
            .i32_load(8)
            .local_set(sub_desc);
        f.local_get(sub_desc).i32_load(0).local_set(acc);
        f.local_get(sub_desc).i32_load(4).local_tee(n).op(0x45);
        f.if_(BlockType::Empty).local_get(acc).return_().end();

        f.local_get(acc)
            .i32_const(pool.str_lparen as i32)
            .call(rt.str_cat)
            .local_set(acc);
        f.i32_const(0).local_set(i);
        f.block(BlockType::Empty).loop_(BlockType::Empty);
        f.local_get(i).local_get(n).op(0x4E).br_if(1);
        f.local_get(i)
            .i32_const(0)
            .op(0x4A)
            .if_(BlockType::Empty)
            .local_get(acc)
            .i32_const(pool.str_comma_sp as i32)
            .call(rt.str_cat)
            .local_set(acc)
            .end();
        f.local_get(acc);
        f.local_get(ptr)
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
            .call(rt.show_any)
            .call(rt.str_cat)
            .local_set(acc);
        f.local_get(i).i32_const(1).op(0x6A).local_set(i);
        f.br(0).end().end();
        f.local_get(acc)
            .i32_const(pool.str_rparen as i32)
            .call(rt.str_cat)
            .return_();
    }
    f.end();

    f.i32_const(pool.str_unit as i32);
    f.finish_body()
}

/// `$vec_push_{u8,32,64}(vec: i32, elem) -> i32`
///
/// `Vec` ヘッダ `[len: u32][cap: u32][buf_ptr: u32][0: u32]` と
/// データバッファ `[claimed_len: u32][0: u32][elems...]` による Capacity Tail-Claim 償却 `O(1)` 追記。
pub fn build_vec_push(rt: &RuntimeFnIds, stride: u32, elem_vt: ValType) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(2);
    let len = f.alloc_local(ValType::I32);
    let cap = f.alloc_local(ValType::I32);
    let buf = f.alloc_local(ValType::I32);
    let new_cap = f.alloc_local(ValType::I32);
    let nbuf = f.alloc_local(ValType::I32);
    let old_bytes = f.alloc_local(ValType::I32);
    let hdr = f.alloc_local(ValType::I32);
    let _ = elem_vt;

    f.local_get(0).i32_load(0).local_set(len);
    f.local_get(0).i32_load(4).local_set(cap);
    f.local_get(0).i32_load(8).local_set(buf);

    // Fast path: buf != 0 && len <u cap && load32(buf) == len
    f.local_get(buf)
        .i32_const(0)
        .op(0x47) // ne
        .local_get(len)
        .local_get(cap)
        .op(0x49) // lt_u
        .op(0x71) // and
        .if_(BlockType::Empty);
    {
        f.local_get(buf)
            .i32_load(0)
            .local_get(len)
            .op(0x46) // claimed_len == len
            .if_(BlockType::Empty);
        {
            f.local_get(buf)
                .local_get(len)
                .i32_const(1)
                .op(0x6A)
                .i32_store(0);
            f.local_get(buf)
                .local_get(len)
                .i32_const(stride as i32)
                .op(0x6C)
                .op(0x6A)
                .local_get(1);
            match stride {
                1 => {
                    f.i32_store8(8);
                }
                4 => {
                    f.i32_store(8);
                }
                8 => {
                    f.i64_store(8);
                }
                _ => unreachable!(),
            }
            f.i32_const(16).call(rt.alloc).local_set(hdr);
            f.local_get(hdr)
                .local_get(len)
                .i32_const(1)
                .op(0x6A)
                .i32_store(0);
            f.local_get(hdr).local_get(cap).i32_store(4);
            f.local_get(hdr).local_get(buf).i32_store(8);
            f.local_get(hdr).i32_const(0).i32_store(12);
            f.local_get(hdr).return_();
        }
        f.end();
    }
    f.end();

    // Slow path: new_cap = max(len * 2, 8)
    f.local_get(len)
        .i32_const(2)
        .op(0x6C)
        .local_tee(new_cap)
        .i32_const(8)
        .op(0x49) // lt_u
        .if_(BlockType::Empty)
        .i32_const(8)
        .local_set(new_cap)
        .end();

    f.local_get(new_cap)
        .i32_const(stride as i32)
        .op(0x6C)
        .i32_const(8)
        .op(0x6A)
        .call(rt.alloc)
        .local_set(nbuf);
    f.local_get(nbuf)
        .local_get(len)
        .i32_const(1)
        .op(0x6A)
        .i32_store(0);
    f.local_get(nbuf).i32_const(0).i32_store(4);

    f.local_get(len)
        .i32_const(stride as i32)
        .op(0x6C)
        .local_set(old_bytes);
    f.local_get(old_bytes)
        .i32_const(0)
        .op(0x4B) // gt_u
        .if_(BlockType::Empty)
        .local_get(nbuf)
        .i32_const(8)
        .op(0x6A)
        .local_get(buf)
        .i32_const(8)
        .op(0x6A)
        .local_get(old_bytes)
        .call(rt.memcopy)
        .end();

    f.local_get(nbuf).local_get(old_bytes).op(0x6A).local_get(1);
    match stride {
        1 => {
            f.i32_store8(8);
        }
        4 => {
            f.i32_store(8);
        }
        8 => {
            f.i64_store(8);
        }
        _ => unreachable!(),
    }

    f.i32_const(16).call(rt.alloc).local_set(hdr);
    f.local_get(hdr)
        .local_get(len)
        .i32_const(1)
        .op(0x6A)
        .i32_store(0);
    f.local_get(hdr).local_get(new_cap).i32_store(4);
    f.local_get(hdr).local_get(nbuf).i32_store(8);
    f.local_get(hdr).i32_const(0).i32_store(12);
    f.local_get(hdr);
    f.finish_body()
}

/// `$vec_set_{u8,32,64}(vec: i32, idx: i32, elem, line: i32) -> i32`
pub fn build_vec_set(rt: &RuntimeFnIds, pool: &StaticDataPool, stride: u32) -> Vec<u8> {
    let mut f = WasmFnBuilder::new(4);
    let len = f.alloc_local(ValType::I32);
    let bytes = f.alloc_local(ValType::I32);
    let nbuf = f.alloc_local(ValType::I32);
    let hdr = f.alloc_local(ValType::I32);

    f.local_get(0).i32_load(0).local_set(len);
    f.local_get(1)
        .local_get(len)
        .op(0x4F)
        .if_(BlockType::Empty)
        .i32_const(pool.msg_vec_oob as i32)
        .local_get(3)
        .call(rt.fail)
        .end();
    f.local_get(len)
        .i32_const(stride as i32)
        .op(0x6C)
        .local_set(bytes);
    f.local_get(bytes)
        .i32_const(8)
        .op(0x6A)
        .call(rt.alloc)
        .local_set(nbuf);
    f.local_get(nbuf).local_get(len).i32_store(0);
    f.local_get(nbuf).i32_const(0).i32_store(4);
    f.local_get(nbuf)
        .i32_const(8)
        .op(0x6A)
        .local_get(0)
        .i32_load(8)
        .i32_const(8)
        .op(0x6A)
        .local_get(bytes)
        .call(rt.memcopy);
    f.local_get(nbuf)
        .local_get(1)
        .i32_const(stride as i32)
        .op(0x6C)
        .op(0x6A)
        .local_get(2);
    match stride {
        1 => {
            f.i32_store8(8);
        }
        4 => {
            f.i32_store(8);
        }
        8 => {
            f.i64_store(8);
        }
        _ => unreachable!(),
    }
    f.i32_const(16).call(rt.alloc).local_set(hdr);
    f.local_get(hdr).local_get(len).i32_store(0);
    f.local_get(hdr).local_get(len).i32_store(4);
    f.local_get(hdr).local_get(nbuf).i32_store(8);
    f.local_get(hdr).i32_const(0).i32_store(12);
    f.local_get(hdr);
    f.finish_body()
}
