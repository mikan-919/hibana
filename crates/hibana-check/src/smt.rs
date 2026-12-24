//! 細分化型・区間証明器（純 Rust `solver` モジュールの公開ファサード）。
//!
//! 外部 C++ `libz3` FFI を一切使わず、純 Rust の無限精度整数・有理数ソルバをそのまま再公開する。

pub use crate::solver::{Prover, SymTerm, SymVar, fast_interval};
