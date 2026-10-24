//! Set next statement: DAP `gotoTargets` and `goto` (`ROADMAP.md` Phase 6, first item).
//!
//! A target is a statement -- a visible sequence point -- of one line in one method, named
//! by an id that stays good for the session: a code location (module, method, IL offset)
//! is durable, so the table lives on the controller, not in the stop. Moving a thread there
//! is `ICorDebugILFrame::CanSetIP` and then `SetIP` on its top frame, and the session's own
//! half -- which method may be moved within, how a stop is re-established afterwards -- is
//! in `session.rs` (`Controller::goto`).

use icordebug::com::*;
use ppdb::SequencePoint;

use crate::frames::method_display_name;
use crate::module::Modules;

/// One target `gotoTargets` handed out, as the client sees it.
#[derive(Debug, Clone)]
pub struct GotoTarget {
    pub id: u32,
    pub label: String,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// What an id names: durable across stops, so ids are stable for the session.
#[derive(Debug, Clone)]
pub(crate) struct GotoPlace {
    pub module: usize,
    pub method_token: u32,
    pub il_offset: u32,
    pub point: SequencePoint,
    /// The method, as a stack frame names it, for a refusal.
    pub method: String,
}

impl GotoPlace {
    pub fn new(modules: &Modules, module: usize, method_token: u32, point: SequencePoint) -> Self {
        let method = modules
            .get(module)
            .and_then(|m| method_display_name(&m.metadata, method_token, &[]).ok())
            .unwrap_or_else(|| format!("<method 0x{method_token:08x}>"));
        Self { module, method_token, il_offset: point.il_offset, point, method }
    }

    pub fn same_place(&self, other: &GotoPlace) -> bool {
        (self.module, self.method_token, self.il_offset) == (other.module, other.method_token, other.il_offset)
    }

    /// `line 12, column 9`, for a message.
    pub fn position(&self) -> String {
        format!("line {}, column {}", self.point.start_line, self.point.start_column)
    }

    /// What a client lists when a line has more than one target (VS Code's quick pick): the
    /// statement's own text when the source can be read and the statement is on one line,
    /// else its position; with the method when the targets offered span several.
    pub fn label(&self, source: Option<&str>, with_method: bool) -> String {
        let p = &self.point;
        let text = source.filter(|_| p.start_line == p.end_line).and_then(|text| {
            let line = text.lines().nth(p.start_line as usize - 1)?;
            let chars: Vec<char> = line.chars().collect();
            let from = (p.start_column as usize).saturating_sub(1).min(chars.len());
            let to = (p.end_column as usize).saturating_sub(1).clamp(from, chars.len());
            let statement: String = chars[from..to].iter().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
            (!statement.is_empty()).then_some(statement)
        });
        let mut label = match text {
            Some(t) if t.chars().count() > 60 => format!("{}...", t.chars().take(57).collect::<String>()),
            Some(t) => t,
            None => self.position(),
        };
        if with_method {
            label.push_str(&format!(" (in {})", self.method));
        }
        label
    }

    pub fn target(&self, id: u32, label: String) -> GotoTarget {
        let p = &self.point;
        GotoTarget { id, label, line: p.start_line, column: p.start_column as u32, end_line: p.end_line, end_column: p.end_column as u32 }
    }
}

/// Whether the cursor at `line`:`column` is inside a statement's span, its end column
/// included (a cursor just after the `;`).
pub(crate) fn covers(p: &SequencePoint, line: u32, column: u32) -> bool {
    (p.start_line, p.start_column as u32) <= (line, column) && (line, column) <= (p.end_line, p.end_column as u32)
}

/// The runtime's refusal, named and said in words. The words are corerror's own, made to
/// speak of statements and clauses rather than of `EIP`.
pub(crate) fn refusal(hr: Hresult) -> String {
    let why = match hr {
        CORDBG_E_CANT_SET_IP_INTO_FINALLY => "the target is inside a finally clause the thread is not in",
        CORDBG_E_CANT_SET_IP_OUT_OF_FINALLY => "the thread is inside a finally clause and the target is outside it",
        CORDBG_E_CANT_SET_IP_INTO_CATCH => "the target is inside a catch clause the thread is not in",
        CORDBG_E_CANT_SETIP_INTO_OR_OUT_OF_FILTER => "execution cannot be moved into or out of an exception filter",
        CORDBG_E_CANT_SET_IP_OUT_OF_FINALLY_ON_WIN64 => "the thread is inside a finally clause, and on this platform execution cannot be moved out of one",
        CORDBG_E_CANT_SET_IP_OUT_OF_CATCH_ON_WIN64 => "the thread is inside a catch clause, and on this platform execution cannot be moved out of one",
        CORDBG_E_SET_IP_NOT_ALLOWED_ON_EXCEPTION => "the thread is stopped on an exception",
        CORDBG_E_SET_IP_NOT_ALLOWED_ON_NONLEAF_FRAME => "only the innermost frame of a thread can be moved, and this method is not it",
        CORDBG_E_SET_IP_IMPOSSIBLE => "the runtime does not allow it here (the method's code has been replaced, or the code is not where the runtime can move it)",
        CORDBG_E_CODE_NOT_AVAILABLE => "the method's code is not available",
        E_INVALIDARG => "the target is outside the method's code, or the method takes variable arguments",
        _ => "the runtime refused",
    };
    let name = match hresult_name(hr) {
        Some(name) => format!("{name} (0x{:08X})", hr as u32),
        None => format!("0x{:08X}", hr as u32),
    };
    format!("{name}: {why}")
}

/// A success the runtime qualifies (`CanSetIP` answers it, and `SetIP` then moves the
/// thread): said once in the console, since `goto` has no warning of its own to carry it.
pub(crate) fn advisory(hr: Hresult) -> Option<String> {
    let why = match hr {
        CORDBG_S_BAD_START_SEQUENCE_POINT => "the thread was not stopped at a statement boundary, so whatever the statement it was in had computed so far is dropped",
        CORDBG_S_BAD_END_SEQUENCE_POINT => "the target is not a statement boundary the runtime knows, so the move may start part-way through a statement",
        _ => return None,
    };
    Some(format!("Set next statement: the runtime moved the thread but advised {} (0x{:08X}): {why}.\n", hresult_name(hr).unwrap_or("?"), hr as u32))
}
