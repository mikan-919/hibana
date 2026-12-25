//! 純 Rust・外部クレート依存ゼロのアンボクシング WebAssembly バックエンド（`hibana-wasm`）。
//!
//! - `hibana-core` と `hibana-span` のみに依存する。
//! - `PhysicalRep` を直接 WASM の `i32` / `i64` / `f64` にアンボクシングし、16 バイトタグ付き値を一切使わない。
//! - `main` 実行モードとライブラリ公開モード（ABI JSON・JS グルー・`.d.mts` 型定義）の双方を提供する。

mod emit_expr;
mod emit_fn;
mod emit_ops;
mod encode;
pub mod glue;
pub mod layout;
mod runtime;
mod runtime_show;
mod runtime_str;
mod runtime_v04;
mod runtime_v04_utf8;

pub use glue::{
    WasmBoundaryType, WasmExportSpec, WasmLibraryArtifact, build_abi_json, build_library_dts,
    build_library_js_glue, emit_wasm_main_runner_mjs,
};
pub use layout::FAILURE_OFFSET;

use emit_fn::{FnEmitCtx, PendingThunk, build_main_export_wrapper, user_fn_sig};
use encode::{
    FuncSig, ValType, WasmFnBuilder, push_i32_leb, push_i64_leb, push_name, push_section,
    push_u32_leb,
};
use hibana_core::{ExternFnId, FnId, PhysicalRep, Program};
use hibana_span::{Error, R};
use layout::{ROOT_CONSOLE_CTX_PTR, StaticDataPool, val_type};
use runtime::RuntimeFnIds;
use std::collections::{HashMap, VecDeque};

pub(crate) struct ModuleCtx<'p> {
    pub program: &'p Program,
    pub pool: StaticDataPool,
    pub rt: RuntimeFnIds,
    pub sigs: Vec<FuncSig>,
    pub sig_map: HashMap<FuncSig, u32>,
    pub imports: Vec<(String, String, u32)>,
    pub defined_sigs: Vec<u32>,
    pub fn_indices: HashMap<FnId, u32>,
    pub extern_indices: HashMap<ExternFnId, u32>,
    pub table_elems: Vec<u32>,
    pub pending_thunks: VecDeque<PendingThunk>,
}

impl<'p> ModuleCtx<'p> {
    pub fn intern_sig(&mut self, sig: FuncSig) -> u32 {
        if let Some(&idx) = self.sig_map.get(&sig) {
            return idx;
        }
        let idx = self.sigs.len() as u32;
        self.sigs.push(sig.clone());
        self.sig_map.insert(sig, idx);
        idx
    }

    pub fn add_import(&mut self, module: &str, name: &str, sig: FuncSig) -> u32 {
        let sig_idx = self.intern_sig(sig);
        let fn_idx = self.imports.len() as u32;
        self.imports
            .push((module.to_string(), name.to_string(), sig_idx));
        fn_idx
    }

    pub fn alloc_defined_fn(&mut self, sig: FuncSig) -> u32 {
        let sig_idx = self.intern_sig(sig);
        let fn_idx = (self.imports.len() + self.defined_sigs.len()) as u32;
        self.defined_sigs.push(sig_idx);
        fn_idx
    }

    pub fn register_table_fn(&mut self, fn_idx: u32) -> u32 {
        let tidx = self.table_elems.len() as u32;
        self.table_elems.push(fn_idx);
        tidx
    }
}

/// `main` 実行用の `.wasm` バイナリを生成する。
pub fn emit_wasm(program: &Program) -> R<Vec<u8>> {
    emit_wasm_inner(program, None)
}

/// ライブラリモード（指定公開関数群エクスポート＋ABI JSON＋JS 接続コード＋`.d.mts`）を生成する。
pub fn emit_wasm_library(program: &Program, exports: &[WasmExportSpec]) -> R<WasmLibraryArtifact> {
    let wasm_bytes = emit_wasm_inner(program, Some(exports))?;
    let abi_json = build_abi_json(exports);
    let js_glue = build_library_js_glue(&abi_json);
    let dts = build_library_dts(exports);
    Ok(WasmLibraryArtifact {
        wasm_bytes,
        abi_json,
        js_glue,
        dts,
    })
}

