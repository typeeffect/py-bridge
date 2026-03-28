//! Untyped IR (UIR) — the shared representation produced by both parsers.
//!
//! dx parser (Python superset) and Leibniz parser (research syntax) both emit UIR.
//! The type checker consumes UIR and produces TIR (Typed IR).

use crate::Span;

/// A complete source file.
#[derive(Debug, Clone)]
pub struct Module {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

// ── Statements ──

#[derive(Debug, Clone)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum StmtKind {
    /// `x: int = 5` or `x = 5` (assignment / binding)
    Assign {
        target: Pattern,
        type_annot: Option<TypeAnnot>,
        value: Expr,
    },

    /// `x = expr` (reassignment to existing variable)
    Reassign {
        target: Expr,
        value: Expr,
    },

    /// `obj.attr: T = expr` or other annotated assignment to an expression target
    AnnReassign {
        target: Expr,
        type_annot: TypeAnnot,
        value: Expr,
    },

    /// Function definition
    FunDef(FunDef),

    /// Class definition (Python class or Leibniz type)
    ClassDef(ClassDef),

    /// `@effect` class — effect declaration
    EffectDef(EffectDef),

    /// `class Show(a): def show(x: a) -> str: ...` — type class declaration
    TypeClassDef(TypeClassDef),

    /// `instance Show(int): def show(x): return str(x)` — type class instance
    InstanceDef(InstanceDef),

    /// `return expr`
    Return(Option<Expr>),

    /// Expression statement
    Expr(Expr),

    /// `for x in iterable: body` / `async for x in iterable: body`
    For {
        target: Pattern,
        iter: Expr,
        body: Vec<Stmt>,
        else_body: Option<Vec<Stmt>>,
        is_async: bool,
    },

    /// `while cond: body`
    While {
        cond: Expr,
        body: Vec<Stmt>,
        else_body: Option<Vec<Stmt>>,
    },

    /// `if cond: body [elif ...] [else ...]`
    If {
        branches: Vec<(Expr, Vec<Stmt>)>,
        else_body: Option<Vec<Stmt>>,
    },

    /// `with handler(): body` (single-shot) or `with multi handler(): body` (multi-shot CPS)
    With {
        context: Expr,
        name: Option<Pattern>,
        body: Vec<Stmt>,
        /// When true, emit CPS continuations instead of generator-based handler.
        multi: bool,
        /// `async with`
        is_async: bool,
    },

    /// `import module` / `from module import names`
    Import(Import),

    /// `pass`
    Pass,

    /// `break`
    Break,

    /// `continue`
    Continue,

    /// `@decorator` applied to next statement
    Decorated {
        decorators: Vec<Expr>,
        inner: Box<Stmt>,
    },

    /// `rewrite func_name(params) for target: body`
    Rewrite(RewriteDef),

    /// `comptime if EXPR: body [elif EXPR: body] [else: body]`
    /// Compile-time conditional — only the matching branch is emitted.
    ComptimeIf {
        branches: Vec<(Expr, Vec<Stmt>)>,
        else_body: Option<Vec<Stmt>>,
    },

    /// `match subject: case pattern [if guard]: body ...`
    Match {
        subject: Expr,
        arms: Vec<MatchArm>,
    },

    /// `try: body except ...: body [else: body] [finally: body]`
    Try {
        try_body: Vec<Stmt>,
        except_handlers: Vec<ExceptHandler>,
        else_body: Option<Vec<Stmt>>,
        finally_body: Option<Vec<Stmt>>,
    },

    /// `raise expr` or `raise expr from cause` or bare `raise`
    Raise {
        exception: Option<Expr>,
        cause: Option<Expr>,
    },

    /// `global x, y`
    Global(Vec<String>),

    /// `nonlocal x, y`
    Nonlocal(Vec<String>),

    /// `del x` / `del x, y`
    Delete(Vec<Expr>),

    /// `assert expr [, msg]`
    Assert {
        test: Expr,
        msg: Option<Expr>,
    },
}

/// A single `except [Type [as name]]: body` handler.
#[derive(Debug, Clone)]
pub struct ExceptHandler {
    pub exception_type: Option<Expr>,
    pub name: Option<String>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

/// A single `case pattern [if guard]: body` arm in a match statement.
#[derive(Debug, Clone)]
pub struct MatchArm {
    pub pattern: Expr,
    pub guard: Option<Expr>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

// ── Expressions ──

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    // Literals
    Int(i64),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    Bool(bool),
    None,
    Ellipsis,

