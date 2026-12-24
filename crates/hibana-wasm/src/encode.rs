//! 外部クレート依存ゼロの純 Rust WebAssembly バイナリエンコーダ（LEB128・セクション・命令ビルダ）。

/// WASM 値型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ValType {
    I32 = 0x7F,
    I64 = 0x7E,
    F64 = 0x7C,
}

/// WASM 関数シグネチャ。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FuncSig {
    pub params: Vec<ValType>,
    pub results: Vec<ValType>,
}

/// WASM ブロック結果型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockType {
    Empty,
    Val(ValType),
}

pub fn push_u32_leb(out: &mut Vec<u8>, mut val: u32) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

pub fn push_i32_leb(out: &mut Vec<u8>, mut val: i32) {
    loop {
        let byte = (val & 0x7F) as u8;
        val >>= 7;
        let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
        if done {
            out.push(byte);
            break;
        } else {
            out.push(byte | 0x80);
        }
    }
}

pub fn push_i64_leb(out: &mut Vec<u8>, mut val: i64) {
    loop {
        let byte = (val & 0x7F) as u8;
        val >>= 7;
        let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
        if done {
            out.push(byte);
            break;
        } else {
            out.push(byte | 0x80);
        }
    }
}

pub fn push_name(out: &mut Vec<u8>, s: &str) {
    push_u32_leb(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

pub fn push_section(module: &mut Vec<u8>, section_id: u8, payload: &[u8]) {
    if payload.is_empty() {
        return;
    }
    module.push(section_id);
    push_u32_leb(module, payload.len() as u32);
    module.extend_from_slice(payload);
}

/// 1 関数のローカル変数と命令列を構築するビルダ。
pub struct WasmFnBuilder {
    param_count: u32,
    extra_locals: Vec<ValType>,
    pub code: Vec<u8>,
}

impl WasmFnBuilder {
    pub fn new(param_count: u32) -> Self {
        Self {
            param_count,
            extra_locals: Vec::new(),
            code: Vec::with_capacity(256),
        }
    }

    pub fn alloc_local(&mut self, vt: ValType) -> u32 {
        let idx = self.param_count + self.extra_locals.len() as u32;
        self.extra_locals.push(vt);
        idx
    }

    pub fn finish_body(mut self) -> Vec<u8> {
        self.code.push(0x0B); // end
        let mut runs: Vec<(u32, ValType)> = Vec::new();
        for vt in self.extra_locals {
            if let Some(last) = runs.last_mut()
                && last.1 == vt
            {
                last.0 += 1;
            } else {
                runs.push((1, vt));
            }
        }
        let mut body = Vec::with_capacity(self.code.len() + 16);
        push_u32_leb(&mut body, runs.len() as u32);
        for (cnt, vt) in runs {
            push_u32_leb(&mut body, cnt);
            body.push(vt as u8);
        }
        body.extend_from_slice(&self.code);
        let mut framed = Vec::with_capacity(body.len() + 5);
        push_u32_leb(&mut framed, body.len() as u32);
        framed.extend_from_slice(&body);
        framed
    }

    pub fn op(&mut self, byte: u8) -> &mut Self {
        self.code.push(byte);
        self
    }

    pub fn unreachable(&mut self) -> &mut Self {
        self.op(0x00)
    }

    pub fn block(&mut self, bt: BlockType) -> &mut Self {
        self.code.push(0x02);
        self.push_bt(bt)
    }

    pub fn loop_(&mut self, bt: BlockType) -> &mut Self {
        self.code.push(0x03);
        self.push_bt(bt)
    }

    pub fn if_(&mut self, bt: BlockType) -> &mut Self {
        self.code.push(0x04);
        self.push_bt(bt)
    }

    pub fn else_(&mut self) -> &mut Self {
        self.op(0x05)
    }

    pub fn end(&mut self) -> &mut Self {
        self.op(0x0B)
    }

    fn push_bt(&mut self, bt: BlockType) -> &mut Self {
        match bt {
            BlockType::Empty => self.code.push(0x40),
            BlockType::Val(vt) => self.code.push(vt as u8),
        }
        self
    }

    pub fn br(&mut self, depth: u32) -> &mut Self {
        self.code.push(0x0C);
        push_u32_leb(&mut self.code, depth);
        self
    }

    pub fn br_if(&mut self, depth: u32) -> &mut Self {
        self.code.push(0x0D);
        push_u32_leb(&mut self.code, depth);
        self
    }

    pub fn return_(&mut self) -> &mut Self {
        self.op(0x0F)
    }

    pub fn call(&mut self, func_idx: u32) -> &mut Self {
        self.code.push(0x10);
        push_u32_leb(&mut self.code, func_idx);
        self
    }

    pub fn call_indirect(&mut self, type_idx: u32) -> &mut Self {
        self.code.push(0x11);
        push_u32_leb(&mut self.code, type_idx);
        self.code.push(0x00); // table 0
        self
    }

    pub fn drop(&mut self) -> &mut Self {
        self.op(0x1A)
    }

    pub fn select(&mut self) -> &mut Self {
        self.op(0x1B)
    }

    pub fn local_get(&mut self, idx: u32) -> &mut Self {
        self.code.push(0x20);
        push_u32_leb(&mut self.code, idx);
        self
    }

    pub fn local_set(&mut self, idx: u32) -> &mut Self {
        self.code.push(0x21);
        push_u32_leb(&mut self.code, idx);
        self
    }

    pub fn local_tee(&mut self, idx: u32) -> &mut Self {
        self.code.push(0x22);
        push_u32_leb(&mut self.code, idx);
        self
    }

    pub fn global_get(&mut self, idx: u32) -> &mut Self {
        self.code.push(0x23);
        push_u32_leb(&mut self.code, idx);
        self
    }

    pub fn global_set(&mut self, idx: u32) -> &mut Self {
        self.code.push(0x24);
        push_u32_leb(&mut self.code, idx);
        self
    }

    pub fn mem_op(&mut self, opcode: u8, align_pow2: u32, offset: u32) -> &mut Self {
        self.code.push(opcode);
        push_u32_leb(&mut self.code, align_pow2);
        push_u32_leb(&mut self.code, offset);
        self
    }

    pub fn i32_load(&mut self, offset: u32) -> &mut Self {
        self.mem_op(0x28, 2, offset)
    }
    pub fn i64_load(&mut self, offset: u32) -> &mut Self {
        self.mem_op(0x29, 3, offset)
    }
    pub fn f64_load(&mut self, offset: u32) -> &mut Self {
        self.mem_op(0x2B, 3, offset)
    }
    pub fn i32_load8_u(&mut self, offset: u32) -> &mut Self {
        self.mem_op(0x2D, 0, offset)
    }
    pub fn i32_store(&mut self, offset: u32) -> &mut Self {
        self.mem_op(0x36, 2, offset)
    }
    pub fn i64_store(&mut self, offset: u32) -> &mut Self {
        self.mem_op(0x37, 3, offset)
    }
    pub fn f64_store(&mut self, offset: u32) -> &mut Self {
        self.mem_op(0x39, 3, offset)
    }
    pub fn i32_store8(&mut self, offset: u32) -> &mut Self {
        self.mem_op(0x3A, 0, offset)
    }

    pub fn memory_size(&mut self) -> &mut Self {
        self.code.push(0x3F);
        self.code.push(0x00);
        self
    }

    pub fn memory_grow(&mut self) -> &mut Self {
        self.code.push(0x40);
        self.code.push(0x00);
        self
    }

    pub fn i32_const(&mut self, v: i32) -> &mut Self {
        self.code.push(0x41);
        push_i32_leb(&mut self.code, v);
        self
    }

    pub fn i64_const(&mut self, v: i64) -> &mut Self {
        self.code.push(0x42);
        push_i64_leb(&mut self.code, v);
        self
    }

    pub fn f64_const(&mut self, v: f64) -> &mut Self {
        self.code.push(0x44);
        self.code.extend_from_slice(&v.to_bits().to_le_bytes());
        self
    }

    pub fn zero_const(&mut self, vt: ValType) -> &mut Self {
        match vt {
            ValType::I32 => self.i32_const(0),
            ValType::I64 => self.i64_const(0),
            ValType::F64 => self.f64_const(0.0),
        }
    }
}
