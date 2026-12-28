//! Surface AST ノード定義（Phase 3: `SyntaxContext`, `**`, `test`/`describe`/`it`, `syntax`/`macro`/`quote` 対応）。

use crate::lexer::{SyntaxContext, Token};
use hibana_span::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub uses: Vec<UseDecl>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UseDecl {
    /// `use foo::bar` の `["foo", "bar"]`。
    pub path: Vec<String>,
    /// `None`: モジュール修飾インポート（`bar::fn_name`）、`Some(All)`: `-> *`、`Some(Names)`: `-> { A, B }`。
    pub selection: Option<UseSelection>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UseSelection {
    All,
    Names(Vec<(String, Span)>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum GenericKind {
    /// `<T>` または `<T: Type>`（トレイト制約 `<T: Eq + Ord>` 付き）。
    Type { bounds: Vec<TraitBound> },
    /// `<R: Capability>`（要求の多相）。
    Capability,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenericParam {
    pub name: String,
    pub kind: GenericKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraitBound {
    pub module: Option<String>,
    pub trait_name: String,
    pub type_args: Vec<TypeExpr>,
    pub ctx: SyntaxContext,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    TypeAlias(TypeAliasDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Trait(TraitDecl),
    Capability(CapabilityDecl),
    Impl(ImplDecl),
    Fn(FnDecl),
    Extern(ExternBlockDecl),
    Test(TestDecl),
    Verify(VerifyDecl),
    Syntax(SyntaxDecl),
    Macro(MacroDecl),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExternBlockDecl {
    pub module_spec: String,
    pub fns: Vec<ExternFnDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExternFnDecl {
    pub is_pub: bool,
    pub name: String,
    pub params: Vec<(String, SyntaxContext, TypeExpr)>,
    pub ret: Option<TypeExpr>,
    pub effects: Option<Vec<WithReq>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyntaxDecl {
    pub name: String,
    pub pattern_tokens: Vec<Token>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroTarget {
    Expr,
    Stmt,
    Decl,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MacroDecl {
    pub name: String,
    pub pattern_tokens: Vec<Token>,
    pub target: MacroTarget,
    pub body_tokens: Vec<Token>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TestDecl {
    pub name: String,
    pub body: TestBody,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VerifyDecl {
    pub name: String,
    pub params: Vec<(String, SyntaxContext, TypeExpr)>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TestBody {
    Simple(Block),
    Suite {
        setup: Vec<Stmt>,
        entries: Vec<TestSuiteEntry>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum TestSuiteEntry {
    It {
        name: String,
        body: Block,
        span: Span,
    },
    Describe {
        name: String,
        setup: Vec<Stmt>,
        entries: Vec<TestSuiteEntry>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeAliasDecl {
    pub is_pub: bool,
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructDecl {
    pub is_pub: bool,
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub is_tuple: bool,
    pub fields: Vec<(String, TypeExpr)>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumDecl {
    pub is_pub: bool,
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<EnumVariantDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumVariantDecl {
    pub name: String,
    pub is_record: bool,
    pub fields: Vec<(String, TypeExpr)>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraitDecl {
    pub is_pub: bool,
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub super_traits: Vec<TraitBound>,
    pub methods: Vec<TraitMethodDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraitMethodDecl {
    pub name: String,
    pub params: Vec<(String, TypeExpr)>,
    pub ret: Option<TypeExpr>,
    pub effects: Option<Vec<WithReq>>,
    pub default_body: Option<Block>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CapabilityDecl {
    pub is_pub: bool,
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub ops: Vec<CapabilityOpDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CapabilityOpDecl {
    pub name: String,
    pub params: Vec<(String, TypeExpr)>,
    pub ret: Option<TypeExpr>,
    pub effects: Option<Vec<WithReq>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImplDecl {
    pub generics: Vec<GenericParam>,
    pub trait_module: Option<String>,
    pub trait_name: String,
    pub trait_args: Vec<TypeExpr>,
    pub trait_ctx: SyntaxContext,
    pub target_ty: TypeExpr,
    pub methods: Vec<ImplMethodDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImplMethodDecl {
    pub name: String,
    pub self_param: String,
    pub self_ctx: SyntaxContext,
    pub params: Vec<(String, SyntaxContext, TypeExpr)>,
    pub ret: Option<TypeExpr>,
    pub effects: Option<Vec<WithReq>>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WithReq {
    pub module: Option<String>,
    pub trait_name: String,
    pub type_args: Vec<TypeExpr>,
    pub ctx: SyntaxContext,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnDecl {
    pub is_pub: bool,
    /// `fn Option::unwrap(...)` の `"Option"` 等。通常の関数は `None`。
    pub owner_type: Option<String>,
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub params: Vec<(String, SyntaxContext, TypeExpr)>,
    pub ret: Option<TypeExpr>,
    /// `None`: `with` 節省略（非公開関数は推論）。`Some(vec![])`: `with {}`。
    pub effects: Option<Vec<WithReq>>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeExpr {
    pub kind: TypeExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeExprKind {
    Named {
        module: Option<String>,
        name: String,
        args: Vec<TypeExpr>,
        ctx: SyntaxContext,
    },
    Fn {
        params: Vec<TypeExpr>,
        ret: Box<TypeExpr>,
        effects: Vec<WithReq>,
    },
    Refine {
        base: Box<TypeExpr>,
        binder: String,
        binder_ctx: SyntaxContext,
        pred: Box<Expr>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pat {
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatKind {
    Wildcard,
    Int(i64),
    Bool(bool),
    Str(String),
    /// 単一の識別子（解決時に無引数バリアントなら構築子、それ以外は変数束縛になる）。
    Ident(String, SyntaxContext),
    /// 修飾パス（`Shape::Empty` や `dep::Private::PrivateValue`）。
    Path(Vec<String>, SyntaxContext),
    /// 関数形構築子パターン（`Some(p)`、`Shape::Circle(p1, p2)`、`dep::Shape::Node(x)`、`UserId(id)`）。
    TupleCtor {
        path: Vec<String>,
        ctx: SyntaxContext,
        args: Vec<Pat>,
    },
    /// 名前付きフィールド構造体パターン（`Point { x: 0, y }`、`dep::Point { value }`）。
    Struct {
        path: Vec<String>,
        ctx: SyntaxContext,
        fields: Vec<(String, Pat)>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pat: Pat,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Let {
        name: String,
        ctx: SyntaxContext,
        mutable: bool,
        ty: Option<TypeExpr>,
        init: Expr,
        span: Span,
    },
    /// `let Point { x, y } = p` または `let UserId(id) = u`
    LetPat {
        pat: Pat,
        init: Expr,
        span: Span,
    },
    Assign {
        name: String,
        ctx: SyntaxContext,
        value: Expr,
        span: Span,
    },
    While {
        cond: Expr,
        body: Block,
        span: Span,
    },
    /// `for x in start..end { ... }` または `for x in vec_expr { ... }`
    For {
        var: String,
        ctx: SyntaxContext,
        iter: ForIter,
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

#[derive(Debug, Clone, PartialEq)]
pub enum ForIter {
    Range { start: Box<Expr>, end: Box<Expr> },
    Collection(Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WithOpArm {
    pub op_name: String,
    pub params: Vec<(String, SyntaxContext, Option<TypeExpr>)>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WithProvision {
    pub module: Option<String>,
    pub cap_name: String,
    pub type_args: Vec<TypeExpr>,
    pub ctx: SyntaxContext,
    pub arms: Vec<WithOpArm>,
    pub span: Span,
}

/// `quote { ... }` 内の要素（マクロ本体専用）。
#[derive(Debug, Clone, PartialEq)]
pub enum QuoteItem {
    Tok(Token),
    Var {
        dollar: Token,
        path: Vec<String>,
        rest: Vec<Token>,
    },
    Splice {
        dollar: Token,
        expr: Box<Expr>,
    },
    Rep {
        inner: Vec<QuoteItem>,
        sep: Option<Token>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Unit,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Template(Vec<TemplatePart>),
    /// 単一識別子または `a::b::c` パス値参照。
    Path(Vec<String>, SyntaxContext),
    /// 型引数付き／パス呼び出し `f(args)`, `f<T>(args)`, `mod::f(args)`, `Shape::Circle(args)`, `refine<T>(x)`。
    PathCall {
        path: Vec<String>,
        ctx: SyntaxContext,
        type_args: Vec<TypeExpr>,
        args: Vec<Expr>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// `expr?` または `expr ? { pat -> mapped_err }` / `expr ? { -> mapped_err }`
    Propagate {
        expr: Box<Expr>,
        err_map: Option<PropagateMap>,
    },
    /// `try { body }`
    TryBlock(Block),
    Array(Vec<Expr>),
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    Field {
        base: Box<Expr>,
        field: String,
    },
    MethodCall {
        receiver: Box<Expr>,
        method: String,
        type_args: Vec<TypeExpr>,
        args: Vec<Expr>,
    },
    StructLit {
        path: Vec<String>,
        ctx: SyntaxContext,
        fields: Vec<(String, Expr)>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Lambda {
        params: Vec<(String, SyntaxContext, Option<TypeExpr>)>,
        ret: Option<TypeExpr>,
        body: Block,
    },
    If {
        cond: Box<Expr>,
        then_branch: Block,
        else_branch: Option<Box<Expr>>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    Block(Block),
    With {
        provisions: Vec<WithProvision>,
        body: Block,
    },
    Exit(Box<Expr>),
    /// `quote { ... }`（マクロ本体内でのみ有効。先頭 `///` 分岐 docstring 式を保持可能）。
    Quote {
        doc: Option<Box<Expr>>,
        items: Vec<QuoteItem>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PropagateMap {
    /// `None`: `{ -> mapped }`（`Option` 用）、`Some((name, ctx))`: `{ e -> mapped }`（`_` も許容）。
    pub binder: Option<(String, SyntaxContext)>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TemplatePart {
    Lit(String),
    Expr(Box<Expr>),
}
