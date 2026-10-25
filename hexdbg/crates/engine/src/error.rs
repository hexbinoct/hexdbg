use std::fmt;

use icordebug::ComError;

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
            Error::Copy(copy) => f.write_str(&copy.text()),
        }
    }
}

impl std::error::Error for Error {}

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
