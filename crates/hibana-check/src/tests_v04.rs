use crate::check_and_lower;
use hibana_core::{Block, Expr, ExprKind, Program, Stmt, validate::validate_program};
use hibana_hir::load_and_lower;

fn check_ok(src: &str) -> Program {
    let hir = load_and_lower(src, None).expect("HIR lower failed");
    let prog = check_and_lower(&hir).expect("typecheck failed");
    validate_program(&prog).expect("Core IR validation failed");
    prog
}

fn check_err(src: &str) -> String {
    let hir = load_and_lower(src, None).expect("HIR lower failed");
    check_and_lower(&hir).unwrap_err().msg
}

fn collect_handle_ops_block(b: &Block, out: &mut Vec<String>) {
    for s in &b.stmts {
        match s {
            Stmt::Let { init, .. } | Stmt::Assign { value: init, .. } | Stmt::Expr(init) => {
                collect_handle_ops_expr(init, out);
            }
            Stmt::While { cond, body, .. } => {
                collect_handle_ops_expr(cond, out);
                collect_handle_ops_block(body, out);
            }
            Stmt::Return { value: Some(v), .. } => collect_handle_ops_expr(v, out),
            _ => {}
        }
    }
    if let Some(t) = &b.tail {
        collect_handle_ops_expr(t, out);
    }
}

fn collect_handle_ops_expr(e: &Expr, out: &mut Vec<String>) {
    match &e.kind {
        ExprKind::Handle { arms, body, .. } => {
            for a in arms {
                out.push(a.op.0.clone());
                collect_handle_ops_block(&a.body, out);
            }
            collect_handle_ops_block(body, out);
        }
        ExprKind::Block(b) => collect_handle_ops_block(b, out),
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_handle_ops_expr(cond, out);
            collect_handle_ops_block(then_branch, out);
            if let Some(els) = else_branch {
                collect_handle_ops_block(els, out);
            }
        }
        _ => {}
    }
}

#[test]
fn generic_fail_and_capabilities_use_monomorphized_effect_op_ids() {
    let src = r#"
capability Ask<T> {
    fn ask() -> T
}

fn fail_str() -> int with Fail<String> {
    let r: Result<int, String> = Err('boom')
    r?
}

fn catch_int_only() -> Result<int, int> with Fail<String> {
    let x = fail_str()
    Ok(x + 1)
}

fn ask_both() -> String with Ask<int>, Ask<String> {
    let n: int = Ask::ask()
    let s = Ask::ask<String>()
    s + n.to_string()
}

fn main() {
    let out = with Ask<int> { ask() -> 42 }, Ask<String> { ask() -> 'val=' } in {
        ask_both()
    }
    let res = try {
        catch_int_only()
    }
    println(out)
    put(res.is_err())
}
"#;
    let prog = check_ok(src);
    let mut ops = Vec::new();
    for f in &prog.functions {
        collect_handle_ops_block(&f.body, &mut ops);
    }
    assert!(ops.iter().any(|o| o == "Fail<int>::fail"), "ops: {ops:?}");
    assert!(
        ops.iter().any(|o| o == "Fail<String>::fail"),
        "ops: {ops:?}"
    );
}

#[test]
fn ambiguous_generic_capability_call_is_rejected() {
    let src = r#"
capability Ask<T> {
    fn ask() -> T
}

fn bad() -> String with Ask<int>, Ask<String> {
    let x = Ask::ask()
    x.to_string()
}

fn main() {}
"#;
    let msg = check_err(src);
    assert!(
        msg.contains("一意に決まりません"),
        "unexpected error: {msg}"
    );
}

#[test]
fn root_main_attaches_panic_arms_for_multiple_fail_types() {
    let src = r#"
fn f_int() -> Result<int, int> { Ok(10) }
fn f_str() -> Result<int, String> { Ok(20) }

fn main() {
    let a = f_int()?
    let b = f_str()?
    put(a + b)
}
"#;
    let prog = check_ok(src);
    let entry_id = prog.entry.unwrap();
    let main_fn = prog.func(entry_id).unwrap();
    let tail = main_fn.body.tail.as_ref().unwrap();
    let ExprKind::Handle { arms, .. } = &tail.kind else {
        panic!("expected root Handle on main");
    };
    let arm_ops: Vec<&str> = arms.iter().map(|a| a.op.0.as_str()).collect();
    assert!(arm_ops.contains(&"Fail<int>::fail"));
    assert!(arm_ops.contains(&"Fail<String>::fail"));
}

#[test]
fn surface_friction_fixes_typecheck_and_validate() {
    let src = r#"
use std -> *
use std::math -> *
use std::collections -> *

struct Runner {
    cb: (String) -> int
}

fn id_val<T>(x: T) -> T { x }

fn main() {
    let mut acc = 1.5e2
    acc += 2.5e1
    let mut n = 10
    n += 5
    n -= 3
    n *= 2

    let f = { s -> s.len() }
    let lens = ['aa', 'bbb'].map(f)

    let add = { a, b -> a + b }
    let sum = lens.fold(0, add)

    let dbl = { x -> x * 2 }
    let first_dbl = if lens.len() > 0 { dbl(lens[0]) } else { 0 }

    let inc = { x -> x + 1 }
    let multi_call = inc(lens.len()) + inc(-5)

    let cb_fn = { s -> s.len() + 1 }
    let r = Runner { cb: cb_fn }
    let r_out = r.cb('hello')

    let typed_ufcs = 42.id_val<int>()

    let m = Map::empty<String, int>().insert('k', 99)
    let st = Set::from_vec(['a', 'b'])

    eprintln('warn')
    put(acc.round() + n + sum + first_dbl + multi_call + r_out + typed_ufcs + m.get('k').unwrap_or(0))
    put('hello'.contains('ell') && [1, 2].contains(2) && st.contains('a'))
    println('日本語'.to_utf8_bytes().from_utf8_bytes().unwrap_or(''))
}
"#;
    let _ = check_ok(src);
}
