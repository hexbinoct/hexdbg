//! C#'s primitive operator semantics: what `1u + 1`, `-(byte)3`, `(int)3.9` and
//! `"a" + null` *mean*.
//!
//! This is the binder's half of the evaluator, and `EVALUATOR.md` §3 puts it here rather
//! than in `cil` for a reason the CIL crate's own doc comment states from the other side:
//! the evaluation stack holds a narrower set of types than C# does, and `ldc.i4` followed
//! by `add` is int32 arithmetic whatever the source types were. Which `add` to reach for
//! is decided *before any IL exists*, by rules that live in the language and not in the
//! runtime. Those rules are here.
//!
//! **The three that are easy to get wrong, and that the corpus exists to catch:**
//!
//! * **Binary numeric promotion is not "widen to the bigger one".** `uint + int` is
//!   `long`, because neither converts to the other and only `long` holds both. But
//!   `3u + 2` is `uint`, because `2` is a *constant* that fits in `uint` and C# converts
//!   it rather than widening the pair (§10.2.11, the implicit constant expression
//!   conversion). Whether an operand is a constant therefore changes the result type,
//!   which is why [`Operand`] carries that flag rather than just a value.
//! * **Unary promotion is a different table again.** `-(byte)3` is `int`, `-3u` is `long`,
//!   and `-3UL` is an error: there is no signed type wide enough to hold it.
//! * **A watch expression is not a constant expression.** C# evaluates constant
//!   expressions in a *checked* context whether or not they say so, so Roslyn answers
//!   `2147483647 + 1` with CS0220 — but the same text in ordinary code is unchecked and
//!   wraps to `-2147483648`, and a watch window is ordinary code. We wrap, and the corpus
//!   test checks us against Roslyn's `unchecked(...)` column where the two differ. That is
//!   a deliberate divergence from Roslyn's *constant folding*, not from C#.
//!
//! Everything here is total and debuggee-free: no ICorDebug, no allocation in the
//! debuggee, no func-eval. That is what makes a thousand backlog entries answerable
//! without a single `ICorDebugEval`.

use std::cmp::Ordering;

use csharp_expr::ast::{BinaryOp, Literal, UnaryOp};
use csharp_expr::token::{IntSuffix, Keyword, RealKind};

use super::decimal::{Decimal, DecimalError};
use crate::Error;
/// The engine's one rendering of a `float` or `double`, reachable from the integration
/// tests so `tests/primitives.rs` can hold it against Roslyn's text.
pub use crate::values::float_text;

/// The primitive types C# has built-in operators for, plus the two that are not numeric
/// but take part in the same expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsType {
    Bool,
    Char,
    SByte,
    Byte,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
    Float,
    Double,
    Decimal,
    String,
    /// The type of the `null` literal, which C# calls `<null>` in a diagnostic.
    Null,
}

impl CsType {
    /// The name C# uses, which is also the name a diagnostic has to use for the message
    /// to read like the compiler's.
    pub fn name(self) -> &'static str {
        match self {
            CsType::Bool => "bool",
            CsType::Char => "char",
            CsType::SByte => "sbyte",
            CsType::Byte => "byte",
            CsType::Short => "short",
            CsType::UShort => "ushort",
            CsType::Int => "int",
            CsType::UInt => "uint",
            CsType::Long => "long",
            CsType::ULong => "ulong",
            CsType::Float => "float",
            CsType::Double => "double",
            CsType::Decimal => "decimal",
            CsType::String => "string",
            CsType::Null => "<null>",
        }
    }

    pub fn from_keyword(keyword: Keyword) -> Option<CsType> {
        Some(match keyword {
            Keyword::Bool => CsType::Bool,
            Keyword::Char => CsType::Char,
            Keyword::SByte => CsType::SByte,
            Keyword::Byte => CsType::Byte,
            Keyword::Short => CsType::Short,
            Keyword::UShort => CsType::UShort,
            Keyword::Int => CsType::Int,
            Keyword::UInt => CsType::UInt,
            Keyword::Long => CsType::Long,
            Keyword::ULong => CsType::ULong,
            Keyword::Float => CsType::Float,
            Keyword::Double => CsType::Double,
            Keyword::Decimal => CsType::Decimal,
            Keyword::String => CsType::String,
            _ => return None,
        })
    }

    /// `System.Int32` and the rest, which `sizeof(System.Decimal)` in nc-sizeof asks by
    /// their framework names rather than their keywords.
    pub fn from_framework_name(name: &str) -> Option<CsType> {
        Some(match name {
            "System.Boolean" | "Boolean" => CsType::Bool,
            "System.Char" | "Char" => CsType::Char,
            "System.SByte" | "SByte" => CsType::SByte,
            "System.Byte" | "Byte" => CsType::Byte,
            "System.Int16" | "Int16" => CsType::Short,
            "System.UInt16" | "UInt16" => CsType::UShort,
            "System.Int32" | "Int32" => CsType::Int,
            "System.UInt32" | "UInt32" => CsType::UInt,
            "System.Int64" | "Int64" => CsType::Long,
            "System.UInt64" | "UInt64" => CsType::ULong,
            "System.Single" | "Single" => CsType::Float,
            "System.Double" | "Double" => CsType::Double,
            "System.Decimal" | "Decimal" => CsType::Decimal,
            "System.String" | "String" => CsType::String,
            _ => return None,
        })
    }

    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            CsType::Char | CsType::SByte | CsType::Byte | CsType::Short | CsType::UShort
                | CsType::Int | CsType::UInt | CsType::Long | CsType::ULong
                | CsType::Float | CsType::Double | CsType::Decimal
        )
    }

    pub fn is_integral(self) -> bool {
        matches!(
            self,
            CsType::Char | CsType::SByte | CsType::Byte | CsType::Short | CsType::UShort
                | CsType::Int | CsType::UInt | CsType::Long | CsType::ULong
        )
    }

    /// Signed *integral*, which is the set `ulong` has no common type with — the reason
    /// `3UL + (sbyte)2` is an error rather than an unsigned addition.
    fn is_signed_integral(self) -> bool {
        matches!(self, CsType::SByte | CsType::Short | CsType::Int | CsType::Long)
    }

    /// `sizeof`. Every one of these is a compile-time constant in C#, which is the whole
    /// of nc-sizeof: 96 backlog entries, no debuggee involvement, and one value worth a
    /// second look — decimal is 16, not 8.
    pub fn size_of(self) -> Option<i32> {
        Some(match self {
            CsType::Bool | CsType::SByte | CsType::Byte => 1,
            CsType::Char | CsType::Short | CsType::UShort => 2,
            CsType::Int | CsType::UInt | CsType::Float => 4,
            CsType::Long | CsType::ULong | CsType::Double => 8,
            CsType::Decimal => 16,
            CsType::String | CsType::Null => return None,
        })
    }
}

/// A primitive value, at its C# type.
#[derive(Debug, Clone, PartialEq)]
pub enum CsValue {
    Bool(bool),
    /// A UTF-16 code unit, as `System.Char` is. Not a Rust `char`: C# has no type for a
    /// scalar value, and `(char)0xD800` is a perfectly ordinary `char` there.
    Char(u16),
    SByte(i8),
    Byte(u8),
    Short(i16),
    UShort(u16),
    Int(i32),
    UInt(u32),
    Long(i64),
    ULong(u64),
    Float(f32),
    Double(f64),
    Decimal(Decimal),
    String(String),
    Null,
}

impl CsValue {
    pub fn ty(&self) -> CsType {
        match self {
            CsValue::Bool(_) => CsType::Bool,
            CsValue::Char(_) => CsType::Char,
            CsValue::SByte(_) => CsType::SByte,
            CsValue::Byte(_) => CsType::Byte,
            CsValue::Short(_) => CsType::Short,
            CsValue::UShort(_) => CsType::UShort,
            CsValue::Int(_) => CsType::Int,
            CsValue::UInt(_) => CsType::UInt,
            CsValue::Long(_) => CsType::Long,
            CsValue::ULong(_) => CsType::ULong,
            CsValue::Float(_) => CsType::Float,
            CsValue::Double(_) => CsType::Double,
            CsValue::Decimal(_) => CsType::Decimal,
            CsValue::String(_) => CsType::String,
            CsValue::Null => CsType::Null,
        }
    }

    /// The value as a signed 128-bit integer, which holds every integral type C# has
    /// except the top half of `ulong` — hence the separate [`CsValue::as_u64`].
    fn as_i128(&self) -> Option<i128> {
        Some(match self {
            CsValue::Char(v) => i128::from(*v),
            CsValue::SByte(v) => i128::from(*v),
            CsValue::Byte(v) => i128::from(*v),
            CsValue::Short(v) => i128::from(*v),
            CsValue::UShort(v) => i128::from(*v),
            CsValue::Int(v) => i128::from(*v),
            CsValue::UInt(v) => i128::from(*v),
            CsValue::Long(v) => i128::from(*v),
            CsValue::ULong(v) => i128::from(*v),
            _ => return None,
        })
    }

    fn as_f64(&self) -> Option<f64> {
        Some(match self {
            CsValue::Float(v) => f64::from(*v),
            CsValue::Double(v) => *v,
            other => other.as_i128()? as f64,
        })
    }
}

