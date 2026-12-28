//! HIR（High-level Intermediate Representation）：
//! マルチモジュール `use` 解決・`pub` 可視性検査・ジェネリック引数解決・糖衣除去済みの中間表現。

use hibana_span::{R, SourceFile, SourceId, Span};
pub use hibana_syntax::{BinaryOp, MacroDocDef, MacroExpansionTrace, UnaryOp};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

mod loader;
mod loader_expand;
mod lower;
mod sql;
mod stdlib;
mod stdlib_collections;
mod stdlib_crypto;
mod stdlib_http;
mod stdlib_json;
mod stdlib_sql;
mod stdlib_url;
pub mod vfs;

pub use sql::{SqlIdeToken, SqlIdeTokenKind, lex_sql_for_ide};
pub use vfs::{FileOverlays, normalize_path};

/// 単一の Surface AST を名前解決・脱糖して HIR へ変換する（インメモリ単一ファイル用、`use std` は自動利用可能）。
pub fn lower_program(surface: &hibana_syntax::Program) -> R<HirProgram> {
    loader::load_and_lower_ast(surface, None)
}

/// エントリファイル文字列と基準ディレクトリ（`use foo::bar` の解決基準）から全モジュールを読み込み、HIR へ変換する。
pub fn load_and_lower(entry_src: &str, base_dir: Option<&Path>) -> R<HirProgram> {
    loader::load_and_lower_str(entry_src, base_dir)
}

/// エントリファイルパスを指定して全モジュール（自動発見される `.spec.hb` コンパニオンを含む）を読み込み、HIR へ変換する。
pub fn load_and_lower_file(entry_path: &Path, entry_src: &str) -> R<HirProgram> {
    loader::load_and_lower_path(entry_path, entry_src)
}

/// 未保存バッファのオーバーレイ表を優先参照してエントリファイルから全モジュールを読み込み、HIR へ変換する。
pub fn load_and_lower_file_with_overlays(
    entry_path: &Path,
    entry_src: &str,
    overlays: &FileOverlays,
) -> R<HirProgram> {
    loader::load_and_lower_path_with_overlays(entry_path, entry_src, overlays)
}