    /// Variable reference
    Ident(String),

    /// `obj.field` or `obj'field` (Leibniz)
    Member {
        obj: Box<Expr>,
        field: String,
    },

    /// Binary operator: `+`, `-`, `*`, `/`, `@`, `**`, `==`, `!=`, `<`, `>`, etc.
    BinOp {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },

    /// Unary operator: `-x`, `not x`
    UnaryOp {
        op: UnaryOp,
        operand: Box<Expr>,
    },

    /// Function call: `f(a, b, c)`
    Call {
        func: Box<Expr>,
        args: Vec<Expr>,
        kwargs: Vec<(String, Expr)>,
    },

    /// `obj[index]` — single index or tuple of indices/slices
    Index {
        obj: Box<Expr>,
        index: Box<Expr>,
    },

    /// `start:stop:step` — slice expression (only valid inside `[]`)
    Slice {
        start: Option<Box<Expr>>,
        stop: Option<Box<Expr>>,
        step: Option<Box<Expr>>,
    },

    /// `lambda params: body`
    Lambda {
        params: Vec<Param>,
        body: Box<Expr>,
    },

    /// `[a, b, c]` list literal
    List(Vec<Expr>),

    /// `(a, b, c)` tuple literal
    Tuple(Vec<Expr>),

    /// `{k: v, ...}` dict literal
    Dict(Vec<(Expr, Expr)>),

    /// `{k: v for ...}` dict comprehension
    DictComp {
        key: Box<Expr>,
        value: Box<Expr>,
        generators: Vec<Comprehension>,
    },

    /// `{a, b, c}` set literal
    Set(Vec<Expr>),

    /// `[expr for x in iter if cond]`
    ListComp {
        elt: Box<Expr>,
        generators: Vec<Comprehension>,
    },

    /// `f"hello {name}"`
    FString(Vec<FStringPart>),

    /// `if cond then a else b` (ternary)
    IfExpr {
        cond: Box<Expr>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },

    /// `perform IO.read(path)` — effect operation
    Perform(Box<Expr>),

    /// `d loss(w, x, y) / d w` — derivative (Leibniz notation)
    Derivative {
        body: Box<Expr>,
        wrt: Box<Expr>,
    },

    /// `grad(f)(args)` — functional derivative
    Grad {
        func: Box<Expr>,
        wrt: Option<Box<Expr>>,
    },

    /// `resume(value)` inside handler
    Resume(Box<Expr>),

    /// `await expr` (Python async — maps to effect internally)
    Await(Box<Expr>),

    /// `yield expr`
    Yield(Option<Box<Expr>>),

    /// `yield from expr`
    YieldFrom(Box<Expr>),

    /// `*expr` (starred / unpack)
    Starred(Box<Expr>),

    /// `x := expr` (walrus)
    Walrus {
        target: String,
        value: Box<Expr>,
    },
}

// ── Operators ──

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add, Sub, Mul, Div, FloorDiv, Mod, Pow,
    MatMul,           // @ operator
    Eq, NotEq, Lt, Gt, LtEq, GtEq,
    And, Or,
    BitAnd, BitOr, BitXor, LShift, RShift,
    In, NotIn,
    Is, IsNot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,    // -x
    Not,    // not x
    Invert, // ~x
    Pos,    // +x
}

// ── Type annotations ──

