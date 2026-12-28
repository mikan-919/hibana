//! Typed Core IR — hibana v0.4 の唯一の意味論の正本。
//!
//! - すべてのジェネリック型・関数は `hibana-check` で具体物理表現（`PhysicalRep`）ごとに単相化済み。
//! - すべてのバックエンド（Eval / JS / WASM / Native）はこの中間表現だけを入力に取り、
//!   Surface AST・HIR・型検査器の内部状態を参照しない。

use hibana_span::Span;

pub mod merge;
pub mod opt;
mod opt_cand;
mod opt_util;
mod opt_walk;
pub mod validate;

/// 関数識別子（単相化後の一意 ID）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FnId(pub u32);

/// 局所変数識別子（関数内で一意）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LocalId(pub u32);

/// 単相化済み構造体識別子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StructId(pub u32);

/// 単相化済み列挙型（直和型）識別子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EnumId(pub u32);

/// `with` ハンドラスコープ識別子（`exit` の飛び先）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HandlerId(pub u32);

/// 外部ホスト関数識別子（`extern '<module>' { fn ... }`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExternFnId(pub u32);

/// `with` 要求操作識別子（例: `"Console::println"`, `"Logger::log"`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EffectOpId(pub String);

impl EffectOpId {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }
}

/// 標準出力ケイパビリティ `Console::println` の操作名。
pub const CONSOLE_PRINTLN_OP: &str = "Console::println";

/// 標準エラー出力ケイパビリティ `Stderr::eprintln` の操作名。
pub const STDERR_EPRINTLN_OP: &str = "Stderr::eprintln";

/// 標準 HTTP/HTTPS クライアントケイパビリティ `Http::send` の操作名。
pub const HTTP_SEND_OP: &str = "Http::send";

/// 整数の物理表現幅。Z3 区間証明の結果から確定する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum IntRep {
    /// `0 <= x <= 255`。JS: `Number`（配列は `Uint8Array`）、Native/WASM: 1 byte 即値。
    UInt8,
    /// `-2_147_483_648 <= x <= 2_147_483_647`。JS: `Number`（配列は `Int32Array`）、Native/WASM: `i32`。
    Int32,
    /// `-(2^53 - 1) <= x <= 2^53 - 1` (`SafeInt`)。JS: `Number`、Native/WASM: `i64`。
    Int53,
    /// 一般の `int`（64bit 符号付き整数）。JS: `BigInt`、Native/WASM: `i64`。
    Int64,
}

impl IntRep {
    /// JS で `BigInt` として表現するか。`UInt8` / `Int32` / `Int53` は `Number` にアンボクシングする。
    pub fn is_js_bigint(self) -> bool {
        matches!(self, Self::Int64)
    }

    /// 閉区間 `[lo, hi]` から最小の物理表現を選ぶ。
    pub fn from_bounds(lo: i64, hi: i64) -> Self {
        pub const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
        pub const MIN_SAFE_INT: i64 = -9_007_199_254_740_991;
        if 0 <= lo && hi <= 255 {
            Self::UInt8
        } else if i64::from(i32::MIN) <= lo && hi <= i64::from(i32::MAX) {
            Self::Int32
        } else if MIN_SAFE_INT <= lo && hi <= MAX_SAFE_INT {
            Self::Int53
        } else {
            Self::Int64
        }
    }

    /// 値がこの物理表現の範囲に収まるか。
    pub fn contains(self, v: i64) -> bool {
        match self {
            Self::UInt8 => (0..=255).contains(&v),
            Self::Int32 => (i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(&v),
            Self::Int53 => (-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&v),
            Self::Int64 => true,
        }
    }
}

/// Core IR の全式・変数・配列が持つ確定済みの物理表現型。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PhysicalRep {
    Unit,
    Bool,
    Int(IntRep),
    Float64,
    Str,
    /// 配列。要素が `Int(UInt8)` なら JS では `Uint8Array`、`Int(Int32)` なら `Int32Array`。
    Vec(Box<PhysicalRep>),
    /// 書き換え可能な参照セル `Ref<T>`（同一性比較）。
    Ref(Box<PhysicalRep>),
    Struct(StructId),
    Enum(EnumId),
    Fn {
        params: Vec<PhysicalRep>,
        ret: Box<PhysicalRep>,
        /// 効果文脈を受け取るか。
        takes_ctx: bool,
    },
    /// 制御が戻らない式（`return`, `break`, `continue`, `exit`, `panic`）。
    Never,
}

