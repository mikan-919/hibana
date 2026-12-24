use crate::check_and_lower;
use hibana_core::{ExprKind, IntRep, OverflowMode, PhysicalRep};
use hibana_hir::load_and_lower;

#[test]
fn z3_determines_uint8_int53_int64_and_overflow_modes_directly_from_hir() {
    let src = r#"
pub type Byte = int[x -> 0 <= x && x <= 255]
pub type Sum2 = int[x -> 0 <= x && x <= 510]
pub fn add_bytes(a: Byte, b: Byte) -> Sum2 with {} { a + b }
pub fn add_general(a: int, b: int) -> int with {} { a + b }
fn main() {}
"#;
    let hir = load_and_lower(src, None).unwrap();
    let core = check_and_lower(&hir).unwrap();

    let f_bytes = core
        .functions
        .iter()
        .find(|f| f.name == "add_bytes")
        .unwrap();
    assert_eq!(f_bytes.params[0].rep, PhysicalRep::Int(IntRep::UInt8));
    assert_eq!(f_bytes.params[1].rep, PhysicalRep::Int(IntRep::UInt8));
    assert_eq!(f_bytes.ret, PhysicalRep::Int(IntRep::Int32));
    assert!(matches!(
        f_bytes.body.tail.as_ref().unwrap().kind,
        ExprKind::IntBin {
            operand_rep: IntRep::Int32,
            mode: OverflowMode::ProvenInBounds,
            ..
        }
    ));

    let f_gen = core
        .functions
        .iter()
        .find(|f| f.name == "add_general")
        .unwrap();
    assert_eq!(f_gen.params[0].rep, PhysicalRep::Int(IntRep::Int64));
    assert_eq!(f_gen.ret, PhysicalRep::Int(IntRep::Int64));
    assert!(matches!(
        f_gen.body.tail.as_ref().unwrap().kind,
        ExprKind::IntBin {
            operand_rep: IntRep::Int64,
            mode: OverflowMode::Checked64,
            ..
        }
    ));
}

#[test]
fn z3_proves_push_increases_vec_len_and_match_propagates_nonzero() {
    let src = r#"
pub fn last_pushed(v: Vec<int>) -> int with {} { push(v, 99)[len(v)] }
pub fn safe_div(a: int, d: int) -> int with {} {
    match d {
        0 -> 0
        _ -> a / d
    }
}
fn main() {}
"#;
    let hir = load_and_lower(src, None).unwrap();
    let core = check_and_lower(&hir).unwrap();
    assert!(core.functions.iter().any(|f| f.name == "last_pushed"));
    assert!(core.functions.iter().any(|f| f.name == "safe_div"));
}

#[test]
fn monomorphization_preserves_unboxed_uint8_and_vec_uint8() {
    let src = r#"
type Byte = int[x -> 0 <= x && x <= 255]
fn id<T>(x: T) -> T { x }
fn main() {
    let b: Byte = 42
    let _x = id(b)
    let bs: Vec<Byte> = [1, 2, 255]
    let _ys = id(bs)
}
"#;
    let hir = load_and_lower(src, None).unwrap();
    let core = check_and_lower(&hir).unwrap();
    let id_fns: Vec<_> = core.functions.iter().filter(|f| f.name == "id").collect();
    assert_eq!(id_fns.len(), 2);
    assert!(
        id_fns
            .iter()
            .any(|f| f.params[0].rep == PhysicalRep::Int(IntRep::UInt8)
                && f.ret == PhysicalRep::Int(IntRep::UInt8))
    );
    assert!(id_fns.iter().any(|f| f.params[0].rep
        == PhysicalRep::Vec(Box::new(PhysicalRep::Int(IntRep::UInt8)))
        && f.ret == PhysicalRep::Vec(Box::new(PhysicalRep::Int(IntRep::UInt8)))));
}
