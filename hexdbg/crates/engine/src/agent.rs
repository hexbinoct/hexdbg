//! The agent surface (`ROADMAP.md` section 5, Phase 4): **experimental**, every shape here
//! is open to change. Two operations a stdio-DAP wrapper cannot offer, as plain engine
//! requests a host in the same process calls (`Request::Snapshot`, `Request::Trace`), and
//! which the `hexdbg mcp` front door exposes as tools:
//!
//! * **Snapshot**: the top frames of a thread, each frame's locals expanded to a depth, as
//!   text cut to a character budget -- one call where DAP takes a request per node. It is
//!   the variables tree, read through the same `variables` path a DAP client's expansion
//!   takes, so every value is rendered by the one presentation layer (`DebuggerDisplay`,
//!   collection views, proxies where the func-eval setting allows them, refusals in the
//!   engine's own words). Nothing here renders a value; it only lays out what that path
//!   answered. A second renderer would be a second place for a wrong value to come from,
//!   and on this surface nobody reads the value before acting on it (section 5's
//!   amplification risk).
//! * **Trace**: run the program over a line, and at each hit evaluate a list of expressions
//!   and go on without a visible stop -- printf-debugging with no source edit. Each hit is
//!   a logpoint's hit (`logpoint.rs`): the same breakpoint gates (a condition first, the
//!   count only of hits that passed it), each expression evaluated by the same function a
//!   logpoint's `{hole}` is, under the session's func-eval setting, and a refusal kept as
//!   that row's cell rather than failing the trace.
//!
//! This module holds what is protocol-free and testable without a debuggee: the result
//! types, the snapshot's line layout and budget, and the table's text.

use std::time::Duration;

/// The defaults a host offers when its caller says nothing. Chosen, not measured: each is a
/// question for the user (`DESIGN.md` section 11).
pub const DEFAULT_SNAPSHOT_FRAMES: usize = 3;
pub const DEFAULT_SNAPSHOT_DEPTH: usize = 1;
/// Characters, not tokens: a token count is a property of one model's tokenizer, and a
/// character count is deterministic and roughly four to the token for this text.
pub const DEFAULT_SNAPSHOT_BUDGET: usize = 8000;
/// Below this a snapshot cannot hold its own header and truncation marker.
pub const MIN_SNAPSHOT_BUDGET: usize = 200;
/// A node's children listed in a snapshot, at most; the rest are counted, not listed.
pub const SNAPSHOT_CHILDREN: usize = 50;
/// One value's text in a snapshot, at most, in characters; the rest is counted.
pub const SNAPSHOT_VALUE_CHARS: usize = 400;
pub const DEFAULT_TRACE_MAX_HITS: usize = 100;
/// The most rows one trace collects, whatever it asks for.
pub const MAX_TRACE_HITS: usize = 10_000;
pub const DEFAULT_TRACE_TIMEOUT: Duration = Duration::from_secs(30);

/// What a trace asks for.
#[derive(Debug, Clone)]
pub struct TraceSpec {
    /// The source file, as a breakpoint names it.
    pub path: String,
    pub line: u32,
    /// Evaluated at every hit, in order, in the top frame of the thread that hit.
    pub expressions: Vec<String>,
    /// The trace ends, and the program stops, at the hit that fills this many rows.
    pub max_hits: usize,
    /// A breakpoint condition: a hit it does not hold for is no row and no count.
    pub condition: Option<String>,
    /// How long the program may run before the trace ends without filling its rows; the
    /// program is then paused.
    pub timeout: Duration,
}

/// One expression's value at one hit: the engine's rendering, or its refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cell {
    Value(String),
    Refused(String),
}

impl Cell {
    pub(crate) fn from_hole(hole: std::result::Result<String, String>) -> Self {
        match hole {
            Ok(v) => Cell::Value(v),
            Err(e) => Cell::Refused(e),
        }
    }