impl PhysicalRep {
    /// 整数表現を取り出す。
    pub fn as_int(&self) -> Option<IntRep> {
        match self {
            Self::Int(r) => Some(*r),
            _ => None,
        }
    }
}

/// 整数算術演算のオーバーフロー検査モード。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverflowMode {
    /// Z3 または区間解析により結果が対象 `IntRep`（最大でも `i64`）の範囲内と静的に証明済み。
    ProvenInBounds,
    /// 静的に範囲内と証明されていない演算。64bit 符号付き整数を超えた場合は実行時エラー「オーバーフロー」で停止する。
    Checked64,
}

/// 整数二項演算子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

/// 64bit ビット演算およびオーバーフロートラップなし循環算術演算子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntBitOp {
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

/// ネイティブ内蔵 HTTP/TLS ランタイム専用の低水準バッファ・OS システムコール操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeSysOp {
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

/// 浮動小数点二項演算子（IEEE 754 `f64`、非有限結果は実行時エラー）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

/// 比較演算子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// 単相化済み構造体の定義情報（表示とフィールド名対応）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructDef {
    pub id: StructId,
    /// 表示名（別モジュールで定義された型は `"mod::Name"`、エントリモジュールは `"Name"`）。
    pub name: String,
    /// タプル構造体（`struct UserId(int)`）なら `true`。
    pub is_tuple: bool,
    pub fields: Vec<(String, PhysicalRep)>,
}

/// 単相化済み列挙型（直和型）のバリアント定義。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumVariantDef {
    /// 表示用の構築子名（別モジュールなら `"std::Ok"` や `"dep::Chosen"`、エントリモジュールなら `"Circle"`）。
    pub name: String,
    pub fields: Vec<PhysicalRep>,
}

/// 単相化済み列挙型の定義情報。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDef {
    pub id: EnumId,
    pub name: String,
    pub variants: Vec<EnumVariantDef>,
}

/// 関数の引数定義。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub id: LocalId,
    pub name: String,
    pub rep: PhysicalRep,
}

/// 外部ホスト関数定義（JavaScript モジュール関数またはホスト登録ハンドラ）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternFnDef {
    pub id: ExternFnId,
    /// インポート先モジュール指定子（空文字列 `""` は `globalThis` を参照）。
    pub module: String,
    /// エクスポート関数名。
    pub name: String,
    pub params: Vec<PhysicalRep>,
    pub ret: PhysicalRep,
    /// `Async` または非同期効果を取りうる（JS で `Promise` を返し `await` する）か。
    pub is_async: bool,
}

/// Core IR のトップレベル関数（ジェネリック関数・impl メソッドとも単相化済み）。
#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub id: FnId,
    pub name: String,
    pub params: Vec<Param>,
    pub ret: PhysicalRep,
    /// `with` 要求を受け取る関数なら `true`。
    pub takes_ctx: bool,
    pub body: Block,
    pub span: Span,
}

/// Core IR プログラム全体。
#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub structs: Vec<StructDef>,
    pub enums: Vec<EnumDef>,
    pub externs: Vec<ExternFnDef>,
    pub functions: Vec<Function>,
    pub entry: Option<FnId>,
    /// `hibana test` で実行するエントリモジュール内のテスト関数一覧 `(表示名, FnId)`。
    pub tests: Vec<(String, FnId)>,
    /// `main` が標準ハンドラ `Console` を提供されて起動するか。
    pub entry_provides_console: bool,
    /// ネイティブターゲット向けの基底 `Http::send` 実装関数（リンク済みの場合）。
    pub native_http_handler: Option<FnId>,
}

impl Program {
    pub fn func(&self, id: FnId) -> Option<&Function> {
        self.functions.iter().find(|f| f.id == id)
    }

