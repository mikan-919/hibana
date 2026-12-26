//! Typed Core IR 単体での `Eval == Node.js` パリティテスト。
//!
//! フロントエンドを介さず Core IR を直接構築し、
//! - `Int53` (`Number`) / `UInt8` (`Uint8Array`) のゼロコストアンボクシング出力
//! - `Int64` (`BigInt`) の出力と `OverflowMode::Checked64` による 64bit 超過時の停止一致
//! - `float` 表示、構造体、`while`、`with`（`Console` 差し替えおよび `Exit` 脱出）の一致
//!
//! を検証する。

use hibana_core::{
    Block, CONSOLE_PRINTLN_OP, EffectOpId, EnumDef, EnumId, EnumVariantDef, Expr, ExprKind,
    FloatBinOp, FnId, Function, HandlerArm, HandlerId, IntBinOp, IntRep, Lit, LocalId,
    OverflowMode, Param, PhysicalRep, Program, Stmt, StructDef, StructId, TagArm,
};
use hibana_span::Span;
use std::fs;
use std::process::Command;

fn run_js_in_node(name: &str, js: &str) -> (bool, String, String) {
    let dir = std::env::temp_dir().join(format!(
        "hibana-v02-core-parity-{name}-{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let script = dir.join("main.cjs");
    fs::write(&script, js).unwrap();
    let out = Command::new("node").arg(&script).output().unwrap();
    let _ = fs::remove_dir_all(&dir);
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn println_stmt(expr: Expr) -> Stmt {
    let span = expr.span;
    let str_expr = if expr.rep == PhysicalRep::Str {
        expr
    } else {
        Expr::new(ExprKind::ToString(Box::new(expr)), PhysicalRep::Str, span)
    };
    Stmt::Expr(Expr::new(
        ExprKind::Perform {
            op: EffectOpId::new(CONSOLE_PRINTLN_OP),
            args: vec![str_expr],
        },
        PhysicalRep::Unit,
        span,
    ))
}

#[test]
fn int53_number_unboxing_vs_int64_bigint_and_uint8array() {
    let s = Span::default();
    // let bytes: Vec<UInt8> = [10, 20, 255]
    // let safe_sum: Int53 = 100 + 200 (ProvenInBounds)
    // let big_val: Int64 = 9007199254740992 + 5 (Checked64)
    let prog = Program {
        structs: Vec::new(),
        enums: Vec::new(),
        externs: Vec::new(),
        functions: vec![Function {
            id: FnId(0),
            name: "main".into(),
            params: Vec::new(),
            ret: PhysicalRep::Unit,
            takes_ctx: true,
            span: s,
            body: Block {
                rep: PhysicalRep::Unit,
                tail: None,
                stmts: vec![
                    Stmt::Let {
                        id: LocalId(0),
                        name: "bytes".into(),
                        mutable: false,
                        rep: PhysicalRep::Vec(Box::new(PhysicalRep::Int(IntRep::UInt8))),
                        init: Expr::new(
                            ExprKind::VecLit {
                                elem_rep: PhysicalRep::Int(IntRep::UInt8),
                                elems: vec![
                                    Expr::new(
                                        ExprKind::Lit(Lit::Int(10)),
                                        PhysicalRep::Int(IntRep::UInt8),
                                        s,
                                    ),
                                    Expr::new(
                                        ExprKind::Lit(Lit::Int(20)),
                                        PhysicalRep::Int(IntRep::UInt8),
                                        s,
                                    ),
                                    Expr::new(
                                        ExprKind::Lit(Lit::Int(255)),
                                        PhysicalRep::Int(IntRep::UInt8),
                                        s,
                                    ),
                                ],
                            },
                            PhysicalRep::Vec(Box::new(PhysicalRep::Int(IntRep::UInt8))),
                            s,
                        ),
                        span: s,
                    },
                    println_stmt(Expr::new(
                        ExprKind::Local(LocalId(0)),
                        PhysicalRep::Vec(Box::new(PhysicalRep::Int(IntRep::UInt8))),
                        s,
                    )),
                    Stmt::Let {
                        id: LocalId(1),
                        name: "safe_sum".into(),
                        mutable: false,
                        rep: PhysicalRep::Int(IntRep::Int53),
                        init: Expr::new(
                            ExprKind::IntBin {
                                op: IntBinOp::Add,
                                lhs: Box::new(Expr::new(
                                    ExprKind::Lit(Lit::Int(100)),
                                    PhysicalRep::Int(IntRep::Int53),
                                    s,
                                )),
                                rhs: Box::new(Expr::new(
                                    ExprKind::Lit(Lit::Int(200)),
                                    PhysicalRep::Int(IntRep::Int53),
                                    s,
                                )),
                                operand_rep: IntRep::Int53,
                                mode: OverflowMode::ProvenInBounds,
                            },
                            PhysicalRep::Int(IntRep::Int53),
                            s,
                        ),
                        span: s,
                    },
                    println_stmt(Expr::new(
                        ExprKind::Local(LocalId(1)),
                        PhysicalRep::Int(IntRep::Int53),
                        s,
                    )),
                    Stmt::Let {
                        id: LocalId(2),
                        name: "big_val".into(),
                        mutable: false,
                        rep: PhysicalRep::Int(IntRep::Int64),
                        init: Expr::new(
                            ExprKind::IntBin {
                                op: IntBinOp::Add,
                                lhs: Box::new(Expr::new(
                                    ExprKind::Lit(Lit::Int(9_007_199_254_740_992)),
                                    PhysicalRep::Int(IntRep::Int64),
                                    s,
                                )),
                                rhs: Box::new(Expr::new(
                                    ExprKind::Lit(Lit::Int(5)),
                                    PhysicalRep::Int(IntRep::Int64),
                                    s,
                                )),
                                operand_rep: IntRep::Int64,
                                mode: OverflowMode::Checked64,
                            },
                            PhysicalRep::Int(IntRep::Int64),
                            s,
                        ),
                        span: s,
                    },
                    println_stmt(Expr::new(
                        ExprKind::Local(LocalId(2)),
                        PhysicalRep::Int(IntRep::Int64),
                        s,
                    )),
                ],
            },
        }],
        entry: Some(FnId(0)),
        tests: Vec::new(),
        entry_provides_console: true,
        native_http_handler: None,
    };

    let js = hibana_js::emit_js(&prog).unwrap();
    // 物理表現アンボクシングの静的検査
    assert!(js.contains("Uint8Array.from([10, 20, 255])"), "JS:\n{js}");
    assert!(js.contains("(100 + 200)"), "JS:\n{js}");
    assert!(!js.contains("100n"), "Int53 が BigInt になっている:\n{js}");
    assert!(
        js.contains("$chk64((9007199254740992n + 5n)"),
        "Int64 Checked64 が BigInt + $chk64 になっていない:\n{js}"
    );

    let eval_out = hibana_eval::eval_program(&prog).unwrap();
    let (ok, node_stdout, node_stderr) = run_js_in_node("unbox-vs-bigint", &js);
    assert!(ok, "Node.js 失敗: {node_stderr}");
    assert_eq!(eval_out.stdout, "[10, 20, 255]\n300\n9007199254740997\n");
    assert_eq!(eval_out.stdout, node_stdout);
}

#[test]
fn int64_overflow_stops_identically_in_eval_and_nodejs() {
    let s = Span::default();
    let prog = Program {
        structs: Vec::new(),
        enums: Vec::new(),
        externs: Vec::new(),
        functions: vec![Function {
            id: FnId(0),
            name: "main".into(),
            params: Vec::new(),
            ret: PhysicalRep::Unit,
            takes_ctx: true,
            span: s,
            body: Block {
                rep: PhysicalRep::Unit,
                tail: None,
                stmts: vec![
                    println_stmt(Expr::new(
                        ExprKind::Lit(Lit::Str("before".into())),
                        PhysicalRep::Str,
                        s,
                    )),
                    println_stmt(Expr::new(
                        ExprKind::IntBin {
                            op: IntBinOp::Add,
                            lhs: Box::new(Expr::new(
                                ExprKind::Lit(Lit::Int(i64::MAX)),
                                PhysicalRep::Int(IntRep::Int64),
                                s,
                            )),
                            rhs: Box::new(Expr::new(
                                ExprKind::Lit(Lit::Int(1)),
                                PhysicalRep::Int(IntRep::Int64),
                                s,
                            )),
                            operand_rep: IntRep::Int64,
                            mode: OverflowMode::Checked64,
                        },
                        PhysicalRep::Int(IntRep::Int64),
                        s,
                    )),
                    println_stmt(Expr::new(
                        ExprKind::Lit(Lit::Str("after".into())),
                        PhysicalRep::Str,
                        s,
                    )),
                ],
            },
        }],
        entry: Some(FnId(0)),
        tests: Vec::new(),
        entry_provides_console: true,
        native_http_handler: None,
    };

    let eval_err = hibana_eval::eval_program(&prog).unwrap_err();
    assert_eq!(eval_err.msg, "オーバーフロー");

    let js = hibana_js::emit_js(&prog).unwrap();
    let (ok, node_stdout, node_stderr) = run_js_in_node("i64-overflow", &js);
    assert!(!ok, "Node.js が 64bit オーバーフローで停止しなかった");
    assert_eq!(node_stdout, "before\n");
    assert!(
        node_stderr.contains("実行時エラー: オーバーフロー"),
        "stderr: {node_stderr}"
    );
}

#[test]
fn with_console_interception_and_exit_abort_parity() {
    let s = Span::default();
    // 1. with Console(msg -> Console::println("[HOOK] " + msg)) { Console::println("hello") }
    // 2. let r = with Fail(e -> exit -1) { Perform("Fail::fail", ["boom"]); 999 }; println(r)
    // 3. float formatting (-0.0, 3.5) and Struct formatting
    let prog = Program {
        structs: vec![StructDef {
            id: StructId(0),
            name: "Point".into(),
            is_tuple: false,
            fields: vec![
                ("x".into(), PhysicalRep::Float64),
                ("y".into(), PhysicalRep::Float64),
            ],
        }],
        enums: Vec::new(),
        externs: Vec::new(),
        functions: vec![Function {
            id: FnId(0),
            name: "main".into(),
            params: Vec::new(),
            ret: PhysicalRep::Unit,
            takes_ctx: true,
            span: s,
            body: Block {
                rep: PhysicalRep::Unit,
                tail: None,
                stmts: vec![
                    Stmt::Expr(Expr::new(
                        ExprKind::Handle {
                            handler_id: HandlerId(1),
                            arms: vec![HandlerArm {
                                op: EffectOpId::new(CONSOLE_PRINTLN_OP),
                                captures: vec![(
                                    LocalId(10),
                                    "prefix".into(),
                                    PhysicalRep::Str,
                                    Expr::new(
                                        ExprKind::Lit(Lit::Str("[HOOK] ".into())),
                                        PhysicalRep::Str,
                                        s,
                                    ),
                                )],
                                params: vec![Param {
                                    id: LocalId(11),
                                    name: "msg".into(),
                                    rep: PhysicalRep::Str,
                                }],
                                ret: PhysicalRep::Unit,
                                body: Block {
                                    rep: PhysicalRep::Unit,
                                    tail: None,
                                    stmts: vec![println_stmt(Expr::new(
                                        ExprKind::StrConcat(
                                            Box::new(Expr::new(
                                                ExprKind::Local(LocalId(10)),
                                                PhysicalRep::Str,
                                                s,
                                            )),
                                            Box::new(Expr::new(
                                                ExprKind::Local(LocalId(11)),
                                                PhysicalRep::Str,
                                                s,
                                            )),
                                        ),
                                        PhysicalRep::Str,
                                        s,
                                    ))],
                                },
                                span: s,
                            }],
                            body: Block {
                                rep: PhysicalRep::Unit,
                                tail: None,
                                stmts: vec![println_stmt(Expr::new(
                                    ExprKind::Lit(Lit::Str("hello".into())),
                                    PhysicalRep::Str,
                                    s,
                                ))],
                            },
                        },
                        PhysicalRep::Unit,
                        s,
                    )),
                    Stmt::Let {
                        id: LocalId(20),
                        name: "aborted".into(),
                        mutable: false,
                        rep: PhysicalRep::Int(IntRep::Int32),
                        init: Expr::new(
                            ExprKind::Handle {
                                handler_id: HandlerId(2),
                                arms: vec![HandlerArm {
                                    op: EffectOpId::new("Fail::fail"),
                                    captures: Vec::new(),
                                    params: vec![Param {
                                        id: LocalId(21),
                                        name: "err".into(),
                                        rep: PhysicalRep::Str,
                                    }],
                                    ret: PhysicalRep::Never,
                                    body: Block {
                                        rep: PhysicalRep::Never,
                                        stmts: vec![println_stmt(Expr::new(
                                            ExprKind::Local(LocalId(21)),
                                            PhysicalRep::Str,
                                            s,
                                        ))],
                                        tail: Some(Box::new(Expr::new(
                                            ExprKind::Exit {
                                                handler_id: HandlerId(2),
                                                value: Box::new(Expr::new(
                                                    ExprKind::Lit(Lit::Int(-42)),
                                                    PhysicalRep::Int(IntRep::Int32),
                                                    s,
                                                )),
                                            },
                                            PhysicalRep::Never,
                                            s,
                                        ))),
                                    },
                                    span: s,
                                }],
                                body: Block {
                                    rep: PhysicalRep::Int(IntRep::Int32),
                                    stmts: vec![
                                        Stmt::Expr(Expr::new(
                                            ExprKind::Perform {
                                                op: EffectOpId::new("Fail::fail"),
                                                args: vec![Expr::new(
                                                    ExprKind::Lit(Lit::Str("caught".into())),
                                                    PhysicalRep::Str,
                                                    s,
                                                )],
                                            },
                                            PhysicalRep::Never,
                                            s,
                                        )),
                                        println_stmt(Expr::new(
                                            ExprKind::Lit(Lit::Str("unreachable".into())),
                                            PhysicalRep::Str,
                                            s,
                                        )),
                                    ],
                                    tail: Some(Box::new(Expr::new(
                                        ExprKind::Lit(Lit::Int(999)),
                                        PhysicalRep::Int(IntRep::Int32),
                                        s,
                                    ))),
                                },
                            },
                            PhysicalRep::Int(IntRep::Int32),
                            s,
                        ),
                        span: s,
                    },
                    println_stmt(Expr::new(
                        ExprKind::Local(LocalId(20)),
                        PhysicalRep::Int(IntRep::Int32),
                        s,
                    )),
                    println_stmt(Expr::new(
                        ExprKind::StructLit {
                            struct_id: StructId(0),
                            fields: vec![
                                Expr::new(ExprKind::Lit(Lit::Float(-0.0)), PhysicalRep::Float64, s),
                                Expr::new(
                                    ExprKind::FloatBin {
                                        op: FloatBinOp::Add,
                                        lhs: Box::new(Expr::new(
                                            ExprKind::Lit(Lit::Float(1.25)),
                                            PhysicalRep::Float64,
                                            s,
                                        )),
                                        rhs: Box::new(Expr::new(
                                            ExprKind::Lit(Lit::Float(2.5)),
                                            PhysicalRep::Float64,
                                            s,
                                        )),
                                    },
                                    PhysicalRep::Float64,
                                    s,
                                ),
                            ],
                        },
                        PhysicalRep::Struct(StructId(0)),
                        s,
                    )),
                ],
            },
        }],
        entry: Some(FnId(0)),
        tests: Vec::new(),
        entry_provides_console: true,
        native_http_handler: None,
    };

    let eval_out = hibana_eval::eval_program(&prog).unwrap();
    let js = hibana_js::emit_js(&prog).unwrap();
    let (ok, node_stdout, node_stderr) = run_js_in_node("with-and-exit", &js);
    assert!(ok, "Node.js 失敗: {node_stderr}");
    assert_eq!(
        eval_out.stdout,
        "[HOOK] hello\ncaught\n-42\nPoint { x: -0, y: 3.75 }\n"
    );
    assert_eq!(eval_out.stdout, node_stdout);
}

#[test]
fn enum_switch_tag_and_deep_eq_parity() {
    let s = Span::default();
    // enum Option<UInt8> { None, Some(UInt8) }
    let opt_rep = PhysicalRep::Enum(EnumId(0));
    let some_42 = Expr::new(
        ExprKind::EnumLit {
            enum_id: EnumId(0),
            variant_index: 1,
            fields: vec![Expr::new(
                ExprKind::Lit(Lit::Int(42)),
                PhysicalRep::Int(IntRep::UInt8),
                s,
            )],
        },
        opt_rep.clone(),
        s,
    );
    let none_val = Expr::new(
        ExprKind::EnumLit {
            enum_id: EnumId(0),
            variant_index: 0,
            fields: Vec::new(),
        },
        opt_rep.clone(),
        s,
    );

    let prog = Program {
        structs: Vec::new(),
        enums: vec![EnumDef {
            id: EnumId(0),
            name: "std::Option".into(),
            variants: vec![
                EnumVariantDef {
                    name: "std::None".into(),
                    fields: Vec::new(),
                },
                EnumVariantDef {
                    name: "std::Some".into(),
                    fields: vec![PhysicalRep::Int(IntRep::UInt8)],
                },
            ],
        }],
        externs: Vec::new(),
        functions: vec![Function {
            id: FnId(0),
            name: "main".into(),
            params: Vec::new(),
            ret: PhysicalRep::Unit,
            takes_ctx: true,
            span: s,
            body: Block {
                rep: PhysicalRep::Unit,
                tail: None,
                stmts: vec![
                    Stmt::Let {
                        id: LocalId(0),
                        name: "a".into(),
                        mutable: false,
                        rep: opt_rep.clone(),
                        init: some_42.clone(),
                        span: s,
                    },
                    println_stmt(Expr::new(ExprKind::Local(LocalId(0)), opt_rep.clone(), s)),
                    println_stmt(none_val.clone()),
                    println_stmt(Expr::new(
                        ExprKind::DeepEq {
                            eq: true,
                            lhs: Box::new(Expr::new(
                                ExprKind::Local(LocalId(0)),
                                opt_rep.clone(),
                                s,
                            )),
                            rhs: Box::new(some_42),
                        },
                        PhysicalRep::Bool,
                        s,
                    )),
                    println_stmt(Expr::new(
                        ExprKind::SwitchTag {
                            scrutinee: Box::new(Expr::new(ExprKind::Local(LocalId(0)), opt_rep, s)),
                            enum_id: EnumId(0),
                            arms: vec![
                                TagArm {
                                    variant_index: 0,
                                    bindings: Vec::new(),
                                    body: Block {
                                        stmts: Vec::new(),
                                        tail: Some(Box::new(Expr::new(
                                            ExprKind::Lit(Lit::Int(0)),
                                            PhysicalRep::Int(IntRep::Int32),
                                            s,
                                        ))),
                                        rep: PhysicalRep::Int(IntRep::Int32),
                                    },
                                },
                                TagArm {
                                    variant_index: 1,
                                    bindings: vec![(
                                        Some(LocalId(1)),
                                        PhysicalRep::Int(IntRep::UInt8),
                                    )],
                                    body: Block {
                                        stmts: Vec::new(),
                                        tail: Some(Box::new(Expr::new(
                                            ExprKind::IntBin {
                                                op: IntBinOp::Add,
                                                lhs: Box::new(Expr::new(
                                                    ExprKind::Local(LocalId(1)),
                                                    PhysicalRep::Int(IntRep::Int32),
                                                    s,
                                                )),
                                                rhs: Box::new(Expr::new(
                                                    ExprKind::Lit(Lit::Int(8)),
                                                    PhysicalRep::Int(IntRep::Int32),
                                                    s,
                                                )),
                                                operand_rep: IntRep::Int32,
                                                mode: OverflowMode::ProvenInBounds,
                                            },
                                            PhysicalRep::Int(IntRep::Int32),
                                            s,
                                        ))),
                                        rep: PhysicalRep::Int(IntRep::Int32),
                                    },
                                },
                            ],
                            default: None,
                        },
                        PhysicalRep::Int(IntRep::Int32),
                        s,
                    )),
                ],
            },
        }],
        entry: Some(FnId(0)),
        tests: Vec::new(),
        entry_provides_console: true,
        native_http_handler: None,
    };

    let eval_out = hibana_eval::eval_program(&prog).unwrap();
    let js = hibana_js::emit_js(&prog).unwrap();
    let (ok, node_stdout, node_stderr) = run_js_in_node("enum-switch-tag", &js);
    assert!(ok, "Node.js 失敗: {node_stderr}\nJS:\n{js}");
    assert_eq!(eval_out.stdout, "std::Some(42)\nstd::None\ntrue\n50\n");
    assert_eq!(eval_out.stdout, node_stdout);
}