fn emit_wasm_inner(program: &Program, lib_exports: Option<&[WasmExportSpec]>) -> R<Vec<u8>> {
    for ext in &program.externs {
        if ext.is_async {
            return Err(Error::new(format!(
                "非同期 extern 関数 {} は同期 WASM バックエンドではサポートされません",
                ext.name
            )));
        }
    }

    let mut m = ModuleCtx {
        program,
        pool: StaticDataPool::new(),
        rt: RuntimeFnIds::default(),
        sigs: Vec::new(),
        sig_map: HashMap::new(),
        imports: Vec::new(),
        defined_sigs: Vec::new(),
        fn_indices: HashMap::new(),
        extern_indices: HashMap::new(),
        table_elems: Vec::new(),
        pending_thunks: VecDeque::new(),
    };

    // 1. ホストインポート登録 (`hibana` 名前空間)
    m.rt.imp_write = Some(m.add_import(
        "hibana",
        "write",
        FuncSig {
            params: vec![ValType::I32, ValType::I32, ValType::I32],
            results: vec![],
        },
    ));
    m.rt.imp_fpow = Some(m.add_import(
        "hibana",
        "fpow",
        FuncSig {
            params: vec![ValType::F64, ValType::F64],
            results: vec![ValType::F64],
        },
    ));
    m.rt.imp_frem = Some(m.add_import(
        "hibana",
        "frem",
        FuncSig {
            params: vec![ValType::F64, ValType::F64],
            results: vec![ValType::F64],
        },
    ));
    m.rt.imp_ffmt = Some(m.add_import(
        "hibana",
        "ffmt",
        FuncSig {
            params: vec![ValType::F64],
            results: vec![ValType::I32],
        },
    ));
    for ext in &program.externs {
        let mod_name = if ext.module.is_empty() {
            "hibana_host"
        } else {
            ext.module.as_str()
        };
        let sig = FuncSig {
            params: ext.params.iter().map(val_type).collect(),
            results: vec![val_type(&ext.ret)],
        };
        let idx = m.add_import(mod_name, &ext.name, sig);
        m.extern_indices.insert(ext.id, idx);
    }

    // 2. ランタイム補助関数のシグネチャ先行確保
    let sig_i32_to_i32 = FuncSig {
        params: vec![ValType::I32],
        results: vec![ValType::I32],
    };
    let sig_void = FuncSig {
        params: vec![],
        results: vec![],
    };
    let sig_2i32_void = FuncSig {
        params: vec![ValType::I32, ValType::I32],
        results: vec![],
    };
    let sig_3i32_void = FuncSig {
        params: vec![ValType::I32, ValType::I32, ValType::I32],
        results: vec![],
    };
    let sig_2i32_i32 = FuncSig {
        params: vec![ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    };
    let sig_i64_i32_i32 = FuncSig {
        params: vec![ValType::I64, ValType::I32],
        results: vec![ValType::I32],
    };
    let sig_i64_i32_i64 = FuncSig {
        params: vec![ValType::I64, ValType::I32],
        results: vec![ValType::I64],
    };
    let sig_2i64_i32_i64 = FuncSig {
        params: vec![ValType::I64, ValType::I64, ValType::I32],
        results: vec![ValType::I64],
    };
    let sig_2i64_2i32_i64 = FuncSig {
        params: vec![ValType::I64, ValType::I64, ValType::I32, ValType::I32],
        results: vec![ValType::I64],
    };

    m.rt.alloc = m.alloc_defined_fn(sig_i32_to_i32.clone());
    m.rt.reset = m.alloc_defined_fn(sig_void.clone());
    m.rt.fail = m.alloc_defined_fn(sig_2i32_void);
    m.rt.memcopy = m.alloc_defined_fn(sig_3i32_void);
    m.rt.chku8 = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.chk32 = m.alloc_defined_fn(sig_i64_i32_i32.clone());
    m.rt.chk53 = m.alloc_defined_fn(sig_i64_i32_i64.clone());
    m.rt.add64_chk = m.alloc_defined_fn(sig_2i64_i32_i64.clone());
    m.rt.sub64_chk = m.alloc_defined_fn(sig_2i64_i32_i64.clone());
    m.rt.mul64_chk = m.alloc_defined_fn(sig_2i64_i32_i64.clone());
    m.rt.div64 = m.alloc_defined_fn(sig_2i64_2i32_i64.clone());
    m.rt.rem64 = m.alloc_defined_fn(sig_2i64_2i32_i64);
    m.rt.neg64_chk = m.alloc_defined_fn(sig_i64_i32_i64);
    m.rt.ipow64 = m.alloc_defined_fn(sig_2i64_i32_i64);
    m.rt.fchk = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::F64, ValType::I32],
        results: vec![ValType::F64],
    });
    m.rt.fdiv = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::F64, ValType::F64, ValType::I32],
        results: vec![ValType::F64],
    });
    m.rt.fsqrt = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::F64, ValType::I32],
        results: vec![ValType::F64],
    });
    m.rt.ffloor = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::F64, ValType::I32],
        results: vec![ValType::I64],
    });
    m.rt.fceil = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::F64, ValType::I32],
        results: vec![ValType::I64],
    });
    m.rt.fround = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::F64, ValType::I32],
        results: vec![ValType::I64],
    });
    m.rt.find_ctx = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I32, ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    });
    m.rt.root_println = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I32, ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    });
    m.rt.root_eprintln = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I32, ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    });
    m.rt.str_eq = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.str_cmp = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.str_cat = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.utf8_len = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I32],
        results: vec![ValType::I64],
    });
    m.rt.str_slice = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I32, ValType::I64, ValType::I64, ValType::I32],
        results: vec![ValType::I32],
    });
    m.rt.str_starts_with = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.str_ends_with = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.str_contains = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.str_index_of = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.str_split = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.str_code = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I32],
        results: vec![ValType::I64],
    });
    m.rt.char_from_code = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I64],
        results: vec![ValType::I32],
    });
    m.rt.parse_int = m.alloc_defined_fn(sig_i32_to_i32.clone());
    m.rt.parse_float = m.alloc_defined_fn(sig_i32_to_i32.clone());
    m.rt.str_to_utf8_bytes = m.alloc_defined_fn(sig_i32_to_i32.clone());
    m.rt.str_from_utf8_bytes = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.i64_str = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I64],
        results: vec![ValType::I32],
    });
    m.rt.quote_str = m.alloc_defined_fn(sig_i32_to_i32);
    m.rt.show_any = m.alloc_defined_fn(sig_i64_i32_i32);
    m.rt.deep_eq_any = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I64, ValType::I64, ValType::I32],
        results: vec![ValType::I32],
    });
    m.rt.vec_push_u8 = m.alloc_defined_fn(sig_2i32_i32.clone());
    m.rt.vec_push_32 = m.alloc_defined_fn(sig_2i32_i32);
    m.rt.vec_push_64 = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I32, ValType::I64],
        results: vec![ValType::I32],
    });
    m.rt.vec_set_u8 = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    });
    m.rt.vec_set_32 = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        results: vec![ValType::I32],
    });
    m.rt.vec_set_64 = m.alloc_defined_fn(FuncSig {
        params: vec![ValType::I32, ValType::I32, ValType::I64, ValType::I32],
        results: vec![ValType::I32],
    });

    // table[0] == root_println, table[1] == root_eprintln
    let root_tbl = m.register_table_fn(m.rt.root_println);
    debug_assert_eq!(root_tbl, 0);
    let err_tbl = m.register_table_fn(m.rt.root_eprintln);
    debug_assert_eq!(err_tbl, 1);

    // 3. ユーザ定義関数の WASM インデックス確保
    for func in &program.functions {
        let idx = m.alloc_defined_fn(user_fn_sig(func));
        m.fn_indices.insert(func.id, idx);
    }

    // 4. ユーザ関数本体のコンパイル
    let mut user_bodies = Vec::with_capacity(program.functions.len());
    for func in &program.functions {
        user_bodies.push(FnEmitCtx::compile_user_fn(&mut m, func));
    }

    // 5. クロージャ・ハンドラアームの動的サンクのコンパイル（サンク内部のネストも完遂）
    let mut thunk_bodies: Vec<(u32, Vec<u8>)> = Vec::new();
    while let Some(thunk) = m.pending_thunks.pop_front() {
        let body = FnEmitCtx::compile_thunk(&mut m, &thunk);
        thunk_bodies.push((thunk.func_idx, body));
    }

    // 6. エクスポートラッパー関数構築
    let mut export_items: Vec<(String, u8, u32)> = vec![
        ("memory".into(), 0x02, 0),
        ("__hibana_alloc".into(), 0x00, m.rt.alloc),
        ("__hibana_reset".into(), 0x00, m.rt.reset),
    ];
    let mut wrapper_bodies: Vec<Vec<u8>> = Vec::new();

    if let Some(specs) = lib_exports {
        for spec in specs {
            let func = program.func(spec.core_fn_id).ok_or_else(|| {
                Error::new(format!("公開関数 {} が Core IR にありません", spec.name))
            })?;
            let target_idx = m.fn_indices[&func.id];
            let params_vt: Vec<ValType> = func
                .params
                .iter()
                .map(|p| boundary_param_vt(&p.rep))
                .collect();
            let results_vt = if matches!(func.ret, PhysicalRep::Unit | PhysicalRep::Never) {
                vec![]
            } else if matches!(func.ret, PhysicalRep::Int(_)) {
                vec![ValType::I64]
            } else {
                vec![val_type(&func.ret)]
            };
            let w_idx = m.alloc_defined_fn(FuncSig {
                params: params_vt,
                results: results_vt.clone(),
            });
            let mut fb = WasmFnBuilder::new(func.params.len() as u32);
            for (i, p) in func.params.iter().enumerate() {
                fb.local_get(i as u32);
                // 境界からは整数を常に i64 で受け取り、内部表現が UInt8 / Int32 なら境界検査付きで縮小する
                if let PhysicalRep::Int(irep) = p.rep {
                    match irep {
                        hibana_core::IntRep::UInt8 => {
                            fb.i32_const(0)
                                .call(m.rt.chk32)
                                .i32_const(0)
                                .call(m.rt.chku8);
                        }
                        hibana_core::IntRep::Int32 => {
                            fb.i32_const(0).call(m.rt.chk32);
                        }
                        hibana_core::IntRep::Int53 => {
                            fb.i32_const(0).call(m.rt.chk53);
                        }
                        hibana_core::IntRep::Int64 => {}
                    }
                }
            }
            if func.takes_ctx {
                fb.i32_const(ROOT_CONSOLE_CTX_PTR as i32);
            }
            fb.call(target_idx);
            if results_vt.is_empty() {
                fb.drop();
            } else if let PhysicalRep::Int(irep) = func.ret
                && matches!(
                    irep,
                    hibana_core::IntRep::UInt8 | hibana_core::IntRep::Int32
                )
            {
                if irep == hibana_core::IntRep::UInt8 {
                    fb.op(0xAD);
                } else {
                    fb.op(0xAC);
                }
            }
            wrapper_bodies.push(fb.finish_body());
            export_items.push((spec.name.clone(), 0x00, w_idx));
        }
    } else if let Some(entry_id) = program.entry
        && let Some(entry_fn) = program.func(entry_id)
    {
        let target_idx = m.fn_indices[&entry_id];
        let w_idx = m.alloc_defined_fn(sig_void);
        wrapper_bodies.push(build_main_export_wrapper(
            entry_id,
            target_idx,
            entry_fn.takes_ctx,
            program.entry_provides_console,
            val_type(&entry_fn.ret),
            m.rt.reset,
        ));
        export_items.push(("main".into(), 0x00, w_idx));
    }

    // 7. 静的データ確定とランタイム関数本体の構築
    let rt = m.rt;
    let rt_bodies = vec![
        runtime::build_alloc(0),
        runtime::build_reset(),
        runtime::build_fail(),
        runtime::build_memcopy(),
        runtime::build_chku8(&rt, &m.pool),
        runtime::build_chk32(&rt, &m.pool),
        runtime::build_chk53(&rt, &m.pool),
        runtime::build_add64_chk(&rt, &m.pool),
        runtime::build_sub64_chk(&rt, &m.pool),
        runtime::build_mul64_chk(&rt, &m.pool),
        runtime::build_div64(&rt, &m.pool),
        runtime::build_rem64(&rt, &m.pool),
        runtime::build_neg64_chk(&rt, &m.pool),
        runtime::build_ipow64(&rt, &m.pool),
        runtime::build_fchk(&rt, &m.pool),
        runtime::build_fdiv(&rt, &m.pool),
        runtime::build_fsqrt(&rt, &m.pool),
        runtime::build_ffloor(&rt, &m.pool),
        runtime_v04::build_fceil(&rt, &m.pool),
        runtime_v04::build_fround(&rt, &m.pool),
        runtime::build_find_ctx(&rt, &m.pool),
        runtime::build_root_println(&rt, &m.pool),
        runtime_v04::build_root_eprintln(&rt, &m.pool),
        runtime_str::build_str_eq(),
        runtime_str::build_str_cmp(),
        runtime_str::build_str_cat(&rt),
        runtime_str::build_utf8_len(),
        runtime_str::build_str_slice(&rt, &m.pool),
        runtime_str::build_str_starts_with(),
        runtime_v04::build_str_ends_with(),
        runtime_v04::build_str_contains(),
        runtime_v04::build_str_index_of(&rt),
        runtime_str::build_str_split(&rt),
        runtime_str::build_str_code(),
        runtime_v04::build_char_from_code(&rt, &m.pool),
        runtime_str::build_parse_int(&rt, &m.pool),
        runtime_v04_utf8::build_parse_float(&rt, &m.pool),
        runtime_v04_utf8::build_str_to_utf8_bytes(&rt),
        runtime_v04_utf8::build_str_from_utf8_bytes(&rt, &m.pool),
        runtime_str::build_i64_str(&rt),
        runtime_show::build_quote_str(&rt),
        runtime_show::build_show_any(&rt, &m.pool),
        runtime::build_deep_eq_any(&rt),
        runtime_show::build_vec_push(&rt, 1, ValType::I32),
        runtime_show::build_vec_push(&rt, 4, ValType::I32),
        runtime_show::build_vec_push(&rt, 8, ValType::I64),
        runtime_show::build_vec_set(&rt, &m.pool, 1),
        runtime_show::build_vec_set(&rt, &m.pool, 4),
        runtime_show::build_vec_set(&rt, &m.pool, 8),
    ];

    let (data_bytes, heap_base) = m.pool.finalize();
    let min_pages = (heap_base + 65536).div_ceil(65536).max(2);

    // 8. WASM バイナリモジュール直列化
    let mut wasm = Vec::with_capacity(16384);
    wasm.extend_from_slice(b"\0asm");
    wasm.extend_from_slice(&1u32.to_le_bytes());

    // Section 1: Type
    let mut sec_type = Vec::new();
    push_u32_leb(&mut sec_type, m.sigs.len() as u32);
    for sig in &m.sigs {
        sec_type.push(0x60);
        push_u32_leb(&mut sec_type, sig.params.len() as u32);
        for p in &sig.params {
            sec_type.push(*p as u8);
        }
        push_u32_leb(&mut sec_type, sig.results.len() as u32);
        for r in &sig.results {
            sec_type.push(*r as u8);
        }
    }
    push_section(&mut wasm, 1, &sec_type);

    // Section 2: Import
    if !m.imports.is_empty() {
        let mut sec_imp = Vec::new();
        push_u32_leb(&mut sec_imp, m.imports.len() as u32);
        for (mod_name, fn_name, sig_idx) in &m.imports {
            push_name(&mut sec_imp, mod_name);
            push_name(&mut sec_imp, fn_name);
            sec_imp.push(0x00);
            push_u32_leb(&mut sec_imp, *sig_idx);
        }
        push_section(&mut wasm, 2, &sec_imp);
    }

    // Section 3: Function
    let mut sec_fn = Vec::new();
    push_u32_leb(&mut sec_fn, m.defined_sigs.len() as u32);
    for &sig_idx in &m.defined_sigs {
        push_u32_leb(&mut sec_fn, sig_idx);
    }
    push_section(&mut wasm, 3, &sec_fn);

    // Section 4: Table
    let mut sec_tbl = Vec::new();
    push_u32_leb(&mut sec_tbl, 1);
    sec_tbl.push(0x70); // funcref
    sec_tbl.push(0x01); // has max
    let tlen = m.table_elems.len() as u32;
    push_u32_leb(&mut sec_tbl, tlen);
    push_u32_leb(&mut sec_tbl, tlen);
    push_section(&mut wasm, 4, &sec_tbl);

    // Section 5: Memory
    let mut sec_mem = Vec::new();
    push_u32_leb(&mut sec_mem, 1);
    sec_mem.push(0x01); // has max
    push_u32_leb(&mut sec_mem, min_pages);
    push_u32_leb(&mut sec_mem, 4096); // max 256 MiB
    push_section(&mut wasm, 5, &sec_mem);

    // Section 6: Global
    let mut sec_glob = Vec::new();
    push_u32_leb(&mut sec_glob, 5);
    // G0: $heap_ptr (mut i32 = heap_base)
    sec_glob.extend_from_slice(&[ValType::I32 as u8, 0x01, 0x41]);
    push_i32_leb(&mut sec_glob, heap_base as i32);
    sec_glob.push(0x0B);
    // G1: $unwind_active (mut i32 = 0)
    sec_glob.extend_from_slice(&[ValType::I32 as u8, 0x01, 0x41, 0x00, 0x0B]);
    // G2: $unwind_hid (mut i32 = 0)
    sec_glob.extend_from_slice(&[ValType::I32 as u8, 0x01, 0x41, 0x00, 0x0B]);
    // G3: $unwind_i64 (mut i64 = 0)
    sec_glob.extend_from_slice(&[ValType::I64 as u8, 0x01, 0x42]);
    push_i64_leb(&mut sec_glob, 0);
    sec_glob.push(0x0B);
    // G4: $unwind_f64 (mut f64 = 0.0)
    sec_glob.extend_from_slice(&[ValType::F64 as u8, 0x01, 0x44]);
    sec_glob.extend_from_slice(&0.0f64.to_bits().to_le_bytes());
    sec_glob.push(0x0B);
    push_section(&mut wasm, 6, &sec_glob);

    // Section 7: Export
    let mut sec_exp = Vec::new();
    push_u32_leb(&mut sec_exp, export_items.len() as u32);
    for (ename, ekind, eidx) in &export_items {
        push_name(&mut sec_exp, ename);
        sec_exp.push(*ekind);
        push_u32_leb(&mut sec_exp, *eidx);
    }
    push_section(&mut wasm, 7, &sec_exp);

    // Section 9: Element
    let mut sec_elem = Vec::new();
    push_u32_leb(&mut sec_elem, 1);
    sec_elem.push(0x00); // active table 0
    sec_elem.push(0x41);
    push_i32_leb(&mut sec_elem, 0);
    sec_elem.push(0x0B);
    push_u32_leb(&mut sec_elem, m.table_elems.len() as u32);
    for &fidx in &m.table_elems {
        push_u32_leb(&mut sec_elem, fidx);
    }
    push_section(&mut wasm, 9, &sec_elem);

    // Section 10: Code（定義順 = rt_bodies -> user_bodies -> thunk_bodies -> wrapper_bodies）
    thunk_bodies.sort_unstable_by_key(|(idx, _)| *idx);
    let total_defined =
        rt_bodies.len() + user_bodies.len() + thunk_bodies.len() + wrapper_bodies.len();
    debug_assert_eq!(total_defined, m.defined_sigs.len());
    let mut sec_code = Vec::new();
    push_u32_leb(&mut sec_code, total_defined as u32);
    for b in rt_bodies {
        sec_code.extend_from_slice(&b);
    }
    for b in user_bodies {
        sec_code.extend_from_slice(&b);
    }
    for (_, b) in thunk_bodies {
        sec_code.extend_from_slice(&b);
    }
    for b in wrapper_bodies {
        sec_code.extend_from_slice(&b);
    }
    push_section(&mut wasm, 10, &sec_code);

    // Section 11: Data (offset 8)
    let mut sec_data = Vec::new();
    push_u32_leb(&mut sec_data, 1);
    sec_data.push(0x00);
    sec_data.push(0x41);
    push_i32_leb(&mut sec_data, 8);
    sec_data.push(0x0B);
    push_u32_leb(&mut sec_data, data_bytes.len() as u32);
    sec_data.extend_from_slice(&data_bytes);
    push_section(&mut wasm, 11, &sec_data);

    Ok(wasm)
}

fn boundary_param_vt(rep: &PhysicalRep) -> ValType {
    match rep {
        PhysicalRep::Int(_) => ValType::I64,
        _ => val_type(rep),
    }
}
