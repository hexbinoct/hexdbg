//! `[DebuggerBrowsable]`: ROADMAP §4C's second presentation attribute, and the one that
//! decides *which children a value has* rather than what its summary says.
//!
//! Three states. `Never` hides the member; `Collapsed` is the default and changes nothing;
//! `RootHidden` drops the member itself and gives its children to the parent, which is how
//! a wrapper around an array reads as the array. (`DebuggerBrowsableState` once had
//! `Expanded = 1`; it is gone from the .NET enum and is treated as `Collapsed`.)
//!
//! Measured against both oracles before it was written
//! (`difftest/scenarios/members.json`, `difftest/README.md` "`DebuggerBrowsable` and
//! `DebuggerTypeProxy`"): **netcoredbg honours the attribute on a property and not on a
//! field**, so its recorded baseline of "honours none of the three" is true of `Bag.Hidden`
//! and not of a `Never` property; sharpdbg honours it on both, and lifts a `RootHidden`
//! array but not a `RootHidden` object.
//!
//! ## The auto-property trap
//!
//! **The C# compiler emits `[DebuggerBrowsable(Never)]` on the backing field of every
//! auto-property.** It means "do not show the raw field beside the property"; an engine
//! that lists fields and hides `Never` ones without knowing that deletes every
//! auto-property from its own output. hexdbg lists the backing field *as* the property
//! (`values::display_field_name` renames `<Amount>k__BackingField` to `Amount`), so for a
//! backing field it reads the attribute the author wrote **on the property** and ignores
//! the compiler's on the field. That is both halves of the rule: `Auto.Value` stays
//! visible, and a `Never` the author put on an auto-property is honoured.
//!
//! ## The compiler's own fields
//!
//! Every other field whose name the compiler invented is hidden as if it were `Never`
//! ([`is_generated_name`]; decided by the user 2026-10-31, "as netcoredbg does"): an
//! iterator's or async method's state machine shows its parameters and its explicit
//! `Current` properties, not `<>1__state`, `<>2__current`, `<>4__this` or a hoisted
//! `<i>5__1`; a closure's display class shows the captured locals of its own scope, not
//! `<>4__this` or the `CS$<>8__locals1` link to the scope outside it; the lambda cache
//! `<>c` has nothing to show and is not expandable. A *frame* of such a method is another
//! matter, and unchanged: `frames.rs` reads the raw fields and presents `<>4__this` as
//! `this`, a hoisted local under its own name and a display class's captures as locals.
//! What this loses, and why it was taken anyway, is in `difftest/README.md`, "The
//! compiler's own fields".

use crate::module::Module;

const ATTRIBUTE: &str = "System.Diagnostics.DebuggerBrowsableAttribute";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browsable {
    Never,
    Collapsed,
    RootHidden,
}

/// The state governing a field, following the auto-property rule above. `None` is the
/// default, which is `Collapsed`.
///
/// A field the compiler named for itself ([`is_generated_name`]) is `Never` whatever its
/// attributes say: the user's decision of 2026-10-31, "as netcoredbg does". Every walk that
/// lists a type's fields or counts them for `namedVariables` asks this, so the hiding and
/// the hint cannot disagree.
pub fn for_field(module: &Module, declaring: u32, field_token: u32, display_name: &str, raw_name: &str) -> Option<Browsable> {
    let meta = &module.metadata;
    if is_backing_field(raw_name) {
        // The compiler's own Never on the field says "show the property, not me", and the
        // property is what this engine is showing. The author's intent, if any, is on the
        // property.
        let property = meta.find_property(declaring, display_name)?;
        return meta.custom_attribute(property, ATTRIBUTE).as_deref().and_then(parse_blob);
    }
    if hides_generated(raw_name) {
        return Some(Browsable::Never);
    }
    meta.custom_attribute(field_token, ATTRIBUTE).as_deref().and_then(parse_blob)
}

/// A name Roslyn invented for a field of its own, which no C# identifier can spell: one that
/// begins with `<` (GeneratedNames.cs: `<>1__state`, `<>2__current`, `<>l__initialThreadId`,
/// `<>3__limit`, `<>4__this`, a hoisted `<i>5__1`, an anonymous type's `<Name>i__Field`, a
/// primary constructor's `<seed>P`, the lambda cache's `<>9` and `<>9__0_0`) or with `CS$<`
/// (a display class's link to an outer scope's, `CS$<>8__locals1`). netcoredbg's test,
/// verbatim (`IsSynthesizedLocalName`, src/debugger/evaluator.cpp), which sharpdbg copies
/// (`IsCompilerGeneratedFieldName`) and which Roslyn's own result provider -- Visual
/// Studio's -- makes broader still (`GeneratedMetadataNames.IsCompilerGenerated`: a leading
/// `<` or any `$`).
///
/// An auto-property's `<X>k__BackingField` matches too, and is the one generated field this
/// engine still lists: as the property `X` it stands for ([`for_field`] reads it first).
/// The test is on the field's own name only: a field the user named whose *type* the
/// compiler made (a fixed buffer `Data` of `<Data>e__FixedBuffer`) is the user's.
pub fn is_generated_name(raw_name: &str) -> bool {
    (raw_name.len() > 1 && raw_name.starts_with('<')) || (raw_name.len() > 4 && raw_name.starts_with("CS$<"))
}