    pub fn extern_fn(&self, id: ExternFnId) -> Option<&ExternFnDef> {
        self.externs.iter().find(|e| e.id == id)
    }

    pub fn struct_def(&self, id: StructId) -> Option<&StructDef> {
        self.structs.iter().find(|s| s.id == id)
    }

    pub fn enum_def(&self, id: EnumId) -> Option<&EnumDef> {
        self.enums.iter().find(|e| e.id == id)
    }
}

/// 複文ブロック。
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub rep: PhysicalRep,
}

/// 文。
#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Let {
        id: LocalId,
        name: String,
        mutable: bool,
        rep: PhysicalRep,
        init: Expr,
        span: Span,
    },
    Assign {
        target: LocalId,
        value: Expr,
        span: Span,
    },
    While {
        cond: Expr,
        body: Block,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    Expr(Expr),
}

/// `with` ハンドラ節の 1 操作提供アーム。
#[derive(Debug, Clone, PartialEq)]
pub struct HandlerArm {
    pub op: EffectOpId,
    pub captures: Vec<(LocalId, String, PhysicalRep, Expr)>,
    pub params: Vec<Param>,
    pub ret: PhysicalRep,
    pub body: Block,
    pub span: Span,
}

/// `SwitchTag`（単相化済み `Enum` のタグ分岐）の 1 アーム。
#[derive(Debug, Clone, PartialEq)]
pub struct TagArm {
    pub variant_index: usize,
    /// バリアントの各フィールドを束縛する局所変数（不要なフィールドは `_` 用の `LocalId` または `Option<LocalId>`）。
    pub bindings: Vec<(Option<LocalId>, PhysicalRep)>,
    pub body: Block,
}

/// リテラル値。
#[derive(Debug, Clone, PartialEq)]
pub enum Lit {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

/// 型・物理表現・位置付きの式。
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub rep: PhysicalRep,
    pub span: Span,
}

impl Expr {
    pub fn new(kind: ExprKind, rep: PhysicalRep, span: Span) -> Self {
        Self { kind, rep, span }
    }
}

