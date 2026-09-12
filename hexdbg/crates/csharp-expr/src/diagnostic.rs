//! What the parser says when it will not accept something.
//!
//! A diagnostic carries a span and a sentence, because the recorded failure mode this
//! project exists to avoid is `error: 0x80070057` — netcoredbg#240, 28 of 30 failed
//! evaluates with no diagnostic at all, and the worst answer a debugger can hand an agent.
//! Roslyn's CS number is carried where we know it, so a message can be compared with the
//! compiler's own, but the sentence is ours: a debugger explaining a watch expression is
//! not a compiler explaining a source file, and netcoredbg leaking `error CS1519: Invalid
//! token '' in class, struct, or interface member declaration` for a watch is the recorded
//! example of what that looks like when it goes wrong.

use crate::span::Span;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: DiagnosticKind,
    pub span: Span,
    pub message: String,
    /// The Roslyn error code this corresponds to, where there is one: `1002` for CS1002.
    pub cs_code: Option<u16>,
}

impl Diagnostic {
    pub fn error(span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic { kind: DiagnosticKind::Error, span, message: message.into(), cs_code: None }
    }

    pub fn unsupported(span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            kind: DiagnosticKind::Unsupported,
            span,
            message: message.into(),
            cs_code: None,
        }
    }

    pub fn with_cs(mut self, code: u16) -> Diagnostic {
        self.cs_code = Some(code);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticKind {
    /// The text is not a C# expression. Roslyn would refuse it too.
    Error,
    /// The text is a C# expression this parser does not accept — a query expression, a
    /// statement. Kept distinct from `Error` because the two deserve different sentences:
    /// one is the user's mistake, the other is ours.
    Unsupported,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
