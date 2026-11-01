use std::fmt;

use icordebug::{ComError, ComPtr, ICorDebugValue};

#[derive(Debug)]
pub enum Error {
    Com(ComError),
    Io(std::io::Error),
    Pdb(ppdb::Error),
    /// The request does not make sense in the session's current state.
    State(String),
    /// The request is understood and deliberately not implemented yet. The message says
    /// what is and is not supported so a client (or an agent) can tell the two apart.
    Unsupported(String),
    /// A user-facing failure: the expression did not resolve, the value cannot be read.
    Message(String),
    Timeout(&'static str),
    /// Not a refusal: the expression ran -- interpreted, or by a call made in the program --
    /// and the program's semantics raised. `EVALUATOR.md` section 8 question 4: a refusal says
    /// why this evaluator will not or cannot answer; a throw *is* the answer, and a surface
    /// that shows values shows it as one (vsdbg's shape: `success: true`, the expression and
    /// the exception's type named, `presentationHint.attributes: ["failedEvaluation"]`).
    /// `Display` is the sentence the refusal shape carried, so every surface that renders
    /// an error inline -- a breakpoint condition's message, a `DebuggerDisplay` fragment, a
    /// row that cannot be read -- reads exactly as it did.
    Thrown(Box<Thrown>),
    /// Not an error: a computed result (`array.Length`) that has no live value handle.
    /// The session turns it into a plain variable.
    Synthetic { value: String, type_name: String },
    /// Not an error either: a struct copy the evaluation computed (`byName["unit"]`), which
    /// has fields and no live value handle (`values::StructCopy`).
    Copy(crate::values::StructCopy),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Com(e) => write!(f, "{e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Pdb(e) => write!(f, "{e}"),
            Error::State(s) | Error::Unsupported(s) | Error::Message(s) => f.write_str(s),
            Error::Timeout(what) => write!(f, "timed out waiting for {what}"),
            Error::Synthetic { value, .. } => f.write_str(value),
            Error::Thrown(t) => f.write_str(&t.sentence),
            Error::Copy(copy) => f.write_str(&copy.text()),
        }
    }
}

impl std::error::Error for Error {}

/// What an evaluation that threw carries to the surface that presents it.
#[derive(Debug, Clone)]
pub struct Thrown {
    /// The exception's full type name: `System.InvalidCastException`.
    pub type_name: String,
    /// The sentence this throw read as while it was presented as a refusal ("'P' is not
    /// evaluated: the getter threw System.InvalidCastException"). [`Error`]'s `Display`.
    pub sentence: String,
    /// The exception object, where the program holds one: what a call made in the program
    /// threw, rethrown through the interpreter. `None` for an exception the interpreter or
    /// the engine raised itself -- a null dereference, a division by zero, an inexact
    /// unbox -- which was never allocated in the program, so there is nothing to open.
    pub exception: Option<ComPtr<ICorDebugValue>>,
}

/// Two throws are the same answer when they name the same exception and read the same; the
/// object is the program's and is not compared.
impl PartialEq for Thrown {
    fn eq(&self, other: &Thrown) -> bool {
        self.type_name == other.type_name && self.sentence == other.sentence
    }
}

impl Thrown {
    /// vsdbg's result text for a throw (measured for netcoredbg#239, `EVALUATOR.md`
    /// section 8 question 4): the expression as the user wrote it, and the exception's type.
    pub fn result_text(&self, expression: &str) -> String {
        format!("'{expression}' threw an exception of type '{}'", self.type_name)
    }

    /// The `type` a throw reads as (the user's decision of 2026-10-31): Visual Studio's, the
    /// expression's declared type and then the exception's in braces, `int {System.Exception}`
    /// -- vsdbg's own answer for `Bcd(5,6)` on the wire (netcoredbg#239) and Roslyn's
    /// `ResultProvider.GetTypeName`, which writes `"{0} {{{1}}}"` of the declared and the
    /// runtime type whenever the two names differ, a nullable declared type included when the
    /// evaluation threw, and the declared type alone for a pointer. Where the declared type is
    /// not known, the exception's alone, as before.
    ///
    /// The session's `throwTypeFormat: "thrown"` (2026-11-01) writes the exception's type
    /// alone wherever: [`Thrown::type_text_as`].
    pub fn type_text(&self, declared: Option<&str>) -> String {
        self.type_text_as(crate::settings::preferences(|p| p.throw_type_format), declared)
    }