/// コンパイラ内蔵ランタイムモジュール文字列を `is_builtin_lib = true` として HIR へ変換する。
pub fn load_and_lower_builtin_runtime(src: &str) -> R<HirProgram> {
    loader::load_and_lower_builtin_runtime_str(src)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModuleId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeAliasId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HirStructId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HirEnumId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TraitId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HirFnId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HirExternFnId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HirLocalId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeParamId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectParamId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HirVerifyId(pub u32);

/// 組み込みの `Console` ケイパビリティ ID（常に `TraitId(0)` に予約）。
pub const BUILTIN_CONSOLE_TRAIT: TraitId = TraitId(0);

/// 組み込みの色なし非同期ケイパビリティ `Async` ID（常に `TraitId(1)` に予約）。
pub const BUILTIN_ASYNC_TRAIT: TraitId = TraitId(1);

/// 組み込みの失敗送出ケイパビリティ `Fail<E>` ID（常に `TraitId(2)` に予約）。
pub const BUILTIN_FAIL_TRAIT: TraitId = TraitId(2);

/// 組み込みの `Stderr` ケイパビリティ ID（常に `TraitId(3)` に予約）。
pub const BUILTIN_STDERR_TRAIT: TraitId = TraitId(3);

/// エントリモジュール ID（常に `ModuleId(0)`）。
pub const ENTRY_MODULE: ModuleId = ModuleId(0);

#[derive(Debug, Clone, PartialEq)]
pub struct HirProgram {
    pub sources: Vec<SourceFile>,
    pub modules: Vec<HirModuleInfo>,
    pub type_aliases: Vec<HirTypeAlias>,
    pub structs: Vec<HirStruct>,
    pub enums: Vec<HirEnum>,
    pub traits: Vec<HirTrait>,
    pub impls: Vec<HirImpl>,
    pub extern_fns: Vec<HirExternFn>,
    pub functions: Vec<HirFn>,
    pub entry: Option<HirFnId>,
    /// エントリおよびモジュール内の `test` ケース一覧 `(表示ラベル, 定義モジュール, HirFnId)`。
    pub tests: Vec<(String, ModuleId, HirFnId)>,
    /// 形式検証 `verify` ブロック一覧。
    pub verifies: Vec<HirVerify>,
    /// 各モジュールで可視な関数（UFCS 自由関数解決用）: `(ModuleId, 関数名) -> Vec<HirFnId>`。
    pub visible_fns: Vec<(ModuleId, String, Vec<HirFnId>)>,
    /// `use` 宣言の解決結果 `(呼び出し元モジュール, use 宣言 Span, 参照先モジュール)`。
    pub use_links: Vec<(ModuleId, Span, ModuleId)>,
    /// 各ソースファイルの元テキスト（IDE の `///` 抽出・識別子スパン精密化用）。
    pub source_texts: HashMap<SourceId, String>,
    /// `syntax` / `macro` 宣言の IDE 用メタデータ一覧。
    pub macro_defs: Vec<MacroDocDef>,
    /// ユーザーコード上のマクロ呼び出し展開トレース一覧（`quote { /// ... }` 分岐 docstring 含む）。
    pub macro_traces: Vec<MacroExpansionTrace>,
    /// 組み込み標準ライブラリの `Option<T>`・`Result<T, E>`・`Pair<A, B>`・`Map`・`Set`・`JsonValue`。
    pub option_enum: HirEnumId,
    pub result_enum: HirEnumId,
    pub json_value_enum: Option<HirEnumId>,
    pub pair_struct: Option<HirStructId>,
    pub map_struct: Option<HirStructId>,
    pub set_struct: Option<HirStructId>,
    pub eq_trait: Option<TraitId>,
    pub ord_trait: Option<TraitId>,
    pub display_trait: Option<TraitId>,
    pub build_trait: Option<TraitId>,
    pub fs_trait: Option<TraitId>,
    pub env_trait: Option<TraitId>,
    pub http_trait: Option<TraitId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HirModuleInfo {
    pub id: ModuleId,
    pub source_id: SourceId,
    /// エントリモジュールは `""`、`std` は `"std"`、`support/math.hb` は `"math"`。
    pub display_prefix: String,
    /// `.spec.hb` 仕様専用モジュールかどうか。
    pub is_spec_only: bool,
    /// `.sql` モジュール由来かどうか。
    pub is_sql_module: bool,
    /// 組み込み標準ライブラリかどうか。
    pub is_builtin_lib: bool,
}

impl HirProgram {
    /// このプログラムのコンパイルに関与した全実ファイルパス一覧を返す。
    pub fn loaded_file_paths(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for sf in &self.sources {
            if let Some(p) = &sf.path
                && !out.contains(p)
            {
                out.push(p.clone());
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirTraitBound {
    pub trait_id: TraitId,
    pub type_args: Vec<HirType>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirTypeParam {
    pub id: TypeParamId,
    pub name: String,
    pub bounds: Vec<HirTraitBound>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HirEffectParam {
    pub id: EffectParamId,
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirTypeAlias {
    pub id: TypeAliasId,
    pub module: ModuleId,
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<HirTypeParam>,
    pub ty: HirType,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirStruct {
    pub id: HirStructId,
    pub module: ModuleId,
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<HirTypeParam>,
    pub is_tuple: bool,
    pub fields: Vec<(String, HirType)>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirEnum {
    pub id: HirEnumId,
    pub module: ModuleId,
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<HirTypeParam>,
    pub variants: Vec<HirVariant>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirVariant {
    pub name: String,
    pub is_record: bool,
    pub fields: Vec<(String, HirType)>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirTrait {
    pub id: TraitId,
    pub module: ModuleId,
    pub is_pub: bool,
    pub is_capability: bool,
    pub name: String,
    pub type_params: Vec<HirTypeParam>,
    pub super_traits: Vec<HirTraitBound>,
    pub methods: Vec<HirTraitMethod>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirTraitMethod {
    pub name: String,
    pub self_local: Option<HirLocalId>,
    pub params: Vec<(HirLocalId, String, HirType)>,
    pub ret: HirType,
    pub effects: Option<Vec<HirWithReq>>,
    pub default_body: Option<HirBlock>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirImpl {
    pub module: ModuleId,
    pub type_params: Vec<HirTypeParam>,
    pub trait_id: TraitId,
    pub trait_args: Vec<HirType>,
    pub target_ty: HirType,
    pub methods: Vec<HirImplMethod>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirImplMethod {
    pub name: String,
    pub self_local: HirLocalId,
    pub self_name: String,
    pub params: Vec<HirParam>,
    pub ret: HirType,
    pub effects: Option<Vec<HirWithReq>>,
    pub body: HirBlock,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirEffectItem {
    Trait {
        trait_id: TraitId,
        type_args: Vec<HirType>,
    },
    Param(EffectParamId),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirWithReq {
    pub item: HirEffectItem,
    pub alias: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirParam {
    pub id: HirLocalId,
    pub name: String,
    pub ty: HirType,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AssocOwner {
    Int,
    Float,
    Bool,
    Str,
    Vec,
    Ref,
    Struct(HirStructId),
    Enum(HirEnumId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HirExternFn {
    pub id: HirExternFnId,
    pub js_module: String,
    pub js_name: String,
    pub is_async: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirFn {
    pub id: HirFnId,
    pub module: ModuleId,
    pub is_pub: bool,
    /// `.spec.hb` 内定義の仕様補助関数かどうか（証明後は Core IR に残さない）。
    pub is_spec_only: bool,
    pub owner: Option<AssocOwner>,
    pub name: String,
    pub type_params: Vec<HirTypeParam>,
    pub effect_params: Vec<HirEffectParam>,
    pub params: Vec<HirParam>,
    pub ret: HirType,
    pub effects: Option<Vec<HirWithReq>>,
    pub body: HirBlock,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirVerify {
    pub id: HirVerifyId,
    pub module: ModuleId,
    pub name: String,
    pub params: Vec<HirParam>,
    pub body: HirBlock,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirType {
    pub kind: HirTypeKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirTypeKind {
    Unit,
    Int,
    Float,
    Bool,
    Str,
    Never,
    SelfTy,
    Param(TypeParamId),
    Vec(Box<HirType>),
    Ref(Box<HirType>),
    Struct(HirStructId, Vec<HirType>),
    Enum(HirEnumId, Vec<HirType>),
    Alias(TypeAliasId, Vec<HirType>),
    Fn {
        params: Vec<HirType>,
        ret: Box<HirType>,
        effects: Vec<HirWithReq>,
    },
    Refine {
        base: Box<HirType>,
        binder: HirLocalId,
        binder_name: String,
        pred: Box<HirExpr>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirPat {
    pub kind: HirPatKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirPatKind {
    Wildcard,
    Bind(HirLocalId, String),
    Int(i64),
    Bool(bool),
    Str(String),
    /// 構造体パターン（フィールドは宣言順に整列済み、省略フィールドは `Wildcard`）。
    Struct {
        struct_id: HirStructId,
        fields: Vec<HirPat>,
    },
    /// 列挙型バリアントパターン。
    Variant {
        enum_id: HirEnumId,
        variant_index: usize,
        fields: Vec<HirPat>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirMatchArm {
    pub pat: HirPat,
    pub body: HirExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirBlock {
    pub stmts: Vec<HirStmt>,
    pub tail: Option<Box<HirExpr>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirStmt {
    Let {
        id: HirLocalId,
        name: String,
        mutable: bool,
        ty: Option<HirType>,
        init: HirExpr,
        span: Span,
    },
    LetPat {
        pat: HirPat,
        init: HirExpr,
        span: Span,
    },
    Assign {
        target: HirLocalId,
        name: String,
        value: HirExpr,
        span: Span,
    },
    While {
        cond: HirExpr,
        body: HirBlock,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    Return {
        value: Option<HirExpr>,
        span: Span,
    },
    Expr(HirExpr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HirBitOp {
    And,
    Or,
    Xor,
    Shl,
    ShrU,
    Sar,
    WrappingAdd,
    WrappingSub,
    WrappingMul,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HirNativeSysOp {
    BufU64New,
    BufU64Get,
    BufU64Set,
    BufU8New,
    BufU8Get,
    BufU8Set,
    BufU8ToVec,
    VecU8At,
    VecU8Slice,
    VecU8Concat,
    LinuxGetRandom,
    LinuxUnixTime,
    LinuxReadFile,
    LinuxEnvVar,
    LinuxUdpQuery,
    LinuxTcpConnect,
    LinuxTcpWrite,
    LinuxTcpRead,
    LinuxTcpClose,
    WinHttpRaw,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BuiltinCall {
    Len,
    Push,
    SetAt,
    Panic,
    VerifyAssume,
    VerifyAssert,
    ToString,
    /// `refine<TargetTy>(value) -> Result<TargetTy, String>`
    Refine(Box<HirType>),
    /// `__json_to_value<T>(value) -> std::json::JsonValue`
    JsonToValue(Box<HirType>),
    /// `__json_from_value<T>(jv) -> Result<T, String>`
    JsonFromValue(Box<HirType>),
    /// `__json_schema<T>() -> std::json::JsonValue`
    JsonSchema(Box<HirType>),
    StrSplit,
    StrSlice,
    StrStartsWith,
    StrEndsWith,
    StrContains,
    StrIndexOf,
    StrChars,
    StrCode,
    StrCharFromCode,
    StrParseInt,
    StrParseFloat,
    StrToUtf8Bytes,
    StrFromUtf8Bytes,
    IntToFloat,
    IntBitBin(HirBitOp),
    IntBitNot,
    IntU8Mask,
    NativeSys(HirNativeSysOp),
    FloatAbs,
    FloatSqrt,
    FloatFloor,
    FloatCeil,
    FloatRound,
    RefNew,
    RefRead,
    RefWrite,
    AsyncSleep,
    AsyncYield,
    ParallelAll,
    ParallelJoin,
    Extern(HirExternFnId),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirWithOpArm {
    pub op_name: String,
    pub params: Vec<HirLambdaParam>,
    pub body: HirBlock,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirWithProvision {
    pub trait_id: TraitId,
    pub type_args: Vec<HirType>,
    pub arms: Vec<HirWithOpArm>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirPropagateMap {
    /// `None`: `{ -> mapped }`（`Option` 用）、`Some((id, name))`: `{ e -> mapped }`。
    pub binder: Option<(HirLocalId, String)>,
    pub body: HirBlock,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirLambdaParam {
    pub id: HirLocalId,
    pub name: String,
    pub ty: Option<HirType>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HirExpr {
    pub kind: HirExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HirExprKind {
    Unit,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Local(HirLocalId),
    FnRef(HirFnId),
    Unary {
        op: UnaryOp,
        expr: Box<HirExpr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<HirExpr>,
        rhs: Box<HirExpr>,
    },
    /// `expr?` または `expr ? { e -> mapped }` / `expr ? { -> mapped }`
    Propagate {
        expr: Box<HirExpr>,
        err_map: Option<HirPropagateMap>,
    },
    /// `try { body }`
    TryBlock(HirBlock),
    Array(Vec<HirExpr>),
    Index {
        base: Box<HirExpr>,
        index: Box<HirExpr>,
    },
    Field {
        base: Box<HirExpr>,
        field: String,
    },
    MethodCall {
        from_mod: ModuleId,
        receiver: Box<HirExpr>,
        method: String,
        type_args: Vec<HirType>,
        args: Vec<HirExpr>,
    },
    StructLit {
        struct_id: HirStructId,
        type_args: Vec<HirType>,
        fields: Vec<(String, HirExpr)>,
    },
    EnumLit {
        enum_id: HirEnumId,
        variant_index: usize,
        type_args: Vec<HirType>,
        fields: Vec<HirExpr>,
    },
    CallFn {
        callee: HirFnId,
        type_args: Vec<HirType>,
        args: Vec<HirExpr>,
    },
    CallBuiltin {
        builtin: BuiltinCall,
        args: Vec<HirExpr>,
    },
    CallEffect {
        trait_id: TraitId,
        type_args: Vec<HirType>,
        alias: Option<String>,
        method: String,
        args: Vec<HirExpr>,
    },
    CallIndirect {
        callee: Box<HirExpr>,
        args: Vec<HirExpr>,
    },
    Lambda {
        params: Vec<HirLambdaParam>,
        ret: Option<HirType>,
        body: HirBlock,
    },
    If {
        cond: Box<HirExpr>,
        then_branch: HirBlock,
        else_branch: Option<Box<HirExpr>>,
    },
    Match {
        scrutinee: Box<HirExpr>,
        arms: Vec<HirMatchArm>,
    },
    Block(HirBlock),
    With {
        provisions: Vec<HirWithProvision>,
        body: HirBlock,
    },
    Exit(Box<HirExpr>),
}