/// Core IR 式の本体。
#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    /// 定数リテラル。
    Lit(Lit),
    /// 局所変数参照。
    Local(LocalId),
    /// 整数表現間の変換。
    IntCast {
        expr: Box<Expr>,
        from: IntRep,
        to: IntRep,
        mode: OverflowMode,
    },
    /// 整数単項マイナス。
    IntNeg { expr: Box<Expr>, mode: OverflowMode },
    /// 浮動小数点単項マイナス。
    FloatNeg(Box<Expr>),
    /// 論理否定 `!x`。
    Not(Box<Expr>),
    /// 整数二項算術演算。
    IntBin {
        op: IntBinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        operand_rep: IntRep,
        mode: OverflowMode,
    },
    /// 64bit ビット演算・循環整数二項演算。
    IntBitBin {
        op: IntBitOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// 64bit ビット反転 `!x`。
    IntBitNot(Box<Expr>),
    /// 下位 8bit マスク `x & 0xFF -> UInt8`。
    IntU8Mask(Box<Expr>),
    /// ネイティブ内蔵ランタイム専用の低水準操作。
    NativeSys {
        op: NativeSysOp,
        args: Vec<Expr>,
        aux_enum_id: Option<EnumId>,
    },
    /// 浮動小数点二項算術演算。
    FloatBin {
        op: FloatBinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// 整数べき乗 `lhs ** rhs`（負の指数または 64bit 超過で実行時エラー）。
    IntPow {
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        operand_rep: IntRep,
        mode: OverflowMode,
    },
    /// 浮動小数点べき乗 `lhs ** rhs`（非有限結果は実行時エラー）。
    FloatPow { lhs: Box<Expr>, rhs: Box<Expr> },
    /// 整数比較。
    IntCmp {
        op: CmpOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        operand_rep: IntRep,
    },
    /// 浮動小数点比較。
    FloatCmp {
        op: CmpOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// 真偽値の等値比較。
    BoolEq {
        eq: bool,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// 文字列の比較。
    StrCmp {
        op: CmpOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// 構造的等値比較（プリミティブ・`Vec`・`Struct`・`Enum` の深い値比較）。
    DeepEq {
        eq: bool,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// 短絡論理積 `lhs && rhs`。
    And(Box<Expr>, Box<Expr>),
    /// 短絡論理和 `lhs || rhs`。
    Or(Box<Expr>, Box<Expr>),
    /// 文字列連結 `lhs + rhs`。
    StrConcat(Box<Expr>, Box<Expr>),
    /// 値の文字列化。
    ToString(Box<Expr>),
    /// 文字列分割 `split(s, sep) -> Vec<String>`。
    StrSplit { s: Box<Expr>, sep: Box<Expr> },
    /// 文字列部分切り出し `slice(s, start, end) -> String`（文字単位、範囲外は実行時エラー）。
    StrSlice {
        s: Box<Expr>,
        start: Box<Expr>,
        end: Box<Expr>,
    },
    /// 文字列接頭辞判定 `starts_with(s, prefix) -> bool`。
    StrStartsWith { s: Box<Expr>, prefix: Box<Expr> },
    /// 文字列接尾辞判定 `ends_with(s, suffix) -> bool`。
    StrEndsWith { s: Box<Expr>, suffix: Box<Expr> },
    /// 部分文字列包含判定 `str_contains(s, needle) -> bool`。
    StrContains { s: Box<Expr>, needle: Box<Expr> },
    /// 部分文字列の文字位置検索 `index_of(s, needle) -> Option<int>`。
    StrIndexOf {
        s: Box<Expr>,
        needle: Box<Expr>,
        option_enum_id: EnumId,
    },
    /// 1 文字ずつの配列化 `chars(s) -> Vec<String>`。
    StrChars(Box<Expr>),
    /// 先頭文字の Unicode スカラ値 `code(s) -> int`（空文字列なら `-1`）。
    StrCode(Box<Expr>),
    /// Unicode スカラ値からの 1 文字生成 `char_from_code(cp) -> Result<String, String>`。
    StrCharFromCode {
        code: Box<Expr>,
        result_enum_id: EnumId,
    },
    /// 厳密 10 進整数解析 `parse_int(s) -> Result<int, String>`。
    StrParseInt {
        s: Box<Expr>,
        result_enum_id: EnumId,
    },
    /// 厳密倍精度浮動小数点解析 `parse_float(s) -> Result<float, String>`。
    StrParseFloat {
        s: Box<Expr>,
        result_enum_id: EnumId,
    },
    /// UTF-8 バイト列への変換 `to_utf8_bytes(s) -> Vec<int[b -> 0 <= b && b <= 255]>`。
    StrToUtf8Bytes(Box<Expr>),
    /// 厳密 UTF-8 検証付き文字列復元 `from_utf8_bytes(bytes) -> Result<String, String>`。
    StrFromUtf8Bytes {
        bytes: Box<Expr>,
        result_enum_id: EnumId,
    },
    /// 整数から倍精度浮動小数点数への変換 `to_float(n) -> float`。
    IntToFloat(Box<Expr>),
    /// 浮動小数点絶対値 `abs_float(x) -> float`（`-0.0` は `+0.0` に正規化）。
    FloatAbs(Box<Expr>),
    /// 浮動小数点平方根 `sqrt(x) -> float`（負の引数は実行時エラー）。
    FloatSqrt(Box<Expr>),
    /// 浮動小数点切り下げ `floor(x) -> int`（`i64` 範囲外は実行時エラー）。
    FloatFloor(Box<Expr>),
    /// 浮動小数点切り上げ `ceil(x) -> int`（`i64` 範囲外は実行時エラー）。
    FloatCeil(Box<Expr>),
    /// 浮動小数点四捨五入（half-away-from-zero）`round(x) -> int`（`i64` 範囲外は実行時エラー）。
    FloatRound(Box<Expr>),
    /// 可変参照セル生成 `new_ref(init)` / `ref(init)`。
    RefNew(Box<Expr>),
    /// 可変参照セル読み取り `read(cell)`。
    RefGet(Box<Expr>),
    /// 可変参照セル書き込み `write(cell, value)`。
    RefSet { cell: Box<Expr>, value: Box<Expr> },
    /// 配列リテラル `[e0, e1, ...]`。
    VecLit {
        elem_rep: PhysicalRep,
        elems: Vec<Expr>,
    },
    /// 配列の長さ `len(v)`。
    VecLen(Box<Expr>),
    /// 文字列の文字数 `len(s)`。
    StrLen(Box<Expr>),
    /// 配列添字参照 `vec[index]`（`proven_in_bounds` が `true` の場合は LIA 証明済みで実行時境界検査を省略可能）。
    VecGet {
        vec: Box<Expr>,
        index: Box<Expr>,
        proven_in_bounds: bool,
    },
    /// 配列末尾追加 `push(vec, elem)`。
    VecPush { vec: Box<Expr>, elem: Box<Expr> },
    /// 配列要素更新 `set_at(vec, index, elem)`（`proven_in_bounds` が `true` の場合は LIA 証明済み）。
    VecSet {
        vec: Box<Expr>,
        index: Box<Expr>,
        elem: Box<Expr>,
        proven_in_bounds: bool,
    },
    /// 構造体構築（フィールドは宣言順）。
    StructLit {
        struct_id: StructId,
        fields: Vec<Expr>,
    },
    /// 構造体フィールド参照。
    FieldGet {
        base: Box<Expr>,
        struct_id: StructId,
        field_index: usize,
    },
    /// 列挙型（直和型）バリアント構築。
    EnumLit {
        enum_id: EnumId,
        variant_index: usize,
        fields: Vec<Expr>,
    },
    /// 列挙型のタグによる網羅分岐（または `default` フォールバック付き分岐）。
    SwitchTag {
        scrutinee: Box<Expr>,
        enum_id: EnumId,
        arms: Vec<TagArm>,
        default: Option<Block>,
    },
    /// 条件分岐式。
    If {
        cond: Box<Expr>,
        then_branch: Block,
        else_branch: Option<Block>,
    },
    /// ブロック式。
    Block(Block),
    /// トップレベル関数の直接呼び出し。
    CallDirect { callee: FnId, args: Vec<Expr> },
    /// 外部ホスト関数の呼び出し（`extern '<module>'`）。
    CallExtern {
        extern_id: ExternFnId,
        args: Vec<Expr>,
    },
    /// 非同期タイマー待機 `sleep_ms(ms)`（JS: `setTimeout` Promise、Eval: 非負検査＋決定論完了）。
    AsyncSleep(Box<Expr>),
    /// マイクロタスク譲歩 `yield_now()`（JS: `await Promise.resolve()`、Eval: 決定論完了）。
    AsyncYield,
    /// 色なし並行合流 `all(jobs: Vec<() -> T with R>) -> Vec<T>`（JS: `Promise.all`、Eval: 決定論順評価）。
    ParallelAll {
        jobs: Box<Expr>,
        elem_rep: PhysicalRep,
    },
    /// 異種 2 タスク並行合流 `join(left, right)`（JS: `Promise.all([left, right])`、Eval: 決定論順評価）。
    ParallelJoin {
        left: Box<Expr>,
        right: Box<Expr>,
        combine: Box<Expr>,
    },
    /// クロージャ生成。
    Closure {
        captures: Vec<(LocalId, String, PhysicalRep, Expr)>,
        params: Vec<Param>,
        ret: PhysicalRep,
        takes_ctx: bool,
        body: Block,
    },
    /// 関数値の間接呼び出し。
    CallIndirect { callee: Box<Expr>, args: Vec<Expr> },
    /// `with` 要求操作の呼び出し。
    Perform { op: EffectOpId, args: Vec<Expr> },
    /// `with` ハンドラ提供スコープ。
    Handle {
        handler_id: HandlerId,
        arms: Vec<HandlerArm>,
        body: Block,
    },
    /// ハンドラアームから対応する `Handle` スコープを即座に脱出する。
    Exit {
        handler_id: HandlerId,
        value: Box<Expr>,
    },
    /// 明示的な実行時エラー停止 `panic(msg)`。
    Panic(Box<Expr>),
}
