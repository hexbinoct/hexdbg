//! The lexical surface of the expression grammar.
//!
//! A token carries its value, not just its span, so the parser never re-reads the source
//! text to find out what a literal was. Numeric literals keep their *suffix* as written
//! (`308L`, `7u`, `10.5m`): C# gives a suffixed literal its own type, and `set` already
//! depends on that — `double d = 310.1f` holds the float's value, a recorded finding.

use crate::span::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

impl Token {
    pub fn new(kind: TokenKind, span: Span) -> Token {
        Token { kind, span }
    }

    /// What to call this token in a diagnostic, in the words a C# programmer uses.
    pub fn describe(&self) -> String {
        match &self.kind {
            TokenKind::Ident(name) => format!("identifier '{name}'"),
            TokenKind::PseudoVar(name) => format!("'{name}'"),
            TokenKind::Keyword(kw) => format!("keyword '{}'", kw.text()),
            TokenKind::Int { .. } | TokenKind::Real { .. } | TokenKind::Decimal(_) => {
                "numeric literal".to_string()
            }
            TokenKind::Char(_) => "character literal".to_string(),
            TokenKind::Str(_) => "string literal".to_string(),
            TokenKind::InterpolatedStr(_) => "interpolated string".to_string(),
            TokenKind::Eof => "end of expression".to_string(),
            other => format!("'{}'", other.punctuation().unwrap_or("?")),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    /// An identifier, with any `@` prefix already removed.
    Ident(String),
    /// `$exception`, `$returnValue`: not C#, but every debugger's watch window has them.
    PseudoVar(String),
    Keyword(Keyword),

    /// An integer literal, unsigned because negation is a unary operator, not part of the
    /// literal. `value` is what was written; the suffix decides the type, and an unsuffixed
    /// literal takes the first of `int`, `uint`, `long`, `ulong` that holds it (C# 6.4.5.3).
    Int { value: u128, suffix: IntSuffix },
    Real { value: f64, kind: RealKind },
    /// `decimal` keeps its text: it is a 96-bit mantissa with no Rust primitive behind it,
    /// so parsing it to `f64` here would lose exactly what a decimal is for.
    Decimal(String),
    Char(char),
    Str(String),
    /// The raw body of a `$"..."`, interpolation holes included. M1 parses the holes by
    /// re-entering the parser on each one.
    InterpolatedStr(String),

    Dot,
    QuestionDot,
    Comma,
    Colon,
    ColonColon,
    Semicolon,
    Question,
    QuestionQuestion,
    Arrow,
    FatArrow,
    LParen,
    RParen,
    LBracket,
    QuestionBracket,
    RBracket,
    LBrace,
    RBrace,

    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Amp,
    Pipe,
    Caret,
    Bang,
    Tilde,
    AmpAmp,
    PipePipe,
    Shl,
    // There is no `Shr`. `>>` is lexed as two `Gt` so that `List<List<int>>` can close its
    // type arguments, and the parser rejoins them into a shift when they are adjacent --
    // the same rule C# uses, from the other side.
    PlusPlus,
    MinusMinus,

    Eq,
    EqEq,
    BangEq,
    Lt,
    Gt,
    Le,
    Ge,

    /// `+=`, `-=`, … kept as one token so a diagnostic can name what was written.
    CompoundAssign(&'static str),

    Eof,
}

impl TokenKind {
    /// The punctuation this token is written as, or `None` if it is not punctuation.
    pub fn punctuation(&self) -> Option<&'static str> {
        use TokenKind::*;
        Some(match self {
            Dot => ".",
            QuestionDot => "?.",
            Comma => ",",
            Colon => ":",
            ColonColon => "::",
            Semicolon => ";",
            Question => "?",
            QuestionQuestion => "??",
            Arrow => "->",
            FatArrow => "=>",
            LParen => "(",
            RParen => ")",
            LBracket => "[",
            QuestionBracket => "?[",
            RBracket => "]",
            LBrace => "{",
            RBrace => "}",
            Plus => "+",
            Minus => "-",
            Star => "*",
            Slash => "/",
            Percent => "%",
            Amp => "&",
            Pipe => "|",
            Caret => "^",
            Bang => "!",
            Tilde => "~",
            AmpAmp => "&&",
            PipePipe => "||",
            Shl => "<<",
            PlusPlus => "++",
            MinusMinus => "--",
            Eq => "=",
            EqEq => "==",
            BangEq => "!=",
            Lt => "<",
            Gt => ">",
            Le => "<=",
            Ge => ">=",
            CompoundAssign(text) => return Some(text),
            _ => return None,
        })
    }
}

/// The suffix as written. `None` means the literal's type comes from its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntSuffix {
    None,
    U,
    L,
    UL,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealKind {
    /// `1.5f`
    Float,
    /// `1.5`, `1.5d`, `1e3`
    Double,
}

/// The keywords that can appear in an *expression*. `if`, `while` and the rest are not
/// here: this grammar has no statements, so they are ordinary identifiers as far as the
/// lexer is concerned and the parser will not know what to do with them, which is right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyword {
    True,
    False,
    Null,
    This,
    Base,
    New,
    TypeOf,
    SizeOf,
    NameOf,
    Default,
    Checked,
    Unchecked,
    Is,
    As,
    In,
    Out,
    Ref,
    Static,
    Void,
    // the predefined type names, which are types in an expression (a cast, `sizeof(int)`,
    // `x is string`), not identifiers
    Bool,
    Byte,
    SByte,
    Char,
    Decimal,
    Double,
    Float,
    Int,
    UInt,
    Long,
    ULong,
    Object,
    Short,
    UShort,
    String,
    NInt,
    NUInt,
}

impl Keyword {
    /// Named `from_text` rather than `from_str`: `FromStr::from_str` returns a `Result`
    /// and is normally reached through `parse()`, and a method that looks like it but is
    /// not is the kind of thing a reader trips over.
    pub fn from_text(text: &str) -> Option<Keyword> {
        use Keyword::*;
        Some(match text {
            "true" => True,
            "false" => False,
            "null" => Null,
            "this" => This,
            "base" => Base,
            "new" => New,
            "typeof" => TypeOf,
            "sizeof" => SizeOf,
            "nameof" => NameOf,
            "default" => Default,
            "checked" => Checked,
            "unchecked" => Unchecked,
            "is" => Is,
            "as" => As,
            "in" => In,
            "out" => Out,
            "ref" => Ref,
            "static" => Static,
            "void" => Void,
            "bool" => Bool,
            "byte" => Byte,
            "sbyte" => SByte,
            "char" => Char,
            "decimal" => Decimal,
            "double" => Double,
            "float" => Float,
            "int" => Int,
            "uint" => UInt,
            "long" => Long,
            "ulong" => ULong,
            "object" => Object,
            "short" => Short,
            "ushort" => UShort,
            "string" => String,
            "nint" => NInt,
            "nuint" => NUInt,
            _ => return None,
        })
    }