/// A value together with whether the expression that produced it was a C# *constant
/// expression*, because that changes the type of the operator applied to it.
///
/// `1u + 1` is `uint` and `1u + i` (for an `int` local `i`) is `long`, from the same
/// operator over the same two types. Nothing else in the evaluator needs the distinction;
/// the operators do.
#[derive(Debug, Clone, PartialEq)]
pub struct Operand {
    pub value: CsValue,
    pub constant: bool,
    /// The type a `null` has when it is not the `null` literal: a `string` variable that
    /// holds null is a `string` to the operators, so `testString1 + testString1` is string
    /// concatenation ("") where `null + null` is CS0034. `None` for every other value, and
    /// for the literal, which has no type (2026-10-24).
    pub null_of: Option<CsType>,
    /// Its type is `T?` (C# §12.4.8, 2026-10-26): `T` is `value`'s type, or `null_of` when it
    /// holds no value. A `Nullable<T>` the program holds or a lambda is handed, and what a
    /// lifted operator over one computes; only the fold's lifted rules (`fold::lifted_*`)
    /// take one, every other operator is handed its `T` explicitly.
    pub lifted: bool,
}

impl Operand {
    pub fn constant(value: CsValue) -> Operand {
        Operand { value, constant: true, null_of: None, lifted: false }
    }

    /// A value read out of the debuggee: the same value, but not a constant expression, so
    /// no implicit constant conversion applies to it.
    pub fn live(value: CsValue) -> Operand {
        Operand { value, constant: false, null_of: None, lifted: false }
    }

    /// A `string` read out of the debuggee that holds null.
    pub fn null_string() -> Operand {
        Operand { value: CsValue::Null, constant: false, null_of: Some(CsType::String), lifted: false }
    }

    /// A value an operator, a cast or a branch computed: only the constant flag is the
    /// caller's to say.
    pub fn computed(value: CsValue, constant: bool) -> Operand {
        Operand { value, constant, null_of: None, lifted: false }
    }

    pub fn ty(&self) -> CsType {
        match (&self.value, self.null_of) {
            (CsValue::Null, Some(ty)) => ty,
            _ => self.value.ty(),
        }
    }

    pub fn is_null(&self) -> bool {
        self.value == CsValue::Null
    }

    /// A `T?`: the value it holds, or none. Never a constant: it came from the program or
    /// from an operator over something that did.
    pub fn nullable(value: Option<CsValue>, underlying: CsType) -> Operand {
        match value {
            Some(value) => Operand { value, constant: false, null_of: None, lifted: true },
            None => Operand { value: CsValue::Null, constant: false, null_of: Some(underlying), lifted: true },
        }
    }

    /// The `T` a `T?` holds, as an operand the primitive operators take. Only for one that
    /// holds a value.
    pub fn unlifted(&self) -> Operand {
        Operand { value: self.value.clone(), constant: false, null_of: None, lifted: false }
    }

    /// Its C# type as a message names it: `int?`, `int`, `<null>` for the literal.
    pub fn type_name(&self) -> String {
        match (self.lifted, self.ty()) {
            (true, ty) => format!("{}?", ty.name()),
            (false, CsType::Null) => "<null>".to_string(),
            (false, ty) => ty.name().to_string(),
        }
    }
}