    /// The cell as a table shows it. A refusal is marked so it cannot read as a value: the
    /// braces a logpoint puts around one are not enough here, since an object's own
    /// rendering is `{Ns.Type}`.
    pub fn text(&self) -> String {
        match self {
            Cell::Value(v) => v.clone(),
            Cell::Refused(e) => format!("<error: {e}>"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceRow {
    /// The breakpoint's count at this hit, from 1: hits the condition passed.
    pub hit: u64,
    pub thread_id: u32,
    pub cells: Vec<Cell>,
}

/// Why a trace stopped collecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceEnd {
    /// The rows are full; the program is stopped at the hit that filled them.
    MaxHits,
    /// The program exited.
    Exited(i32),
    /// Something else stopped the program first -- another breakpoint, an exception, a
    /// pause -- and it is stopped there; the reason as a stop would name it.
    Stopped(String),
    /// The condition could not be evaluated at a hit: the program is stopped there, as a
    /// breakpoint whose condition fails stops, and this says why.
    ConditionFailed(String),
    /// The timeout passed first; the program was paused.
    TimedOut,
    /// The request was cancelled; the program was paused.
    Cancelled,
}

impl TraceEnd {
    pub fn text(&self) -> String {
        match self {
            TraceEnd::MaxHits => "max_hits reached; the program is stopped at the last hit".into(),
            TraceEnd::Exited(code) => format!("the program exited with code {code}"),
            TraceEnd::Stopped(why) => format!("the program stopped first ({why}) and is stopped there"),
            TraceEnd::ConditionFailed(why) => format!("the condition could not be evaluated; the program is stopped at that hit: {why}"),
            TraceEnd::TimedOut => "the timeout passed first; the program was paused".into(),
            TraceEnd::Cancelled => "cancelled; the program was paused".into(),
        }
    }

    /// A short machine word for it, for a structured answer.
    pub fn kind(&self) -> &'static str {
        match self {
            TraceEnd::MaxHits => "maxHits",
            TraceEnd::Exited(_) => "exited",
            TraceEnd::Stopped(_) => "stopped",
            TraceEnd::ConditionFailed(_) => "conditionFailed",
            TraceEnd::TimedOut => "timedOut",
            TraceEnd::Cancelled => "cancelled",
        }
    }
}

/// A trace's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceTable {
    /// Where the breakpoint bound: the document and line, which may be below the line asked
    /// for when that one has no code.
    pub source: String,
    pub line: u32,
    pub expressions: Vec<String>,
    pub rows: Vec<TraceRow>,
    pub end: TraceEnd,
}

impl TraceTable {
    /// The table as text a model reads: a heading line, then a pipe table, one row per hit.
    /// A `|` or a line break inside a cell is escaped, so a row is always one line.
    pub fn text(&self) -> String {
        let mut out = format!("trace {}:{} -- {} row{}; {}\n", self.source, self.line, self.rows.len(), if self.rows.len() == 1 { "" } else { "s" }, self.end.text());
        let mut header = vec!["hit".to_string(), "thread".to_string()];
        header.extend(self.expressions.iter().map(|e| escape_cell(e)));
        out.push_str(&header.join(" | "));
        out.push('\n');
        for row in &self.rows {
            let mut cells = vec![row.hit.to_string(), row.thread_id.to_string()];
            cells.extend(row.cells.iter().map(|c| escape_cell(&c.text())));
            out.push_str(&cells.join(" | "));
            out.push('\n');
        }
        out
    }
}

fn escape_cell(text: &str) -> String {
    text.replace('\\', "\\\\").replace('|', "\\|").replace('\r', "\\r").replace('\n', "\\n")
}

/// One row of the variables tree as a snapshot lays it out: `name: Type = value`, indented
/// two spaces a level. `[+]` marks a row with children not shown (the depth, or a grouping
/// node -- `Raw View`, `Static members` -- that a snapshot lists but does not open);
/// `[lazy]` a value the func-eval setting left as an offer, which an `evaluate` of the
/// expression answers.
pub fn variable_line(level: usize, name: &str, type_name: &str, value: &str, more: bool, lazy: bool) -> String {
    let mut line = "  ".repeat(level);
    line.push_str(name);
    if !type_name.is_empty() {
        line.push_str(": ");
        line.push_str(type_name);
    }
    if !value.is_empty() {
        line.push_str(" = ");
        line.push_str(&clip(value, SNAPSHOT_VALUE_CHARS));
    }
    if lazy {
        line.push_str(" [lazy]");
    } else if more {
        line.push_str(" [+]");
    }
    line
}

/// A value's text cut to `max` characters, the cut counted.
pub(crate) fn clip(text: &str, max: usize) -> String {
    let one_line = text.replace('\r', "\\r").replace('\n', "\\n");
    let count = one_line.chars().count();
    if count <= max {
        return one_line;
    }
    let kept: String = one_line.chars().take(max).collect();
    format!("{kept}... ({} more characters)", count - max)
}

/// The snapshot's text, built line by line to a character budget. Lines are taken in tree
/// order until one does not fit; from then on the snapshot is truncated, nothing more is
/// read (a read can run code in the program, which is not worth doing for text that will
/// be cut), and the text ends with a marker that says so. The marker fits inside the budget:
/// lines are dropped from the end until it does.
pub(crate) struct Budget {
    limit: usize,
    lines: Vec<String>,
    used: usize,
    truncated: bool,
}

impl Budget {
    pub(crate) fn new(limit: usize) -> Self {
        Self { limit, lines: Vec::new(), used: 0, truncated: false }
    }