    /// [`Thrown::type_text`] in the format given.
    pub fn type_text_as(&self, format: crate::settings::ThrowTypeFormat, declared: Option<&str>) -> String {
        if format == crate::settings::ThrowTypeFormat::Thrown {
            return self.type_name.clone();
        }
        match declared {
            Some(declared) if !declared.is_empty() && declared != self.type_name && !declared.ends_with('*') => format!("{declared} {{{}}}", self.type_name),
            Some(declared) if !declared.is_empty() => declared.to_string(),
            _ => self.type_name.clone(),
        }
    }
}

impl Error {
    /// A throw (see [`Error::Thrown`]).
    pub fn thrown(type_name: impl Into<String>, sentence: impl Into<String>, exception: Option<ComPtr<ICorDebugValue>>) -> Error {
        Error::Thrown(Box::new(Thrown { type_name: type_name.into(), sentence: sentence.into(), exception }))
    }

    /// The runtime's `InvalidOperationException` for `Nullable<T>.Value` with no value
    /// (`SR.InvalidOperation_NoValue`), as the fold's `PrimError::NoValue` raises it.
    pub fn no_value() -> Error {
        Error::thrown("System.InvalidOperationException", "Nullable object must have a value.", None)
    }

    /// The program's own `NullReferenceException`, raised by a read through a null that
    /// the program's code would have made too (a member, an element, a call's receiver).
    pub fn null_reference() -> Error {
        Error::thrown("System.NullReferenceException", crate::values::NULL_REFERENCE, None)
    }
}

impl From<ComError> for Error {
    fn from(e: ComError) -> Self {
        Error::Com(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<ppdb::Error> for Error {
    fn from(e: ppdb::Error) -> Self {
        Error::Pdb(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn msg<T>(s: impl Into<String>) -> Result<T> {
    Err(Error::Message(s.into()))
}

#[cfg(test)]
mod tests {
    use super::Thrown;

    fn thrown(type_name: &str) -> Thrown {
        Thrown { type_name: type_name.into(), sentence: String::new(), exception: None }
    }

    /// Roslyn's `ResultProvider.GetTypeName` for a value that threw: `declared {runtime}` where
    /// the two names differ, the declared alone where they are the same and for a pointer, and
    /// (hexdbg's own rule) the exception's alone where no declared type is known. vsdbg's wire
    /// answer for `Bcd(5,6)` is `int {System.Exception}` (netcoredbg#239).
    #[test]
    fn a_throws_type_is_the_declared_type_then_the_exceptions() {
        let e = thrown("System.Exception");
        assert_eq!(e.type_text(Some("int")), "int {System.Exception}");
        assert_eq!(e.type_text(Some("int?")), "int? {System.Exception}");
        assert_eq!(e.type_text(Some("System.Exception")), "System.Exception");
        assert_eq!(e.type_text(Some("int*")), "int*");
        assert_eq!(e.type_text(None), "System.Exception");
        assert_eq!(e.type_text(Some("")), "System.Exception");
    }

    /// `throwTypeFormat: "thrown"`: the exception's type alone, whatever is declared.
    #[test]
    fn the_thrown_format_is_the_exceptions_type_alone() {
        use crate::settings::ThrowTypeFormat;
        let e = thrown("System.DivideByZeroException");
        assert_eq!(e.type_text_as(ThrowTypeFormat::Thrown, Some("int")), "System.DivideByZeroException");
        assert_eq!(e.type_text_as(ThrowTypeFormat::Thrown, Some("int*")), "System.DivideByZeroException");
        assert_eq!(e.type_text_as(ThrowTypeFormat::Thrown, None), "System.DivideByZeroException");
        assert_eq!(e.type_text_as(ThrowTypeFormat::DeclaredAndThrown, Some("int")), "int {System.DivideByZeroException}");
    }
}