/// The ways a primitive operation can fail, each carrying the C# error it corresponds to
/// so a diagnostic reads like the compiler's and a test can compare the codes.
#[derive(Debug, Clone, PartialEq)]
pub enum PrimError {
    /// CS0019.
    NoBinaryOperator { op: &'static str, left: CsType, right: CsType },
    /// CS0034: applicable in more than one way and no way is better. `sbyte + ulong`.
    Ambiguous { op: &'static str, left: CsType, right: CsType },
    /// CS0023.
    NoUnaryOperator { op: &'static str, operand: CsType },
    /// CS8310: the operand is the untyped `null` literal.
    NullOperand { op: &'static str },
    /// CS0030.
    NoConversion { from: CsType, to: CsType },
    /// CS0173: a `?:` whose branches convert neither way (`true ? 1 : "x"`).
    NoConditionalType { left: CsType, right: CsType },
    /// C# answers this with a **lifted** operator over a nullable type — `3 + null` is
    /// `int?`. Not an error, and not something the primitive subset has: the caller hands
    /// the expression back rather than inventing a value for it.
    Lifted,
    /// Not a compile error at all: `System.DivideByZeroException`, thrown by the
    /// expression the user asked about.
    DivideByZero,
    /// `System.OverflowException`, which only decimal throws — the integral types wrap.
    Overflow,
    /// `System.OverflowException` from an integral division with no representable quotient:
    /// `int.MinValue / -1` and `int.MinValue % -1` (and `long`'s), over operands that are not
    /// both constants. The runtime raises it in checked and unchecked code alike, on x64 (the
    /// `idiv` fault, mapped to `OverflowException`) and on arm64 (the JIT's explicit check,
    /// `SCK_ARITH_EXCPN` -> `CORINFO_HELP_OVERFLOW`, a `%` being morphed to a `/` first): measured
    /// on linux-x64 .NET 10.0.13 and read in the JIT at v10.0.13 (2026-10-31). Two constants are
    /// the compiler's fold, unchecked as every constant here is (`-2147483648`, and `0` for `%`).
    IntegerOverflow,
    /// `System.InvalidOperationException`: a `T?` with no value converted to `T`
    /// (`(int)noneInt`, `m.Value`), the runtime's `Nullable<T>.Value` (2026-10-26).
    NoValue,
    /// A pattern's variable read on a path where it is unassigned. Only the fold's typing of a
    /// branch it will not take gets here -- C#'s definite assignment refuses every other use
    /// before evaluation (`eval::patterns`) -- so it is a value nobody reads, like a throw the
    /// short circuit skipped (2026-10-25).
    Unassigned(String),
}

impl PrimError {
    /// The C# error code, for the corpus test. A runtime exception has none.
    pub fn code(&self) -> Option<&'static str> {
        Some(match self {
            PrimError::NoBinaryOperator { .. } => "CS0019",
            PrimError::Ambiguous { .. } => "CS0034",
            PrimError::NoUnaryOperator { .. } => "CS0023",
            PrimError::NullOperand { .. } => "CS8310",
            PrimError::NoConversion { .. } => "CS0030",
            PrimError::NoConditionalType { .. } => "CS0173",
            PrimError::Lifted
            | PrimError::DivideByZero
            | PrimError::Overflow
            | PrimError::IntegerOverflow
            | PrimError::NoValue
            | PrimError::Unassigned(_) => return None,
        })
    }

    pub fn message(&self) -> String {
        match self {
            PrimError::NoBinaryOperator { op, left, right } => format!(
                "Operator '{op}' cannot be applied to operands of type '{}' and '{}'",
                left.name(),
                right.name()
            ),
            PrimError::Ambiguous { op, left, right } => format!(
                "Operator '{op}' is ambiguous on operands of type '{}' and '{}'",
                left.name(),
                right.name()
            ),
            PrimError::NoUnaryOperator { op, operand } => {
                format!("Operator '{op}' cannot be applied to operand of type '{}'", operand.name())
            }
            PrimError::NullOperand { op } => {
                format!("Operator '{op}' cannot be applied to operand '<null>'")
            }
            PrimError::NoConversion { from, to } => {
                format!("Cannot convert type '{}' to '{}'", from.name(), to.name())
            }
            // The compiler's sentence, as the lifted `?:` already says it (`fold.rs`).
            PrimError::NoConditionalType { left, right } => format!(
                "Type of conditional expression cannot be determined because there is no implicit conversion between '{}' and '{}'",
                left.name(),
                right.name()
            ),
            PrimError::Lifted => "the operator is lifted to a nullable type".to_string(),
            PrimError::DivideByZero => "Attempted to divide by zero".to_string(),
            PrimError::Overflow => "Value was either too large or too small for a Decimal".to_string(),
            // The runtime's own sentence (`SR.Arg_OverflowException`), as the program says it.
            PrimError::IntegerOverflow => "Arithmetic operation resulted in an overflow.".to_string(),
            // The runtime's own sentence (`SR.InvalidOperation_NoValue`).
            PrimError::NoValue => "Nullable object must have a value.".to_string(),
            PrimError::Unassigned(name) => format!("Use of unassigned local variable '{name}'"),
        }
    }
}

impl PrimError {
    /// The exception the program would raise, for the three that are not compile errors.
    pub fn thrown_type(&self) -> Option<&'static str> {
        match self {
            PrimError::DivideByZero => Some("System.DivideByZeroException"),
            PrimError::Overflow | PrimError::IntegerOverflow => Some("System.OverflowException"),
            PrimError::NoValue => Some("System.InvalidOperationException"),
            _ => None,
        }
    }
}

/// A compile error is a refusal; a division by zero or a decimal overflow is the expression
/// running and the program's semantics raising (`EVALUATOR.md` section 8 question 4), so it
/// is a throw, with the sentence it has always read as.
impl From<PrimError> for Error {
    fn from(e: PrimError) -> Error {
        match e.thrown_type() {
            Some(type_name) => Error::thrown(type_name, e.message(), None),
            None => Error::Message(e.message()),
        }
    }
}

impl From<DecimalError> for PrimError {
    fn from(e: DecimalError) -> PrimError {
        match e {
            DecimalError::DivideByZero => PrimError::DivideByZero,
            DecimalError::Overflow | DecimalError::Malformed => PrimError::Overflow,
        }
    }
}

pub type PrimResult<T> = Result<T, PrimError>;

// =========================================================================================
// Literals
// =========================================================================================

/// A literal's value *and its type*, which for an integer is decided by its magnitude and
/// suffix together (§6.4.5.3): no suffix means the first of int, uint, long, ulong that
/// holds it, so `2147483648` is a `uint` and not an overflowing `int`.
pub fn literal(lit: &Literal) -> PrimResult<CsValue> {
    Ok(match lit {
        Literal::Bool(b) => CsValue::Bool(*b),
        Literal::Null => CsValue::Null,
        Literal::Char(c) => CsValue::Char(*c as u32 as u16),
        Literal::String(s) => CsValue::String(s.clone()),
        Literal::Real { value, kind } => match kind {
            RealKind::Float => CsValue::Float(*value as f32),
            RealKind::Double => CsValue::Double(*value),
        },
        Literal::Decimal(text) => CsValue::Decimal(Decimal::parse(text)?),
        Literal::Int { value, suffix } => integer_literal(*value, *suffix)?,
    })
}

fn integer_literal(value: u128, suffix: IntSuffix) -> PrimResult<CsValue> {
    let candidates: &[CsType] = match suffix {
        IntSuffix::None => &[CsType::Int, CsType::UInt, CsType::Long, CsType::ULong],
        IntSuffix::U => &[CsType::UInt, CsType::ULong],
        IntSuffix::L => &[CsType::Long, CsType::ULong],
        IntSuffix::UL => &[CsType::ULong],
    };
    for candidate in candidates {
        match candidate {
            CsType::Int if value <= i32::MAX as u128 => return Ok(CsValue::Int(value as i32)),
            CsType::UInt if value <= u32::MAX as u128 => return Ok(CsValue::UInt(value as u32)),
            CsType::Long if value <= i64::MAX as u128 => return Ok(CsValue::Long(value as i64)),
            CsType::ULong if value <= u64::MAX as u128 => return Ok(CsValue::ULong(value as u64)),
            _ => continue,
        }
    }
    Err(PrimError::Overflow)
}

// =========================================================================================
// Conversions
// =========================================================================================

/// An *explicit* conversion — a cast — evaluated unchecked, which is what the same cast
/// does in ordinary C# code and therefore what it does in a watch.
///
/// Integral narrowing wraps. Floating point to integral **saturates**, which is .NET Core
/// 3.0's behaviour and not ECMA-335's "unspecified": `(int)1e300` is `int.MaxValue` on
/// every runtime we can be attached to, and `(int)double.NaN` is 0.
pub fn cast(target: CsType, value: &CsValue) -> PrimResult<CsValue> {
    let from = value.ty();
    if from == target {
        return Ok(value.clone());
    }
    // `(string)null` is a real cast and the one shape null has: it gives a null *string*,
    // which is what makes `(string)null ?? "b"` the operator's own use case rather than an
    // error. Every other conversion involving bool, string or null does not exist.
    if from == CsType::Null && target == CsType::String {
        return Ok(CsValue::Null);
    }
    match (from, target) {
        (CsType::Bool, _) | (_, CsType::Bool) | (CsType::String, _) | (_, CsType::String)
        | (CsType::Null, _) => {
            return Err(PrimError::NoConversion { from, to: target });
        }
        _ => {}
    }

    if let CsValue::Decimal(d) = value {
        return from_decimal(*d, target);
    }
    if target == CsType::Decimal {
        return Ok(CsValue::Decimal(match value {
            CsValue::Float(v) => Decimal::from_f32(*v)?,
            CsValue::Double(v) => Decimal::from_f64(*v)?,
            other => {
                let integer = other.as_i128().ok_or(PrimError::NoConversion { from, to: target })?;
                Decimal::from_i128(integer)?
            }
        }));
    }

    Ok(match target {
        CsType::Float => CsValue::Float(match value {
            CsValue::Double(v) => *v as f32,
            CsValue::ULong(v) => *v as f32,
            other => other.as_i128().unwrap_or(0) as f32,
        }),
        CsType::Double => CsValue::Double(match value {
            CsValue::Float(v) => f64::from(*v),
            CsValue::ULong(v) => *v as f64,
            other => other.as_i128().unwrap_or(0) as f64,
        }),
        integral => {
            // `as` in Rust is saturating for float sources and wrapping for integer ones,
            // which is exactly the pair of rules .NET Core applies.
            match value {
                CsValue::Float(v) => narrow_f64(f64::from(*v), integral),
                CsValue::Double(v) => narrow_f64(*v, integral),
                CsValue::ULong(v) => narrow_u64(*v, integral),
                other => narrow_i128(other.as_i128().unwrap_or(0), integral),
            }
        }
    })
}

fn from_decimal(d: Decimal, target: CsType) -> PrimResult<CsValue> {
    Ok(match target {
        CsType::Float => CsValue::Float(d.to_f64() as f32),
        CsType::Double => CsValue::Double(d.to_f64()),
        CsType::Decimal => CsValue::Decimal(d),
        integral => {
            // Unlike float-to-integral, a decimal conversion is **always** checked: .NET's
            // `Decimal.ToByte` throws rather than wrapping, in checked and unchecked code
            // alike. So `(byte)-3.9m` is an OverflowException where `(byte)300` is 44, and
            // the two casts look identical until you ask what the source type was.
            let truncated = d.trunc_to_i128().ok_or(PrimError::Overflow)?;
            let narrowed = narrow_i128(truncated, integral);
            if narrowed.as_i128() != Some(truncated) {
                return Err(PrimError::Overflow);
            }
            narrowed
        }
    })
}

fn narrow_f64(v: f64, target: CsType) -> CsValue {
    match target {
        CsType::SByte => CsValue::SByte(v as i8),
        CsType::Byte => CsValue::Byte(v as u8),
        CsType::Short => CsValue::Short(v as i16),
        CsType::UShort => CsValue::UShort(v as u16),
        CsType::Char => CsValue::Char(v as u16),
        CsType::Int => CsValue::Int(v as i32),
        CsType::UInt => CsValue::UInt(v as u32),
        CsType::Long => CsValue::Long(v as i64),
        CsType::ULong => CsValue::ULong(v as u64),
        _ => CsValue::Null,
    }
}

fn narrow_i128(v: i128, target: CsType) -> CsValue {
    match target {
        CsType::SByte => CsValue::SByte(v as i8),
        CsType::Byte => CsValue::Byte(v as u8),
        CsType::Short => CsValue::Short(v as i16),
        CsType::UShort => CsValue::UShort(v as u16),
        CsType::Char => CsValue::Char(v as u16),
        CsType::Int => CsValue::Int(v as i32),
        CsType::UInt => CsValue::UInt(v as u32),
        CsType::Long => CsValue::Long(v as i64),
        CsType::ULong => CsValue::ULong(v as u64),
        _ => CsValue::Null,
    }
}

fn narrow_u64(v: u64, target: CsType) -> CsValue {
    match target {
        CsType::ULong => CsValue::ULong(v),
        CsType::Long => CsValue::Long(v as i64),
        other => narrow_i128(i128::from(v), other),
    }
}

/// The *implicit* numeric conversion, used to bring both operands to a promoted type. It
/// never loses information, so it is the same in checked and unchecked contexts.
fn convert_to(value: &CsValue, target: CsType) -> PrimResult<CsValue> {
    if value.ty() == target {
        return Ok(value.clone());
    }
    match target {
        CsType::Decimal => Ok(CsValue::Decimal(match value {
            CsValue::Decimal(d) => *d,
            other => Decimal::from_i128(
                other.as_i128().ok_or(PrimError::NoConversion { from: other.ty(), to: target })?,
            )?,
        })),
        CsType::Double => Ok(CsValue::Double(
            value.as_f64().ok_or(PrimError::NoConversion { from: value.ty(), to: target })?,
        )),
        CsType::Float => Ok(CsValue::Float(match value {
            CsValue::ULong(v) => *v as f32,
            CsValue::Float(v) => *v,
            CsValue::Double(v) => *v as f32,
            other => other.as_i128().ok_or(PrimError::NoConversion { from: other.ty(), to: target })? as f32,
        })),
        CsType::ULong => Ok(CsValue::ULong(match value {
            CsValue::ULong(v) => *v,
            other => other
                .as_i128()
                .and_then(|v| u64::try_from(v).ok())
                .ok_or(PrimError::NoConversion { from: other.ty(), to: target })?,
        })),
        CsType::Long => Ok(CsValue::Long(
            value
                .as_i128()
                .and_then(|v| i64::try_from(v).ok())
                .ok_or(PrimError::NoConversion { from: value.ty(), to: target })?,
        )),
        CsType::UInt => Ok(CsValue::UInt(
            value
                .as_i128()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or(PrimError::NoConversion { from: value.ty(), to: target })?,
        )),
        CsType::Int => Ok(CsValue::Int(
            value
                .as_i128()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or(PrimError::NoConversion { from: value.ty(), to: target })?,
        )),
        // The widenings below `int` (2026-11-02): `byte`/`sbyte` to `short`, `byte`/`char` to
        // `ushort`. Binary promotion never asks for them; `?:` and overload resolution do.
        CsType::Short => Ok(CsValue::Short(
            value
                .as_i128()
                .and_then(|v| i16::try_from(v).ok())
                .ok_or(PrimError::NoConversion { from: value.ty(), to: target })?,
        )),
        CsType::UShort => Ok(CsValue::UShort(
            value
                .as_i128()
                .and_then(|v| u16::try_from(v).ok())
                .ok_or(PrimError::NoConversion { from: value.ty(), to: target })?,
        )),
        other => Err(PrimError::NoConversion { from: value.ty(), to: other }),
    }
}

/// Whether C# defines an implicit numeric conversion from `from` to `to` (§10.2.3).
///
/// Public because overload resolution asks exactly this question twice: once for
/// applicability ("does this argument reach this parameter?") and once for betterness
/// ("is `int` a better target than `float`?", which is the same table read as a partial
/// order). Keeping one table for both is what stops the binder and the fold from drifting.
pub fn implicit_numeric_conversion(from: CsType, to: CsType) -> bool {
    if from == to {
        return true;
    }
    // `promote_to` is the same relation the fold uses, asked of one pair rather than two.
    convert_to(&zero_of(from), to).is_ok() && !narrows(from, to)
}

/// A zero `decimal` that cannot fail to exist, so [`zero_of`] is total.
const ZERO_DECIMAL: Decimal = Decimal::ZERO;

/// A representative value of the type, so the conversion table can be asked about types
/// rather than about values. Zero converts wherever the type does.
fn zero_of(ty: CsType) -> CsValue {
    match ty {
        CsType::Bool => CsValue::Bool(false),
        CsType::Char => CsValue::Char(0),
        CsType::SByte => CsValue::SByte(0),
        CsType::Byte => CsValue::Byte(0),
        CsType::Short => CsValue::Short(0),
        CsType::UShort => CsValue::UShort(0),
        CsType::Int => CsValue::Int(0),
        CsType::UInt => CsValue::UInt(0),
        CsType::Long => CsValue::Long(0),
        CsType::ULong => CsValue::ULong(0),
        CsType::Float => CsValue::Float(0.0),
        CsType::Double => CsValue::Double(0.0),
        CsType::Decimal => CsValue::Decimal(Decimal::from_i128(0).unwrap_or(ZERO_DECIMAL)),
        CsType::String => CsValue::String(String::new()),
        CsType::Null => CsValue::Null,
    }
}

/// The pairs `convert_to` will perform that C# calls *explicit*, which a zero cannot
/// distinguish because zero fits everywhere.
///
/// `convert_to` is written for the fold, where both operands have already been promoted to
/// a type that holds them, so it never sees a narrowing pair and does not check for one.
/// Overload resolution does see them — `Calc1(decimal)` against an `int` argument and
/// `Calc1(int)` against a `decimal` one are both asked — and a `ulong` parameter must not
/// swallow an `int` argument.
fn narrows(from: CsType, to: CsType) -> bool {
    use CsType::*;
    let rank = |t: CsType| match t {
        Bool | String | Null => -1,
        SByte | Byte => 1,
        Char | Short | UShort => 2,
        Int | UInt => 3,
        Long | ULong => 4,
        Float => 5,
        Double => 6,
        Decimal => 7,
    };
    if rank(from) < 0 || rank(to) < 0 {
        return from != to;
    }
    // Floating point does not reach `decimal` and `decimal` does not reach floating point;
    // both directions are explicit in C#.
    if matches!(from, Float | Double) && to == Decimal {
        return true;
    }
    if from == Decimal && matches!(to, Float | Double) {
        return true;
    }
    // A signed source does not reach an unsigned target, whatever the widths.
    let unsigned = |t: CsType| matches!(t, Byte | UShort | UInt | ULong | Char);
    if !unsigned(from) && from != Char && unsigned(to) {
        return true;
    }
    // `char` is unsigned and reaches every wider numeric type; nothing reaches `char`.
    if to == Char {
        return true;
    }
    // Two different types of one width: an unsigned source does not reach the signed type
    // of its own width (`uint` to `int`, `byte` to `sbyte`), and `char` reaches `ushort`
    // only. Until 2026-10-24 this fell through to the rank test below, which calls the pair
    // equal and so not narrowing, and an `int` parameter was applicable to `1u`
    // (`1u + testClass` bound `operator +(int, T)` and answered 66 where C# says CS0019).
    if rank(to) == rank(from) && from != to {
        return !(from == Char && to == UShort);
    }
    rank(to) < rank(from)
}

/// The implicit numeric conversion applied to a value, for an argument reaching a
/// parameter of a different type. The fold's own conversion, made public: the call site
/// converts, exactly as C# does, so the callee's IL sees the stack types its body expects.
pub fn convert(value: &CsValue, target: CsType) -> PrimResult<CsValue> {
    convert_to(value, target)
}

/// Whether a *constant* of this value's type reaches `target` under §10.2.11. Public for
/// the same reason as [`implicit_numeric_conversion`]: an overload taking `byte` is
/// applicable to the literal `1` and not to an `int` local holding 1.
pub fn constant_converts(value: &CsValue, target: CsType) -> bool {
    constant_converts_to(&Operand::constant(value.clone()), target)
}

/// §10.2.11, the implicit **constant expression** conversion: a constant of type `int`
/// converts to any integral type that holds its value, and a constant of type `long`
/// converts to `ulong`. Nothing else does.
///
/// This is the single rule that makes `3u + 2` a `uint` rather than a `long`, and it is
/// the reason an operand has to know whether it was constant.
fn constant_converts_to(operand: &Operand, target: CsType) -> bool {
    if !operand.constant || !target.is_integral() {
        return false;
    }
    let value = match &operand.value {
        CsValue::Int(v) => i128::from(*v),
        CsValue::Long(v) if target == CsType::ULong => i128::from(*v),
        _ => return false,
    };
    match target {
        CsType::SByte => i8::try_from(value).is_ok(),
        CsType::Byte => u8::try_from(value).is_ok(),
        CsType::Short => i16::try_from(value).is_ok(),
        CsType::UShort => u16::try_from(value).is_ok(),
        CsType::UInt => u32::try_from(value).is_ok(),
        CsType::ULong => u64::try_from(value).is_ok(),
        _ => false,
    }
}

// =========================================================================================
// Promotion
// =========================================================================================

/// §12.4.7.3 binary numeric promotion, after the constant conversion above has had its
/// chance. Returns the type both operands are converted to — which for the small integral
/// types is `int`, because C# defines no `sbyte + sbyte`.
fn binary_numeric_type(op: &'static str, left: CsType, right: CsType) -> PrimResult<CsType> {
    binary_numeric_type_with(op, left, right, true)
}

/// `integral_only` says whether the operator has `float`, `double` and `decimal`
/// overloads. It changes nothing about which types *work* and everything about the error
/// when none does: `sbyte + ulong` is **CS0034, ambiguous**, because the float, double and
/// decimal candidates all apply and none is better, while `sbyte & ulong` is **CS0019**,
/// because `&` has no such candidates and so nothing applies at all. Two different
/// sentences for what looks like one mistake, and the compiler distinguishes them.
fn binary_numeric_type_with(
    op: &'static str,
    left: CsType,
    right: CsType,
    has_floating_overloads: bool,
) -> PrimResult<CsType> {
    let fail = || PrimError::NoBinaryOperator { op, left, right };
    if !left.is_numeric() || !right.is_numeric() {
        return Err(fail());
    }
    // `&`, `|` and `^` have no `float`, `double` or `decimal` overload at all: `-7 & 1.5f` is
    // CS0019. Until 2026-11-02 this answered the floating type and only `binary`'s value step
    // refused it, so a lifted operand with no value never got there and `((int?)null) & 1.5f`
    // answered a `float?` null (found by compiling every pair with the .NET 10 SDK).
    if !has_floating_overloads && [left, right].iter().any(|t| matches!(t, CsType::Float | CsType::Double | CsType::Decimal)) {
        return Err(fail());
    }
    if left == CsType::Decimal || right == CsType::Decimal {
        if matches!(left, CsType::Float | CsType::Double) || matches!(right, CsType::Float | CsType::Double) {
            return Err(fail());
        }
        return Ok(CsType::Decimal);
    }
    if left == CsType::Double || right == CsType::Double {
        return Ok(CsType::Double);
    }
    if left == CsType::Float || right == CsType::Float {
        return Ok(CsType::Float);
    }
    if left == CsType::ULong || right == CsType::ULong {
        // A signed operand and `ulong` have no common type. C# reports this as *ambiguous*
        // rather than inapplicable, because both `long` and `ulong` overloads are
        // candidates and neither is better — a distinction worth keeping, since the
        // message is what a user reads.
        if left.is_signed_integral() || right.is_signed_integral() {
            return Err(if has_floating_overloads {
                PrimError::Ambiguous { op, left, right }
            } else {
                fail()
            });
        }
        return Ok(CsType::ULong);
    }
    if left == CsType::Long || right == CsType::Long {
        return Ok(CsType::Long);
    }
    if (left == CsType::UInt && right.is_signed_integral())
        || (right == CsType::UInt && left.is_signed_integral())
    {
        return Ok(CsType::Long);
    }
    if left == CsType::UInt || right == CsType::UInt {
        return Ok(CsType::UInt);
    }
    Ok(CsType::Int)
}

/// Bring both operands to a common type, giving a constant its §10.2.11 conversion first.
fn promote(op: &'static str, left: &Operand, right: &Operand) -> PrimResult<(CsValue, CsValue, CsType)> {
    promote_with(op, left, right, true)
}

fn promote_with(
    op: &'static str,
    left: &Operand,
    right: &Operand,
    has_floating_overloads: bool,
) -> PrimResult<(CsValue, CsValue, CsType)> {
    let (mut left_ty, mut right_ty) = (left.ty(), right.ty());
    // A constant that converts to the other side's type is converted to it, rather than
    // both being widened to a type that holds the pair.
    if constant_converts_to(left, right_ty) {
        left_ty = right_ty;
    } else if constant_converts_to(right, left_ty) {
        right_ty = left_ty;
    }
    let common = binary_numeric_type_with(op, left_ty, right_ty, has_floating_overloads)?;
    Ok((convert_to(&left.value, common)?, convert_to(&right.value, common)?, common))
}

/// §12.4.7.2 unary numeric promotion: `char` and the small integral types become `int`,
/// and everything else keeps its type. `-` has its own extra rule, applied by its caller.
fn unary_numeric_type(op: &'static str, operand: CsType) -> PrimResult<CsType> {
    if !operand.is_numeric() {
        return Err(PrimError::NoUnaryOperator { op, operand });
    }
    Ok(match operand {
        CsType::Char | CsType::SByte | CsType::Byte | CsType::Short | CsType::UShort => CsType::Int,
        other => other,
    })
}

// =========================================================================================
// Types without values: typing a lambda body (output type inference, §12.6.3.7)
// =========================================================================================

/// The type a binary operator's result has, from its operands' types -- and, for an operand
/// that is a constant, its value, because §10.2.11 lets `u + 1` stay `uint` where `u + x` for
/// an `int` `x` is `long`. Nothing is evaluated unless both sides are constants, in which case
/// the fold's own answer is the type C# gives the folded constant.
///
/// The same promotion functions [`binary`] uses, so a type computed here and a value computed
/// there cannot disagree about what `int * long` is.
pub fn binary_type(op: BinaryOp, left: CsType, left_const: Option<&CsValue>, right: CsType, right_const: Option<&CsValue>) -> PrimResult<CsType> {
    let text = op.text();
    if let (Some(l), Some(r)) = (left_const, right_const) {
        return binary(op, &Operand::constant(l.clone()), &Operand::constant(r.clone())).map(|v| v.ty());
    }
    // §10.2.11: a constant operand that fits the other side's type is taken at that type.
    let (mut l, mut r) = (left, right);
    if left_const.is_some_and(|v| constant_converts(v, right)) {
        l = right;
    } else if right_const.is_some_and(|v| constant_converts(v, left)) {
        r = left;
    }
    let fail = || PrimError::NoBinaryOperator { op: text, left, right };
    match op {
        BinaryOp::Add if l == CsType::String || r == CsType::String => Ok(CsType::String),
        BinaryOp::Add | BinaryOp::Subtract | BinaryOp::Multiply | BinaryOp::Divide | BinaryOp::Remainder => {
            binary_numeric_type(text, l, r)
        }
        BinaryOp::And | BinaryOp::Or | BinaryOp::Xor if l == CsType::Bool && r == CsType::Bool => Ok(CsType::Bool),
        BinaryOp::And | BinaryOp::Or | BinaryOp::Xor => binary_numeric_type_with(text, l, r, false),
        BinaryOp::LogicalAnd | BinaryOp::LogicalOr if l == CsType::Bool && r == CsType::Bool => Ok(CsType::Bool),
        // The count is an `int` (section 12.11): `uint`, `long` and `ulong` do not convert to one, so
        // `vi << vu` is CS0019 -- which `binary`'s value step said, and the lifted path, asking
        // only this, did not (`vni << vu` answered an `int?` null until 2026-11-02).
        BinaryOp::ShiftLeft | BinaryOp::ShiftRight if l.is_integral() && implicit_numeric_conversion(r, CsType::Int) => unary_numeric_type(text, l),
        BinaryOp::Less | BinaryOp::Greater | BinaryOp::LessOrEqual | BinaryOp::GreaterOrEqual => {
            binary_numeric_type(text, l, r).map(|_| CsType::Bool)
        }
        BinaryOp::Equal | BinaryOp::NotEqual if l == r => Ok(CsType::Bool),
        BinaryOp::Equal | BinaryOp::NotEqual => binary_numeric_type(text, l, r).map(|_| CsType::Bool),
        _ => Err(fail()),
    }
}

/// The type a unary operator's result has, as [`binary_type`] is for a binary one.
pub fn unary_type(op: UnaryOp, operand: CsType, constant: Option<&CsValue>) -> PrimResult<CsType> {
    if let Some(v) = constant {
        return unary(op, &Operand::constant(v.clone())).map(|v| v.ty());
    }
    let text = op.text();
    match op {
        UnaryOp::Plus => unary_numeric_type(text, operand),
        // §12.9.3: `-uint` is `long`, and `-ulong` has no operator.
        UnaryOp::Minus if operand == CsType::UInt => Ok(CsType::Long),
        UnaryOp::Minus if operand == CsType::ULong => Err(PrimError::NoUnaryOperator { op: text, operand }),
        UnaryOp::Minus => unary_numeric_type(text, operand),
        UnaryOp::Complement if operand.is_integral() => unary_numeric_type(text, operand),
        UnaryOp::Not if operand == CsType::Bool => Ok(CsType::Bool),
        _ => Err(PrimError::NoUnaryOperator { op: text, operand }),
    }
}

// =========================================================================================
// Operators
// =========================================================================================

/// A binary operator over two primitives.
pub fn binary(op: BinaryOp, left: &Operand, right: &Operand) -> PrimResult<CsValue> {
    let text = op.text();
    // By value, not by type: a `string` that holds null is a null operand too.
    if left.is_null() || right.is_null() {
        return with_null(op, text, left, right);
    }
    match op {
        BinaryOp::Add
        | BinaryOp::Subtract
        | BinaryOp::Multiply
        | BinaryOp::Divide
        | BinaryOp::Remainder => arithmetic(op, text, left, right),
        BinaryOp::And | BinaryOp::Or | BinaryOp::Xor => bitwise(op, text, left, right),
        BinaryOp::LogicalAnd | BinaryOp::LogicalOr => match (&left.value, &right.value) {
            (CsValue::Bool(a), CsValue::Bool(b)) => Ok(CsValue::Bool(match op {
                BinaryOp::LogicalAnd => *a && *b,
                _ => *a || *b,
            })),
            _ => Err(PrimError::NoBinaryOperator { op: text, left: left.ty(), right: right.ty() }),
        },
        BinaryOp::ShiftLeft | BinaryOp::ShiftRight => shift(op, text, left, right),
        BinaryOp::Equal | BinaryOp::NotEqual => equality(op, text, left, right),
        BinaryOp::Less | BinaryOp::Greater | BinaryOp::LessOrEqual | BinaryOp::GreaterOrEqual => {
            relational(op, text, left, right)
        }
    }
}

/// One operand is the `null` literal, or a reference that is null.
///
/// C# answers most of these by **lifting** the operator to a nullable type: `3 + null` is
/// an `int?` whose value is null. The primitive subset has no nullable types, so those
/// hand back rather than guess — but the three shapes that do have a primitive answer are
/// answered, because they are the ones a debugger is actually asked:
///
///   * `s + null`, string concatenation, where a null operand contributes nothing. That is
///     the case the suite asks: `testString1` is null, and `testString1 + testString2` is
///     "test" rather than a null reference.
///   * `x == null` and `x != null`, a reference comparison for a reference type and a
///     lifted comparison that is always false for a value type — the same answer either
///     way, and the one every watch on a possibly-null field wants.
///   * `x < null` and its siblings, which lift to a comparison that is false whenever an
///     operand is null.
fn with_null(op: BinaryOp, text: &'static str, left: &Operand, right: &Operand) -> PrimResult<CsValue> {
    let (lt, rt) = (left.ty(), right.ty());
    let other = if lt == CsType::Null { rt } else { lt };
    match op {
        BinaryOp::Add if lt == CsType::String || rt == CsType::String => concat(left, right),
        BinaryOp::Equal | BinaryOp::NotEqual => {
            let want_equal = op == BinaryOp::Equal;
            // Both null: equal. One null: never equal, whether the other side is a string
            // whose reference differs or a value type that has no null to be.
            let equal = left.is_null() && right.is_null();
            if other == CsType::Null || other.is_numeric() || other == CsType::Bool || other == CsType::String {
                Ok(CsValue::Bool(equal == want_equal))
            } else {
                Err(PrimError::Lifted)
            }
        }
        BinaryOp::Less | BinaryOp::Greater | BinaryOp::LessOrEqual | BinaryOp::GreaterOrEqual => {
            if other == CsType::Null || other.is_numeric() {
                Ok(CsValue::Bool(false))
            } else {
                Err(PrimError::NoBinaryOperator { op: text, left: lt, right: rt })
            }
        }
        // `null && null` is not a lifted operator at all: `&&` requires `bool`, and the
        // null literal is not one.
        BinaryOp::LogicalAnd | BinaryOp::LogicalOr => {
            Err(PrimError::NoBinaryOperator { op: text, left: lt, right: rt })
        }
        _ => {
            if other == CsType::Null || other.is_numeric() || other == CsType::Bool {
                Err(PrimError::Lifted)
            } else {
                Err(PrimError::NoBinaryOperator { op: text, left: lt, right: rt })
            }
        }
    }
}

fn arithmetic(op: BinaryOp, text: &'static str, left: &Operand, right: &Operand) -> PrimResult<CsValue> {
    // `+` over a string is concatenation, and it is the one built-in operator that is
    // really a call: `s1 + s2` compiles to String.Concat. We answer it without one,
    // because the semantics are known exactly and producing the answer allocates nothing
    // in the debuggee — the result is a synthetic, not a new debuggee string. Assigning
    // one back *would* need an allocation, and that is M6's `NewString`.
    if op == BinaryOp::Add && (left.ty() == CsType::String || right.ty() == CsType::String) {
        return concat(left, right);
    }

    let (a, b, common) = promote(text, left, right)?;
    // `MinValue / -1` and `MinValue % -1` over operands that are not both constants: the
    // runtime's OverflowException (`PrimError::IntegerOverflow`); two constants fold unchecked.
    let folded = left.constant && right.constant;
    Ok(match common {
        CsType::Int => {
            let (x, y) = (int_of(&a), int_of(&b));
            if matches!(op, BinaryOp::Divide | BinaryOp::Remainder) && x == i32::MIN && y == -1 && !folded {
                return Err(PrimError::IntegerOverflow);
            }
            CsValue::Int(match op {
                BinaryOp::Add => x.wrapping_add(y),
                BinaryOp::Subtract => x.wrapping_sub(y),
                BinaryOp::Multiply => x.wrapping_mul(y),
                BinaryOp::Divide => {
                    if y == 0 {
                        return Err(PrimError::DivideByZero);
                    }
                    x.wrapping_div(y)
                }
                _ => {
                    if y == 0 {
                        return Err(PrimError::DivideByZero);
                    }
                    x.wrapping_rem(y)
                }
            })
        }
        CsType::UInt => {
            let (x, y) = (uint_of(&a), uint_of(&b));
            CsValue::UInt(match op {
                BinaryOp::Add => x.wrapping_add(y),
                BinaryOp::Subtract => x.wrapping_sub(y),
                BinaryOp::Multiply => x.wrapping_mul(y),
                BinaryOp::Divide => {
                    if y == 0 {
                        return Err(PrimError::DivideByZero);
                    }
                    x / y
                }
                _ => {
                    if y == 0 {
                        return Err(PrimError::DivideByZero);
                    }
                    x % y
                }
            })
        }
        CsType::Long => {
            let (x, y) = (long_of(&a), long_of(&b));
            if matches!(op, BinaryOp::Divide | BinaryOp::Remainder) && x == i64::MIN && y == -1 && !folded {
                return Err(PrimError::IntegerOverflow);
            }
            CsValue::Long(match op {
                BinaryOp::Add => x.wrapping_add(y),
                BinaryOp::Subtract => x.wrapping_sub(y),
                BinaryOp::Multiply => x.wrapping_mul(y),
                BinaryOp::Divide => {
                    if y == 0 {
                        return Err(PrimError::DivideByZero);
                    }
                    x.wrapping_div(y)
                }
                _ => {
                    if y == 0 {
                        return Err(PrimError::DivideByZero);
                    }
                    x.wrapping_rem(y)
                }
            })
        }
        CsType::ULong => {
            let (x, y) = (ulong_of(&a), ulong_of(&b));
            CsValue::ULong(match op {
                BinaryOp::Add => x.wrapping_add(y),
                BinaryOp::Subtract => x.wrapping_sub(y),
                BinaryOp::Multiply => x.wrapping_mul(y),
                BinaryOp::Divide => {
                    if y == 0 {
                        return Err(PrimError::DivideByZero);
                    }
                    x / y
                }
                _ => {
                    if y == 0 {
                        return Err(PrimError::DivideByZero);
                    }
                    x % y
                }
            })
        }
        CsType::Float => {
            let (x, y) = (float_of(&a), float_of(&b));
            CsValue::Float(match op {
                BinaryOp::Add => x + y,
                BinaryOp::Subtract => x - y,
                BinaryOp::Multiply => x * y,
                BinaryOp::Divide => x / y,
                _ => x % y,
            })
        }
        CsType::Double => {
            let (x, y) = (double_of(&a), double_of(&b));
            CsValue::Double(match op {
                BinaryOp::Add => x + y,
                BinaryOp::Subtract => x - y,
                BinaryOp::Multiply => x * y,
                BinaryOp::Divide => x / y,
                _ => x % y,
            })
        }
        CsType::Decimal => {
            let (x, y) = (decimal_of(&a), decimal_of(&b));
            CsValue::Decimal(match op {
                BinaryOp::Add => x.add(y)?,
                BinaryOp::Subtract => x.subtract(y)?,
                BinaryOp::Multiply => x.multiply(y)?,
                BinaryOp::Divide => x.divide(y)?,
                _ => x.remainder(y)?,
            })
        }
        _ => return Err(PrimError::NoBinaryOperator { op: text, left: left.ty(), right: right.ty() }),
    })
}

/// `s + x`, where either side is a string. A null operand contributes nothing, which is
/// the case the suite asks (`testString1` is null and `testString1 + testString2` is
/// "test", not a null reference).
fn concat(left: &Operand, right: &Operand) -> PrimResult<CsValue> {
    let mut text = to_concat_text(&left.value).ok_or(PrimError::NoBinaryOperator {
        op: "+",
        left: left.ty(),
        right: right.ty(),
    })?;
    text.push_str(&to_concat_text(&right.value).ok_or(PrimError::NoBinaryOperator {
        op: "+",
        left: left.ty(),
        right: right.ty(),
    })?);
    Ok(CsValue::String(text))
}

/// `ToString()` as string concatenation performs it — invariant, because a debugger that
/// rendered a concatenation under the *host's* culture would disagree with the debuggee,
/// whose culture we are not running under.
fn to_concat_text(value: &CsValue) -> Option<String> {
    Some(match value {
        CsValue::String(s) => s.clone(),
        CsValue::Null => String::new(),
        CsValue::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        CsValue::Char(c) => char::from_u32(u32::from(*c)).unwrap_or('\u{FFFD}').to_string(),
        CsValue::Float(v) => crate::values::float_text(f64::from(*v), true),
        CsValue::Double(v) => crate::values::float_text(*v, false),
        CsValue::Decimal(d) => d.to_string(),
        other => other.as_i128()?.to_string(),
    })
}

fn bitwise(op: BinaryOp, text: &'static str, left: &Operand, right: &Operand) -> PrimResult<CsValue> {
    if let (CsValue::Bool(a), CsValue::Bool(b)) = (&left.value, &right.value) {
        return Ok(CsValue::Bool(match op {
            BinaryOp::And => *a && *b,
            BinaryOp::Or => *a || *b,
            _ => *a != *b,
        }));
    }
    if !left.ty().is_integral() || !right.ty().is_integral() {
        return Err(PrimError::NoBinaryOperator { op: text, left: left.ty(), right: right.ty() });
    }
    let (a, b, common) = promote_with(text, left, right, false)?;
    Ok(match common {
        CsType::Int => {
            let (x, y) = (int_of(&a), int_of(&b));
            CsValue::Int(match op {
                BinaryOp::And => x & y,
                BinaryOp::Or => x | y,
                _ => x ^ y,
            })
        }
        CsType::UInt => {
            let (x, y) = (uint_of(&a), uint_of(&b));
            CsValue::UInt(match op {
                BinaryOp::And => x & y,
                BinaryOp::Or => x | y,
                _ => x ^ y,
            })
        }
        CsType::Long => {
            let (x, y) = (long_of(&a), long_of(&b));
            CsValue::Long(match op {
                BinaryOp::And => x & y,
                BinaryOp::Or => x | y,
                _ => x ^ y,
            })
        }
        CsType::ULong => {
            let (x, y) = (ulong_of(&a), ulong_of(&b));
            CsValue::ULong(match op {
                BinaryOp::And => x & y,
                BinaryOp::Or => x | y,
                _ => x ^ y,
            })
        }
        _ => return Err(PrimError::NoBinaryOperator { op: text, left: left.ty(), right: right.ty() }),
    })
}

/// `<<` and `>>`, whose two operands are treated completely differently: the left is
/// promoted on its own and the right must be an `int`. The count is then masked to the
/// width — `1 << 32` is 1, not 0 (ECMA-335 III.3.58).
fn shift(op: BinaryOp, text: &'static str, left: &Operand, right: &Operand) -> PrimResult<CsValue> {
    let fail = || PrimError::NoBinaryOperator { op: text, left: left.ty(), right: right.ty() };
    if !left.ty().is_integral() {
        return Err(fail());
    }
    let shifted = unary_numeric_type(text, left.ty()).map_err(|_| fail())?;
    // The count must be implicitly convertible to `int`, which is a question about its
    // *type* and not about whether its value happens to fit: `1 << 2u` is CS0019 even
    // though 2 fits an int a hundred times over, because there is no implicit uint-to-int
    // conversion. `1 << 'a'` is fine, because there is a char-to-int one.
    if !matches!(
        right.ty(),
        CsType::SByte | CsType::Byte | CsType::Short | CsType::UShort | CsType::Char | CsType::Int
    ) {
        return Err(fail());
    }
    let count = match convert_to(&right.value, CsType::Int) {
        Ok(CsValue::Int(v)) => v,
        _ => return Err(fail()),
    };
    let value = convert_to(&left.value, shifted)?;
    Ok(match shifted {
        CsType::Int => {
            let x = int_of(&value);
            let n = (count & 31) as u32;
            CsValue::Int(if op == BinaryOp::ShiftLeft { x.wrapping_shl(n) } else { x.wrapping_shr(n) })
        }
        CsType::UInt => {
            let x = uint_of(&value);
            let n = (count & 31) as u32;
            CsValue::UInt(if op == BinaryOp::ShiftLeft { x.wrapping_shl(n) } else { x.wrapping_shr(n) })
        }
        CsType::Long => {
            let x = long_of(&value);
            let n = (count & 63) as u32;
            CsValue::Long(if op == BinaryOp::ShiftLeft { x.wrapping_shl(n) } else { x.wrapping_shr(n) })
        }
        CsType::ULong => {
            let x = ulong_of(&value);
            let n = (count & 63) as u32;
            CsValue::ULong(if op == BinaryOp::ShiftLeft { x.wrapping_shl(n) } else { x.wrapping_shr(n) })
        }
        _ => return Err(fail()),
    })
}

fn equality(op: BinaryOp, text: &'static str, left: &Operand, right: &Operand) -> PrimResult<CsValue> {
    let want_equal = op == BinaryOp::Equal;
    let equal = match (&left.value, &right.value) {
        (CsValue::String(a), CsValue::String(b)) => a == b,
        (CsValue::Bool(a), CsValue::Bool(b)) => a == b,
        _ => {
            let (a, b, common) = promote(text, left, right)?;
            return Ok(CsValue::Bool(match numeric_ordering(&a, &b, common) {
                Some(Ordering::Equal) => want_equal,
                // NaN is not equal to anything, itself included, so `!=` is true and every
                // other comparison is false.
                None => !want_equal,
                Some(_) => !want_equal,
            }));
        }
    };
    Ok(CsValue::Bool(equal == want_equal))
}

fn relational(op: BinaryOp, text: &'static str, left: &Operand, right: &Operand) -> PrimResult<CsValue> {
    let (a, b, common) = promote(text, left, right)?;
    let Some(ordering) = numeric_ordering(&a, &b, common) else {
        // Unordered: every relational operator over a NaN is false.
        return Ok(CsValue::Bool(false));
    };
    Ok(CsValue::Bool(match op {
        BinaryOp::Less => ordering == Ordering::Less,
        BinaryOp::Greater => ordering == Ordering::Greater,
        BinaryOp::LessOrEqual => ordering != Ordering::Greater,
        _ => ordering != Ordering::Less,
    }))
}

fn numeric_ordering(a: &CsValue, b: &CsValue, common: CsType) -> Option<Ordering> {
    match common {
        CsType::Float => float_of(a).partial_cmp(&float_of(b)),
        CsType::Double => double_of(a).partial_cmp(&double_of(b)),
        CsType::Decimal => Some(decimal_of(a).compare(decimal_of(b))),
        CsType::ULong => Some(ulong_of(a).cmp(&ulong_of(b))),
        _ => Some(a.as_i128()?.cmp(&b.as_i128()?)),
    }
}

/// A unary operator over a primitive.
///
/// `negate_literal` carries §12.9.3's exception: `-2147483648` is an `int`, even though
/// the literal `2147483648` on its own is a `uint`. The caller recognises the shape and
/// hands the already-negated value here, because by the time the operand is a value the
/// information is gone.
pub fn unary(op: UnaryOp, operand: &Operand) -> PrimResult<CsValue> {
    let text = op.text();
    if operand.ty() == CsType::Null {
        return Err(PrimError::NullOperand { op: text });
    }
    match op {
        UnaryOp::Not => match &operand.value {
            CsValue::Bool(b) => Ok(CsValue::Bool(!b)),
            other => Err(PrimError::NoUnaryOperator { op: text, operand: other.ty() }),
        },
        UnaryOp::Plus => {
            let ty = unary_numeric_type(text, operand.ty())?;
            convert_to(&operand.value, ty)
        }
        UnaryOp::Minus => {
            // `-uint` is `long`: `uint`'s range does not fit in `int` and negating it needs
            // a signed type that holds it. `-ulong` has no such type, and is an error.
            let ty = match unary_numeric_type(text, operand.ty())? {
                CsType::UInt => CsType::Long,
                CsType::ULong => return Err(PrimError::NoUnaryOperator { op: text, operand: CsType::ULong }),
                other => other,
            };
            Ok(match convert_to(&operand.value, ty)? {
                CsValue::Int(v) => CsValue::Int(v.wrapping_neg()),
                CsValue::Long(v) => CsValue::Long(v.wrapping_neg()),
                CsValue::Float(v) => CsValue::Float(-v),
                CsValue::Double(v) => CsValue::Double(-v),
                CsValue::Decimal(d) => CsValue::Decimal(d.negate()),
                other => return Err(PrimError::NoUnaryOperator { op: text, operand: other.ty() }),
            })
        }
        UnaryOp::Complement => {
            if !operand.ty().is_integral() {
                return Err(PrimError::NoUnaryOperator { op: text, operand: operand.ty() });
            }
            let ty = unary_numeric_type(text, operand.ty())?;
            Ok(match convert_to(&operand.value, ty)? {
                CsValue::Int(v) => CsValue::Int(!v),
                CsValue::UInt(v) => CsValue::UInt(!v),
                CsValue::Long(v) => CsValue::Long(!v),
                CsValue::ULong(v) => CsValue::ULong(!v),
                other => return Err(PrimError::NoUnaryOperator { op: text, operand: other.ty() }),
            })
        }
        // `++`/`--` mutate, and a watch expression that mutates the debuggee is exactly
        // what netcoredbg#238 is filed about. Refused, deliberately, not unimplemented.
        UnaryOp::PreIncrement | UnaryOp::PreDecrement | UnaryOp::PostIncrement | UnaryOp::PostDecrement => {
            Err(PrimError::NoUnaryOperator { op: text, operand: operand.ty() })
        }
    }
}

/// The type a `?:` takes when both branches are primitives: the one the other converts to.
/// `true ? 1 : 2m` is `decimal`, and taking the first branch's type is the mistake this
/// exists to avoid.
pub fn conditional_type(left: &Operand, right: &Operand) -> PrimResult<CsType> {
    let (lt, rt) = (left.ty(), right.ty());
    if lt == rt {
        return Ok(lt);
    }
    // `x ? "a" : null` is a string. `x ? 1 : null` is not an int: C# target-types that
    // conditional, and with no target there is no answer to give — so it hands back
    // rather than inventing `int` and being wrong about the type.
    if lt == CsType::Null {
        return if rt == CsType::String { Ok(rt) } else { Err(PrimError::Lifted) };
    }
    if rt == CsType::Null {
        return if lt == CsType::String { Ok(lt) } else { Err(PrimError::Lifted) };
    }
    branch_type(lt, left.constant.then_some(&left.value), rt, right.constant.then_some(&right.value))
        .ok_or(PrimError::NoConditionalType { left: lt, right: rt })
}

/// C#'s type for `c ? x : y` over two primitive branches of different types (section 12.18, as
/// Roslyn's `BestTypeInferrer` applies it; each row checked against the .NET 10 compiler,
/// 2026-11-02): each branch's type is a candidate, kept where **both** branches convert to it
/// -- by an implicit numeric conversion, or, for a constant (`left_constant`), C#'s constant
/// conversion (`5` fits a `uint`, `1` a `ulong`); of two kept, the one the other converts to.
/// `None` is CS0173. So `(byte)1 : (short)2` is `short`, `'a' : (ushort)4` `ushort`, `5 : 6u`
/// `uint`, `8UL : 1` `ulong`, `(byte)1 : 2` and `2 : (byte)1` `int`, and `(sbyte)1 : (byte)2`
/// no type -- where this used to promote both as a binary operator would (`int`, `int`,
/// `long`, refused, ...) until 2026-11-02.
pub fn branch_type(lt: CsType, left_constant: Option<&CsValue>, rt: CsType, right_constant: Option<&CsValue>) -> Option<CsType> {
    if lt == rt {
        return Some(lt);
    }
    let converts = |ty: CsType, constant: Option<&CsValue>, to: CsType| {
        implicit_numeric_conversion(ty, to) || constant.is_some_and(|v| constant_converts(v, to))
    };
    let kept = |to: CsType| converts(lt, left_constant, to) && converts(rt, right_constant, to);
    match (kept(lt), kept(rt)) {
        (true, true) => Some(if implicit_numeric_conversion(lt, rt) { rt } else { lt }),
        (true, false) => Some(lt),
        (false, true) => Some(rt),
        (false, false) => None,
    }
}

// Accessors used once both operands are known to be at the promoted type. They cannot fail
// by construction, so they take the value rather than an option.
fn int_of(v: &CsValue) -> i32 {
    match v {
        CsValue::Int(x) => *x,
        _ => 0,
    }
}

fn uint_of(v: &CsValue) -> u32 {
    match v {
        CsValue::UInt(x) => *x,
        _ => 0,
    }
}

fn long_of(v: &CsValue) -> i64 {
    match v {
        CsValue::Long(x) => *x,
        _ => 0,
    }
}

fn ulong_of(v: &CsValue) -> u64 {
    match v {
        CsValue::ULong(x) => *x,
        _ => 0,
    }
}

fn float_of(v: &CsValue) -> f32 {
    match v {
        CsValue::Float(x) => *x,
        _ => 0.0,
    }
}

fn double_of(v: &CsValue) -> f64 {
    match v {
        CsValue::Double(x) => *x,
        _ => 0.0,
    }
}

fn decimal_of(v: &CsValue) -> Decimal {
    match v {
        CsValue::Decimal(x) => *x,
        _ => Decimal::ZERO,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(v: CsValue) -> Operand {
        Operand::constant(v)
    }

    fn live(v: CsValue) -> Operand {
        Operand::live(v)
    }

    /// C# §10.2.3 between two types of one width: unsigned to signed is explicit (`uint` to
    /// `int`, `byte` to `sbyte`, `ushort` to `short`, `ulong` to `long`), as is `char` to
    /// `short`. Overload resolution asks this, and `1u + testClass` bound `operator +(int, T)`
    /// while the first four said yes. `char` to `ushort`, the one implicit pair of one width,
    /// and the widenings below `int` (`byte` to `short`) were answered no until 2026-11-02:
    /// `convert_to` had no such arms, the fold promoting to `int` first -- and `?:` then typed
    /// `(byte)1 : (short)2` as `int` where C# says `short`.
    #[test]
    fn one_width_unsigned_does_not_reach_signed() {
        use CsType::*;
        for (from, to) in [(UInt, Int), (Byte, SByte), (UShort, Short), (ULong, Long), (Char, Short), (Int, UInt), (SByte, Byte), (SByte, UShort), (Short, UShort), (Short, Char), (Byte, Char)] {
            assert!(!implicit_numeric_conversion(from, to), "{from:?} -> {to:?}");
        }
        for (from, to) in [(UInt, Long), (Int, Long), (UInt, ULong), (Int, Double), (Byte, Short), (SByte, Short), (Byte, UShort), (Char, UShort)] {
            assert!(implicit_numeric_conversion(from, to), "{from:?} -> {to:?}");
        }
    }

    /// The rule the whole `constant` flag exists for. Same operator, same two types, two
    /// different answers — and the corpus cannot catch this one, because every expression
    /// in it is constant on both sides.
    #[test]
    fn a_constant_operand_changes_the_type_of_the_operator() {
        let folded = binary(BinaryOp::Add, &c(CsValue::UInt(3)), &c(CsValue::Int(2))).unwrap();
        assert_eq!(folded, CsValue::UInt(5));

        // The same expression with an `int` *local* on the right is `long`: the constant
        // conversion needs a constant, and a value read out of the debuggee is not one.
        let live = binary(BinaryOp::Add, &c(CsValue::UInt(3)), &live(CsValue::Int(2))).unwrap();
        assert_eq!(live, CsValue::Long(5));

        // and a negative constant does not fit a uint, so that pair widens too
        let negative = binary(BinaryOp::Add, &c(CsValue::UInt(3)), &c(CsValue::Int(-2))).unwrap();
        assert_eq!(negative, CsValue::Long(1));
    }

    #[test]
    fn unary_promotion_is_not_the_binary_table() {
        assert_eq!(unary(UnaryOp::Minus, &c(CsValue::Byte(3))).unwrap(), CsValue::Int(-3));
        assert_eq!(unary(UnaryOp::Minus, &c(CsValue::UInt(3))).unwrap(), CsValue::Long(-3));
        assert_eq!(
            unary(UnaryOp::Minus, &c(CsValue::ULong(3))).unwrap_err().code(),
            Some("CS0023")
        );
        assert_eq!(unary(UnaryOp::Minus, &c(CsValue::Char('1' as u16))).unwrap(), CsValue::Int(-49));
    }

    /// A watch expression is not a constant expression, so it wraps where Roslyn's folding
    /// reports CS0220. This is the deliberate divergence, asserted rather than assumed.
    #[test]
    fn integral_overflow_wraps_because_a_watch_is_not_a_constant_expression() {
        let sum = binary(BinaryOp::Add, &c(CsValue::Int(i32::MAX)), &c(CsValue::Int(1))).unwrap();
        assert_eq!(sum, CsValue::Int(i32::MIN));
        assert_eq!(cast(CsType::Byte, &CsValue::Int(300)).unwrap(), CsValue::Byte(44));
    }

    #[test]
    fn a_signed_operand_and_a_ulong_are_ambiguous_rather_than_inapplicable() {
        let error = binary(BinaryOp::Add, &c(CsValue::SByte(3)), &c(CsValue::ULong(2))).unwrap_err();
        assert_eq!(error.code(), Some("CS0034"));
        assert_eq!(
            error.message(),
            "Operator '+' is ambiguous on operands of type 'sbyte' and 'ulong'"
        );
    }

    #[test]
    fn a_shift_masks_its_count_and_refuses_a_long_one() {
        assert_eq!(binary(BinaryOp::ShiftLeft, &c(CsValue::Int(1)), &c(CsValue::Int(32))).unwrap(), CsValue::Int(1));
        assert_eq!(binary(BinaryOp::ShiftLeft, &c(CsValue::Int(1)), &c(CsValue::Char('a' as u16))).unwrap(), CsValue::Int(2));
        assert_eq!(
            binary(BinaryOp::ShiftLeft, &c(CsValue::Long(3)), &c(CsValue::Long(2))).unwrap_err().code(),
            Some("CS0019")
        );
    }

    #[test]
    fn a_null_operand_concatenates_as_empty_and_compares_as_a_reference() {
        assert_eq!(
            binary(BinaryOp::Add, &live(CsValue::Null), &live(CsValue::String("test".into()))).unwrap(),
            CsValue::String("test".into())
        );
        assert_eq!(
            binary(BinaryOp::Equal, &live(CsValue::Null), &live(CsValue::Null)).unwrap(),
            CsValue::Bool(true)
        );
        assert_eq!(
            binary(BinaryOp::Equal, &live(CsValue::String("a".into())), &live(CsValue::Null)).unwrap(),
            CsValue::Bool(false)
        );
    }

    /// Two `string` variables that hold null concatenate to "" -- the operator is chosen by
    /// their type, `string` -- where the `null` literal twice has no type and stays refused.
    #[test]
    fn a_null_string_is_a_string_to_the_operators() {
        let s = Operand::null_string;
        assert_eq!(binary(BinaryOp::Add, &s(), &s()).unwrap(), CsValue::String(String::new()));
        assert_eq!(binary(BinaryOp::Equal, &s(), &s()).unwrap(), CsValue::Bool(true));
        assert_eq!(binary(BinaryOp::Equal, &s(), &c(CsValue::Null)).unwrap(), CsValue::Bool(true));
        assert_eq!(binary(BinaryOp::NotEqual, &s(), &live(CsValue::String("a".into()))).unwrap(), CsValue::Bool(true));
        assert_eq!(binary(BinaryOp::Subtract, &s(), &s()).unwrap_err().code(), Some("CS0019"));
        assert_eq!(binary(BinaryOp::Add, &c(CsValue::Null), &c(CsValue::Null)).unwrap_err(), PrimError::Lifted);
    }

    #[test]
    fn nan_is_false_under_every_comparison_but_not_equal() {
        let nan = || c(CsValue::Double(f64::NAN));
        assert_eq!(binary(BinaryOp::Equal, &nan(), &nan()).unwrap(), CsValue::Bool(false));
        assert_eq!(binary(BinaryOp::NotEqual, &nan(), &nan()).unwrap(), CsValue::Bool(true));
        assert_eq!(binary(BinaryOp::Less, &nan(), &c(CsValue::Double(1.0))).unwrap(), CsValue::Bool(false));
        assert_eq!(binary(BinaryOp::LessOrEqual, &nan(), &c(CsValue::Double(1.0))).unwrap(), CsValue::Bool(false));
    }

    #[test]
    fn an_integer_literal_takes_the_first_type_that_holds_it() {
        assert_eq!(integer_literal(1, IntSuffix::None).unwrap(), CsValue::Int(1));
        assert_eq!(integer_literal(2147483648, IntSuffix::None).unwrap(), CsValue::UInt(2147483648));
        assert_eq!(integer_literal(4294967296, IntSuffix::None).unwrap(), CsValue::Long(4294967296));
        assert_eq!(integer_literal(1, IntSuffix::U).unwrap(), CsValue::UInt(1));
        assert_eq!(integer_literal(1, IntSuffix::L).unwrap(), CsValue::Long(1));
    }

    #[test]
    fn sizeof_knows_decimal_is_sixteen() {
        assert_eq!(CsType::Decimal.size_of(), Some(16));
        assert_eq!(CsType::Bool.size_of(), Some(1));
        assert_eq!(CsType::Char.size_of(), Some(2));
        assert_eq!(CsType::String.size_of(), None);
    }
}