#[derive(Debug, Clone)]
pub struct TypeAnnot {
    pub kind: TypeAnnotKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum TypeAnnotKind {
    /// Simple name: `int`, `float`, `str`, `bool`
    Named(String),

    /// Quoted type expression: `"ClassA"` or `"list[int | str]"`
    StringExpr(String),

    /// Parameterized: `Tensor[m, n]`, `list[int]`, `dict[str, int]`
    Subscript {
        name: String,
        args: Vec<TypeAnnot>,
    },

    /// Nat literal in type position: `Tensor[784, 128]`
    NatLit(u64),

    /// Signed integer literal used in literal-only positions like `Literal[-4]`.
    IntLit(i64),

    /// Nat arithmetic: `m + n`, `m * n`
    NatBinOp {
        op: NatOp,
        left: Box<TypeAnnot>,
        right: Box<TypeAnnot>,
    },

    /// `X | Y` union type
    Union(Vec<TypeAnnot>),

    /// `Optional[X]` or `X | None`
    Optional(Box<TypeAnnot>),

    /// `Callable[[int, str], bool]`
    Callable {
        params: Vec<TypeAnnot>,
        ret: Box<TypeAnnot>,
        syntax: CallableSyntax,
    },

    /// A bare type list in brackets, e.g. `[int, str]`.
    /// Used by ParamSpec specializations like `C[[int, str]]`.
    TypeList(Vec<TypeAnnot>),

    /// `*T` or `Unpack[T]` in type position.
    Unpack(Box<TypeAnnot>),

    /// `...` in type position
    Ellipsis,

    /// Syntactically invalid type argument that should produce a dedicated error.
    Invalid,

    /// `?` unknown dimension (gradual)
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallableSyntax {
    Ellipsis,
    ParamList,
    ParamSpec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NatOp {
    Add,
    Mul,
}

// ── Supporting structures ──

#[derive(Debug, Clone)]
pub struct FunDef {
    pub name: String,
    pub type_params: Vec<String>,     // [inp, out] from Python 3.12 PEP 695
    pub type_param_annots: Vec<TypeAnnot>,
    pub params: Vec<Param>,
    pub uses_positional_only_syntax: bool,
    pub return_type: Option<TypeAnnot>,
    pub constraints: Vec<(String, String)>, // where Eq(a), Show(b) → [(class, param)]
    pub body: Vec<Stmt>,
    pub is_async: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub kind: ParamKind,
    pub type_annot: Option<TypeAnnot>,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    /// Regular positional parameter
    Positional,
    /// Positional-only parameter before `/`
    PositionalOnly,
    /// `*args` — collects extra positional arguments
    Args,
    /// `**kwargs` — collects extra keyword arguments
    Kwargs,
    /// Parameter after bare `*` — keyword-only
    KeywordOnly,
}

/// `rewrite func_name(params) for target: body`
/// Provides a target-specific function body replacement.
#[derive(Debug, Clone)]
pub struct RewriteDef {
    pub func_name: String,
    pub params: Vec<Param>,
    pub target: String,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ClassDef {
    pub name: String,
    pub type_params: Vec<String>,
    pub type_param_annots: Vec<TypeAnnot>,
    pub bases: Vec<Expr>,
    pub body: Vec<Stmt>,
    pub kind: ClassKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ClassKind {
    /// Standard Python class
    Regular,
    /// Value object: `class Meters(float): ...`
    ValueObject(TypeAnnot),
}

/// `class Show(a): def show(x: a) -> str: ...`
#[derive(Debug, Clone)]
pub struct TypeClassDef {
    pub name: String,
    pub type_param: String,
    pub methods: Vec<TypeClassMethodSig>,
    pub span: Span,
}

/// Signature of a type class method (no body).
#[derive(Debug, Clone)]
pub struct TypeClassMethodSig {
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Option<TypeAnnot>,
    pub span: Span,
}

/// `instance Show(int): def show(x): return str(x)`
#[derive(Debug, Clone)]
pub struct InstanceDef {
    pub class_name: String,
    pub type_arg: String,
    pub methods: Vec<FunDef>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EffectDef {
    pub name: String,
    pub operations: Vec<EffectOp>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EffectOp {
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Option<TypeAnnot>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub type_annot: TypeAnnot,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Pattern {
    /// Simple name: `x`
    Name(String, Span),
    /// Tuple destructure: `(a, b, c)`
    Tuple(Vec<Pattern>, Span),
    /// Star: `*rest`
    Star(Option<String>, Span),
    /// Wildcard: `_`
    Wildcard(Span),
}

#[derive(Debug, Clone)]
pub struct Import {
    pub kind: ImportKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ImportKind {
    /// `import module`
    Module { path: Vec<String>, alias: Option<String> },
    /// `from module import names`
    From { path: Vec<String>, names: Vec<(String, Option<String>)> },
    /// `from module import *`
    Star { path: Vec<String> },
}

#[derive(Debug, Clone)]
pub struct Comprehension {
    pub target: Pattern,
    pub iter: Expr,
    pub conds: Vec<Expr>,
    pub is_async: bool,
}

#[derive(Debug, Clone)]
pub enum FStringPart {
    Literal(String),
    Expr(Expr),
    ExprWithSpec(Expr, String),
}