    pub fn text(self) -> &'static str {
        use Keyword::*;
        match self {
            True => "true",
            False => "false",
            Null => "null",
            This => "this",
            Base => "base",
            New => "new",
            TypeOf => "typeof",
            SizeOf => "sizeof",
            NameOf => "nameof",
            Default => "default",
            Checked => "checked",
            Unchecked => "unchecked",
            Is => "is",
            As => "as",
            In => "in",
            Out => "out",
            Ref => "ref",
            Static => "static",
            Void => "void",
            Bool => "bool",
            Byte => "byte",
            SByte => "sbyte",
            Char => "char",
            Decimal => "decimal",
            Double => "double",
            Float => "float",
            Int => "int",
            UInt => "uint",
            Long => "long",
            ULong => "ulong",
            Object => "object",
            Short => "short",
            UShort => "ushort",
            String => "string",
            NInt => "nint",
            NUInt => "nuint",
        }
    }

    /// The CLR type a predefined type keyword names, for the binder to resolve.
    pub fn predefined_type(self) -> Option<&'static str> {
        use Keyword::*;
        Some(match self {
            Bool => "System.Boolean",
            Byte => "System.Byte",
            SByte => "System.SByte",
            Char => "System.Char",
            Decimal => "System.Decimal",
            Double => "System.Double",
            Float => "System.Single",
            Int => "System.Int32",
            UInt => "System.UInt32",
            Long => "System.Int64",
            ULong => "System.UInt64",
            Object => "System.Object",
            Short => "System.Int16",
            UShort => "System.UInt16",
            String => "System.String",
            NInt => "System.IntPtr",
            NUInt => "System.UIntPtr",
            Void => "System.Void",
            _ => return None,
        })
    }
}