/// Whether an expansion leaves this field out as the compiler's own: [`is_generated_name`],
/// unless the session's `showCompilerGeneratedMembers` (2026-11-01; default false, decision
/// (e)) lists them again. Shown, each is under its raw name -- `<i>5__1`, not `i` -- the
/// expansion before (e), word for word: sharpdbg renames a hoisted local where it lists one,
/// but two loops' `<i>5__1` and `<i>5__2` would then be two rows named `i`, and the raw
/// structure is what a developer who asks for these fields is asking to see. Inside the
/// method, a frame shows hoisted locals by their own names either way (`frames.rs`).
pub fn hides_generated(raw_name: &str) -> bool {
    is_generated_name(raw_name) && !crate::settings::preferences(|p| p.show_compiler_generated_members)
}

/// The state governing a *property* row, read straight off the property token.
///
/// M2b needs this and `for_field`'s auto-property path is not a substitute, though it
/// reads the same attribute from the same place. The two arrive at a `Never` property by
/// opposite routes and both have to work: an auto-property is hidden by not listing its
/// backing field, and a computed property has no field to not list, so it is hidden here.
///
/// Getting this wrong is worse than it sounds, and the suite caught it: a `Never`
/// auto-property was correctly dropped from the field walk, which left its name absent
/// from the "already shown" set, which then let the property walk put it straight back.
/// The attribute was honoured and the member appeared anyway.
pub fn for_property(module: &Module, property_token: u32) -> Option<Browsable> {
    module.metadata.custom_attribute(property_token, ATTRIBUTE).as_deref().and_then(parse_blob)
}

fn is_backing_field(raw_name: &str) -> bool {
    raw_name.starts_with('<') && raw_name.ends_with(">k__BackingField")
}

/// A custom attribute blob (ECMA-335 II.23.3): the prolog, then the state as its
/// underlying `int32`.
fn parse_blob(blob: &[u8]) -> Option<Browsable> {
    if blob.len() < 6 || u16::from_le_bytes([blob[0], blob[1]]) != 0x0001 {
        return None;
    }
    match i32::from_le_bytes([blob[2], blob[3], blob[4], blob[5]]) {
        0 => Some(Browsable::Never),
        3 => Some(Browsable::RootHidden),
        _ => Some(Browsable::Collapsed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_state_from_a_blob() {
        assert_eq!(parse_blob(&[0x01, 0x00, 0, 0, 0, 0, 0x00, 0x00]), Some(Browsable::Never));
        assert_eq!(parse_blob(&[0x01, 0x00, 2, 0, 0, 0, 0x00, 0x00]), Some(Browsable::Collapsed));
        assert_eq!(parse_blob(&[0x01, 0x00, 3, 0, 0, 0, 0x00, 0x00]), Some(Browsable::RootHidden));
        // Expanded = 1 is gone from the .NET enum; anything unknown is the default.
        assert_eq!(parse_blob(&[0x01, 0x00, 1, 0, 0, 0, 0x00, 0x00]), Some(Browsable::Collapsed));
    }

    #[test]
    fn a_short_or_unprefixed_blob_is_not_a_state() {
        assert_eq!(parse_blob(&[0x01, 0x00, 0, 0]), None);
        assert_eq!(parse_blob(&[0x02, 0x00, 0, 0, 0, 0]), None);
    }

    #[test]
    fn only_a_compiler_backing_field_defers_to_its_property() {
        assert!(is_backing_field("<Amount>k__BackingField"));
        assert!(!is_backing_field("Amount"));
        assert!(!is_backing_field("_amount"));
        assert!(!is_backing_field("<Amount>"));
    }

    #[test]
    fn the_compilers_names_are_recognised_by_their_first_characters() {
        for name in ["<>1__state", "<>2__current", "<>l__initialThreadId", "<>3__limit", "<>4__this", "<i>5__1", "<Name>i__Field", "<seed>P", "<>9", "<>9__0_0", "CS$<>8__locals1", "<Amount>k__BackingField"] {
            assert!(is_generated_name(name), "{name}");
        }
        // The user's names, a fixed buffer's among them (its *type* is `<Data>e__FixedBuffer`),
        // and the one-character and `CS$` prefixes netcoredbg's test also lets through.
        for name in ["limit", "Data", "FixedElementField", "_items", "value__", "<", "CS$<", "CS$x"] {
            assert!(!is_generated_name(name), "{name}");
        }
    }
}