    /// Add a line; false once the budget is spent, after which the caller stops reading.
    pub(crate) fn line(&mut self, text: String) -> bool {
        if self.truncated {
            return false;
        }
        let cost = text.chars().count() + 1;
        if self.used + cost > self.limit {
            self.truncated = true;
            return false;
        }
        self.used += cost;
        self.lines.push(text);
        true
    }

    pub(crate) fn full(&self) -> bool {
        self.truncated
    }

    pub(crate) fn finish(mut self) -> String {
        if self.truncated {
            let marker = format!("[truncated: the budget of {} characters is spent; ask for fewer frames, less depth or a larger budget]", self.limit);
            let cost = marker.chars().count() + 1;
            while !self.lines.is_empty() && self.used + cost > self.limit {
                let last = self.lines.pop().unwrap();
                self.used -= last.chars().count() + 1;
            }
            self.lines.push(marker);
        }
        let mut out = self.lines.join("\n");
        out.push('\n');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_is_cut_to_its_budget_with_a_marker_inside_it() {
        let mut b = Budget::new(MIN_SNAPSHOT_BUDGET);
        let mut taken = 0;
        while b.line(format!("line {taken} {}", "x".repeat(20))) {
            taken += 1;
        }
        assert!(b.full());
        let text = b.finish();
        assert!(text.chars().count() <= MIN_SNAPSHOT_BUDGET, "{} > budget:\n{text}", text.chars().count());
        assert!(text.trim_end().ends_with("or a larger budget]"), "{text}");
        assert!(text.starts_with("line 0 "));

        // Everything that fits is kept whole, with no marker.
        let mut b = Budget::new(1000);
        assert!(b.line("a".into()) && b.line("b".into()));
        assert_eq!(b.finish(), "a\nb\n");
    }

    #[test]
    fn a_variable_line_says_type_value_and_what_is_not_shown() {
        assert_eq!(variable_line(1, "order", "Agent.Order", "{Order 1}", true, false), "  order: Agent.Order = {Order 1} [+]");
        assert_eq!(variable_line(0, "Raw View", "", "", true, false), "Raw View [+]");
        assert_eq!(variable_line(2, "x", "int", "3", false, false), "    x: int = 3");
        assert_eq!(variable_line(0, "s", "", "<not evaluated>", true, true), "s = <not evaluated> [lazy]");
        let long = "y".repeat(SNAPSHOT_VALUE_CHARS + 5);
        assert!(variable_line(0, "s", "string", &long, false, false).ends_with("... (5 more characters)"));
        assert_eq!(clip("a\nb", 10), "a\\nb");
    }

    #[test]
    fn a_trace_table_is_one_line_per_hit_with_refusals_marked() {
        let table = TraceTable {
            source: "P.cs".into(),
            line: 7,
            expressions: vec!["a|b".into(), "x".into()],
            rows: vec![
                TraceRow { hit: 1, thread_id: 9, cells: vec![Cell::Value("{Ns.T}".into()), Cell::Refused("no x".into())] },
                TraceRow { hit: 2, thread_id: 9, cells: vec![Cell::Value("\"l1\nl2\"".into()), Cell::Value("3".into())] },
            ],
            end: TraceEnd::Exited(0),
        };
        assert_eq!(
            table.text(),
            "trace P.cs:7 -- 2 rows; the program exited with code 0\nhit | thread | a\\|b | x\n1 | 9 | {Ns.T} | <error: no x>\n2 | 9 | \"l1\\nl2\" | 3\n"
        );
    }
}
