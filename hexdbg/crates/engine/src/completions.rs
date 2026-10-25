//! DAP `completions` (`supportsCompletionsRequest`, ROADMAP §4A "Autocomplete"; 2026-10-24):
//! what a watch or the Debug Console can complete at the cursor. **Nothing runs in the program
//! to answer it** -- a completion is asked on every keystroke, so it is the most implicit read
//! there is: the receiver before a `.` is read as a value the program holds (never a call, in
//! any mode), and a receiver that would need one completes nothing rather than run it.
//!
//! What is offered, by C#'s member lookup, from metadata alone:
//! * after `expr.`: the instance fields, properties and methods of the receiver's runtime
//!   type and its bases (an auto-property's backing field under the property's name, once);
//! * after `Type.` (a type by its full name or relative to the frame's namespace): its static
//!   fields, properties and methods;
//! * with no `.`: the frame's locals and arguments (`this` included), `this`'s instance
//!   members, and the frame's class's statics.
//!
//! Compiler-generated members (`<...>`), accessors (`get_X`, `set_X`), operators and
//! constructors are not offered: none can be written as a name.

use std::collections::BTreeMap;

use icordebug::*;

use crate::module::{Module, Modules};
use crate::values;

/// One completion: DAP's `CompletionItem` -- the text, its kind (`variable`, `field`,
/// `property`, `method`, `class`), and the span of the request's text it replaces (the
/// identifier being typed), 0-based in characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub kind: &'static str,
    pub start: u32,
    pub length: u32,
}

/// What the cursor is completing: the receiver expression before a `.` (if any), the
/// identifier prefix typed so far, and where that prefix starts (a character index).
pub(crate) struct Cursor {
    pub receiver: Option<String>,
    pub prefix: String,
    pub start: usize,
}

/// Read the text up to the cursor (`column`, 1-based in characters, as DAP's default
/// `columnsStartAt1` has it) into what is being completed.
pub(crate) fn cursor(text: &str, column: usize) -> Cursor {
    let chars: Vec<char> = text.chars().collect();
    let end = column.saturating_sub(1).min(chars.len());
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut start = end;
    while start > 0 && is_ident(chars[start - 1]) {
        start -= 1;
    }
    let prefix: String = chars[start..end].iter().collect();
    if start == 0 || chars[start - 1] != '.' {
        return Cursor { receiver: None, prefix, start };
    }
    // The receiver: back from the `.` over identifiers, dots and balanced brackets, to the
    // first character at depth 0 that cannot be part of a member-access chain.
    let dot = start - 1;
    let mut i = dot;
    let mut depth = 0i32;
    while i > 0 {
        let c = chars[i - 1];
        match c {
            ')' | ']' => depth += 1,
            '(' | '[' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            c if is_ident(c) || c == '.' => {}
            _ => break,
        }
        i -= 1;
    }
    let receiver: String = chars[i..dot].iter().collect();
    let receiver = receiver.trim().to_string();
    Cursor { receiver: (!receiver.is_empty()).then_some(receiver), prefix, start }
}

/// Which members of a type a completion lists.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Members {
    Instance,
    Static,
}

/// The members of `ty` and its bases a completion lists, by name, each with its kind.
pub(crate) fn members_of_type(ty: &ComPtr<ICorDebugType>, which: Members, modules: &Modules, out: &mut BTreeMap<String, &'static str>) {
    let Ok(chain) = values::hierarchy(ty, modules) else { return };
    for (_, _, module_idx, td) in chain {
        if let Some(module) = modules.get(module_idx) {
            members_of_type_def(module, td, which, out);
        }
    }
}

/// The members one type definition declares.
pub(crate) fn members_of_type_def(module: &Module, td: u32, which: Members, out: &mut BTreeMap<String, &'static str>) {
    const STATIC: u32 = 0x0010;
    const SPECIAL_NAME: u32 = 0x0800;
    let wanted = |attrs: u32| (attrs & STATIC != 0) == (which == Members::Static);
    let meta = &module.metadata;
    for fd in meta.enum_fields(td).unwrap_or_default() {
        let Ok(f) = meta.field_props(fd) else { continue };
        // A literal (`const`) is static in metadata.
        if !wanted(f.attrs) {
            continue;
        }
        let name = values::display_field_name(&f.name);
        if name.contains('<') || name == "value__" {
            continue;
        }
        let kind = if name != f.name { "property" } else { "field" };
        out.entry(name).or_insert(kind);
    }
    for pd in meta.enum_properties(td).unwrap_or_default() {
        let Ok(p) = meta.property_props(pd) else { continue };
        let accessor = p.getter.or(p.setter);
        let Some(attrs) = accessor.and_then(|m| meta.method_props(m).ok()).map(|m| m.attrs) else { continue };
        if !wanted(attrs) || p.name.contains('<') || p.name.contains('.') {
            continue;
        }
        out.insert(p.name, "property");
    }
    for md in meta.enum_methods(td).unwrap_or_default() {
        let Ok(m) = meta.method_props(md) else { continue };
        if !wanted(m.attrs) || m.attrs & SPECIAL_NAME != 0 || m.name.contains('<') || m.name.contains('.') || m.name.starts_with('.') {
            continue;
        }
        out.entry(m.name).or_insert("method");
    }
}

/// The items for `names`, filtered by the prefix (case-insensitively, as an editor filters)
/// and placed over it.
pub(crate) fn items(names: BTreeMap<String, &'static str>, cursor: &Cursor) -> Vec<CompletionItem> {
    let prefix = cursor.prefix.to_lowercase();
    names
        .into_iter()
        .filter(|(name, _)| name.to_lowercase().starts_with(&prefix))
        .map(|(label, kind)| CompletionItem { label, kind, start: cursor.start as u32, length: cursor.prefix.chars().count() as u32 })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> (Option<String>, String, usize) {
        let c = cursor(text, text.chars().count() + 1);
        (c.receiver, c.prefix, c.start)
    }

    #[test]
    fn the_cursor_splits_receiver_and_prefix() {
        assert_eq!(read("cou"), (None, "cou".into(), 0));
        assert_eq!(read("people.Fi"), (Some("people".into()), "Fi".into(), 7));
        assert_eq!(read("people."), (Some("people".into()), String::new(), 7));
        assert_eq!(read("a + people[1].Na"), (Some("people[1]".into()), "Na".into(), 14));
        assert_eq!(read("Math.Max(a, b).To"), (Some("Math.Max(a, b)".into()), "To".into(), 15));
        assert_eq!(read("x == y.z"), (Some("y".into()), "z".into(), 7));
        assert_eq!(read(""), (None, String::new(), 0));
        // A cursor before the end completes what is before it.
        let c = cursor("people.Na + 1", 10);
        assert_eq!((c.receiver.as_deref(), c.prefix.as_str()), (Some("people"), "Na"));
    }
}
