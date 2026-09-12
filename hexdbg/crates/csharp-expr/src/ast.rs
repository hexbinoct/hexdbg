//! The expression AST.
//!
//! It is the user's expression, not a compiled form. `hexdbg/EVALUATOR.md` §1: we never
//! compile the expression, because the only IL worth interpreting is IL that already
//! exists in the debuggee. The binder in `engine/src/eval/` walks this tree, reads fields
//! and elements straight out of debuggee memory, and calls into `cil` only when a member
//! it reaches is a getter, a method or an indexer.
//!
//! Every node carries a span, so a failure can point at the part of the expression that
//! failed rather than at the whole of it.

use crate::span::Span;
use crate::token::{IntSuffix, Keyword, RealKind};

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    pub fn new(kind: ExprKind, span: Span) -> Expr {
        Expr { kind, span }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Literal(Literal),
    /// A bare name: a local, a parameter, a field of `this`, a type, a namespace. Which of
    /// those it is, is the binder's question and not the parser's.
    Ident { name: String, type_args: Vec<TypeRef> },
    /// `$exception`, `$returnValue`.
    PseudoVar(String),
    This,
    Base,
    /// A predefined type name used as an expression head: `int.MaxValue`, `string.Empty`.
    PredefinedType(Keyword),

    /// `a.b`, `a?.b`, and their generic forms `a.b<int>`.
    Member {
        receiver: Box<Expr>,
        name: String,
        type_args: Vec<TypeRef>,
        /// `?.` rather than `.`: the whole chain is null when the receiver is.
        null_conditional: bool,
    },
    /// `f(a, b)`, `x.M<T>(a)`.
    Invoke { callee: Box<Expr>, args: Vec<Argument> },
    /// `a[i]`, `a?[i]`, `grid[1, 2]`.
    Index { receiver: Box<Expr>, args: Vec<Expr>, null_conditional: bool },

    Unary { op: UnaryOp, operand: Box<Expr> },
    Binary { op: BinaryOp, left: Box<Expr>, right: Box<Expr> },
    /// `c ? a : b`
    Conditional { condition: Box<Expr>, when_true: Box<Expr>, when_false: Box<Expr> },
    /// `a ?? b`
    Coalesce { left: Box<Expr>, right: Box<Expr> },
    /// `(T)x`
    Cast { ty: TypeRef, operand: Box<Expr> },
    /// `x as T`
    As { operand: Box<Expr>, ty: TypeRef },
    /// `x is T`. Pattern matching beyond a type test is not in this grammar.
    Is { operand: Box<Expr>, ty: TypeRef },
    /// `new T(a, b)`, `new T[n]`, `new[] { … }`.
    New { ty: Option<TypeRef>, args: Vec<Argument>, initializer: Vec<Expr>, array_sizes: Vec<Expr> },
    TypeOf(TypeRef),
    SizeOf(TypeRef),
    NameOf(Box<Expr>),
    Default(Option<TypeRef>),
    Checked(Box<Expr>),
    Unchecked(Box<Expr>),
    /// `x => x.Id > 5`, `(a, b) => a + b`. The body is an expression: a statement body is
    /// not in this grammar, and `difftest`'s gate does not need one.
    Lambda { parameters: Vec<LambdaParam>, body: Box<Expr> },
    /// `(a, b)` with more than one element: a tuple, not a parenthesised expression.
    Tuple(Vec<TupleElement>),
    /// `$"...{x}..."`
    Interpolation(Vec<InterpolationPart>),
    /// `x = v`, `x += v`. Present because `setExpression` hands the engine one of these,
    /// and refusing to parse it would mean the engine could not tell an assignment from a
    /// syntax error.
    Assign { target: Box<Expr>, op: Option<BinaryOp>, value: Box<Expr> },
    /// A parenthesised expression, kept in the tree so a span covers its parentheses and
    /// a round-trip through the oracle compares like with like.
    Paren(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Bool(bool),
    Null,
    Int { value: u128, suffix: IntSuffix },
    Real { value: f64, kind: RealKind },
    /// Kept as text: `decimal` has no Rust primitive, and `10.5m` parsed through `f64` is
    /// no longer the number that was written.
    Decimal(String),
    Char(char),
    String(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Argument {
    /// `M(name: value)`
    pub name: Option<String>,
    /// `ref`, `out`, `in`
    pub modifier: Option<ArgModifier>,
    pub value: Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgModifier {
    Ref,
    Out,
    In,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LambdaParam {
    pub name: String,
    pub ty: Option<TypeRef>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TupleElement {
    pub name: Option<String>,
    pub value: Expr,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InterpolationPart {
    Text(String),
    /// `{expr}`, `{expr,alignment:format}`
    Hole { expr: Box<Expr>, alignment: Option<Box<Expr>>, format: Option<String> },
}

/// A type as it appears *inside* an expression — a cast, `typeof`, `is`, a generic
/// argument. It is written, not resolved: `List<int>` here is three names and a shape, and
/// which `List` that is remains the binder's problem.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeRef {
    pub kind: TypeRefKind,
    pub span: Span,
    /// `int?`, `string?`
    pub nullable: bool,
    /// `int[]`, `int[,]`, `int[][]`: one entry per rank, outermost first.
    pub array_ranks: Vec<u8>,
    /// `int*`
    pub pointer_depth: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeRefKind {
    Predefined(Keyword),
    /// `Ns.Outer<int>.Inner`: the dotted name, each part able to carry generic arguments.
    Named(Vec<TypeNamePart>),
    /// `(int a, string b)`
    Tuple(Vec<TupleTypeElement>),
    /// `var`, and the `default` with no type
    Inferred,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeNamePart {
    pub name: String,
    pub type_args: Vec<TypeRef>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TupleTypeElement {
    pub name: Option<String>,
    pub ty: TypeRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    /// `+x`
    Plus,
    /// `-x`
    Minus,
    /// `!x`
    Not,
    /// `~x`
    Complement,
    /// `++x`
    PreIncrement,
    /// `--x`
    PreDecrement,
    /// `x++`
    PostIncrement,
    /// `x--`
    PostDecrement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    And,
    Or,
    Xor,
    LogicalAnd,
    LogicalOr,
    ShiftLeft,
    ShiftRight,
    Equal,
    NotEqual,
    Less,
    Greater,
    LessOrEqual,
    GreaterOrEqual,
}

impl BinaryOp {
    /// The operator as written, for a diagnostic that has to name it — CS0019 names the
    /// operator and the two operand types, which is the message netcoredbg gets right and
    /// is worth matching.
    pub fn text(self) -> &'static str {
        use BinaryOp::*;
        match self {
            Add => "+",
            Subtract => "-",
            Multiply => "*",
            Divide => "/",
            Remainder => "%",
            And => "&",
            Or => "|",
            Xor => "^",
            LogicalAnd => "&&",
            LogicalOr => "||",
            ShiftLeft => "<<",
            ShiftRight => ">>",
            Equal => "==",
            NotEqual => "!=",
            Less => "<",
            Greater => ">",
            LessOrEqual => "<=",
            GreaterOrEqual => ">=",
        }
    }
}

impl UnaryOp {
    pub fn text(self) -> &'static str {
        use UnaryOp::*;
        match self {
            Plus => "+",
            Minus => "-",
            Not => "!",
            Complement => "~",
            PreIncrement | PostIncrement => "++",
            PreDecrement | PostDecrement => "--",
        }
    }
}
