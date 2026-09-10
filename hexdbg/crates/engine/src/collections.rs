//! Collection views: ROADMAP §4C's "collection & dictionary summaries", the presentation
//! that makes a `List<T>` read as its elements instead of as `_items` / `_size` /
//! `_version`, with the raw expansion still reachable under a `Raw View` node.
//!
//! ## Why this is a table and not a mechanism
//!
//! The .NET mechanism for this is `[DebuggerTypeProxy]`, which the BCL puts on all of
//! these types: `List<T>` carries `ICollectionDebugView<T>`, `Dictionary<K,V>` carries
//! `IDictionaryDebugView<K,V>`. **A proxy's members are computed by user code**, so
//! honouring the attribute means constructing the proxy in the debuggee and reading it —
//! a func-eval, which is Phase 3. That was measured on 2026-09-05 and recorded
//! (`difftest/README.md` "`DebuggerBrowsable` and `DebuggerTypeProxy`"); it is why
//! sharpdbg, which has an IL interpreter, views every collection here including the
//! tree-backed ones, and this table views only the ones whose elements can be read
//! straight out of their fields.
//!
//! So this is a **deliberate stopgap for known layouts**, not a general rule, and Phase 3
//! replaces it. Two things follow, and both are load-bearing:
//!
//! * **A layout that does not match falls back to the raw expansion.** Every field named
//!   here is looked up by name and type at read time; if one is missing or has the wrong
//!   shape the value is presented exactly as it is today. A future BCL that moves a field
//!   degrades to the old behaviour rather than reporting confident nonsense.
//! * **Recognition is by type identity, never by duck-typing.** A user type with an
//!   `_items` field is not a `List<T>`, and guessing from field names would silently
//!   mispresent it.
//!
//! ## The layouts, measured rather than remembered
//!
//! Read off netcoredbg's raw expansion of `corpus/Views` on this runtime
//! (`difftest/README.md` "Collection views"), because two of them are not what one would
//! write from memory:
//!
//! * `Dictionary<K,V>.Entry` spells its fields **lowercase** — `hashCode` (uint), `next`,
//!   `key`, `value` — and `HashSet<T>.Entry` spells the same idea **capitalised**, with a
//!   differently-signed hash: `HashCode` (int), `Next`, `Value`.
//! * `Queue<T>` is a circular buffer, so its backing array in order is not its contents in
//!   order, and `Stack<T>` enumerates the reverse of its array.
//! * `SortedList<K,V>` (added 2026-09-10) is two arrays in step, `keys` and `values` — no
//!   underscore, unlike `_size` beside them — and a removal shifts both down but clears
//!   only the reference-typed one, so past `_size` a value-typed `values` slot still holds
//!   the element that was shifted out of it, against a null key.
//!
//! Each of those is a case where reading the backing store naively produces a plausible
//! wrong answer rather than an obvious failure, which is why `corpus/Views` has a local
//! for every one of them.

/// Where a known collection keeps its elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// The first `count` elements of `array`, in order. `List<T>`.
    Prefix { array: &'static str, count: &'static str },
    /// The first `count` elements of `array`, last one first. `Stack<T>`.
    Reversed { array: &'static str, count: &'static str },
    /// `count` elements of `array` starting at `head` and wrapping. `Queue<T>`.
    Ring { array: &'static str, head: &'static str, count: &'static str },
    /// The live entries of `entries`, a slot being live when its `next` is not a free-list
    /// link. `HashSet<T>` and `Dictionary<K,V>`, which spell the same three fields
    /// differently; `key` is `None` for the set, which has only a value.
    ///
    /// `used` is how far into the array anything has ever been written and `free` how many
    /// of those slots are holes, so the element count is their difference and costs two
    /// field reads. Only *finding* an element needs the walk over `next`, and that happens
    /// on expansion, over a window — a summary line must not cost a round trip per entry.
    Entries {
        entries: &'static str,
        used: &'static str,
        free: &'static str,
        next: &'static str,
        key: Option<&'static str>,
        value: &'static str,
    },
    /// The first `count` pairs of two arrays kept in step and in key order: `keys[i]` and
    /// `values[i]` are one element. `SortedList<K,V>`. Presented as a dictionary is, each
    /// child named by its key; there are no holes, a removal shifting both arrays down,
    /// but the slots past `count` are stale (`parallel_index`).
    Parallel { keys: &'static str, values: &'static str, count: &'static str },
    /// Not a collection itself: `field` holds the one being presented. `Collection<T>`,
    /// which `ObservableCollection<T>` derives from, wraps a `List<T>` in `items`.
    Delegated { field: &'static str },
}

/// The layout for a type, by its metadata name (`Ns.Type` with the arity backtick), or
/// `None` for a type this does not know — which is not a failure but the fallback: it is
/// presented raw, as everything was before this existed.
///
/// `LinkedList<T>`, `SortedDictionary<K,V>` and `SortedSet<T>` are deliberately absent.
/// They are node- and tree-backed, so presenting them means walking a structure rather
/// than reading a field, and doing that here would be re-implementing the BCL rather than
/// reading it. `corpus/Views` carries one of each so the fallback is measured and not
/// assumed.
pub fn layout_for(full_name: &str) -> Option<Layout> {
    Some(match full_name {
        "System.Collections.Generic.List`1" => Layout::Prefix { array: "_items", count: "_size" },
        "System.Collections.Generic.Stack`1" => Layout::Reversed { array: "_array", count: "_size" },
        "System.Collections.Generic.Queue`1" => Layout::Ring { array: "_array", head: "_head", count: "_size" },
        "System.Collections.Generic.HashSet`1" => Layout::Entries {
            entries: "_entries",
            used: "_count",
            free: "_freeCount",
            next: "Next",
            key: None,
            value: "Value",
        },
        "System.Collections.Generic.Dictionary`2" => Layout::Entries {
            entries: "_entries",
            used: "_count",
            free: "_freeCount",
            next: "next",
            key: Some("key"),
            value: "value",
        },
        "System.Collections.Generic.SortedList`2" => Layout::Parallel { keys: "keys", values: "values", count: "_size" },
        "System.Collections.ObjectModel.Collection`1" => Layout::Delegated { field: "items" },
        "System.Collections.ObjectModel.ReadOnlyCollection`1" => Layout::Delegated { field: "list" },
        _ => return None,
    })
}

/// A live entry's `next` is either -1, the end of its collision chain, or the index of the
/// next entry in it. A freed one holds a free-list link instead: `StartOfFreeList - freeList`,
/// where `StartOfFreeList` is -3 and `freeList` is **-1 when nothing has been freed yet**.
///
/// **So the first removal writes -2, not -3** — measured, on `corpus/Views`'s `dict` and
/// `set`, after writing this the other way round first. Reading `StartOfFreeList` as the
/// boundary lets the first hole in a collection through, and it is a plausible-looking
/// hole: `Dictionary.Remove` clears a reference key, so the entry reads as a real element
/// with a null key and the *removed* value. The rule below is the one the BCL's own
/// enumerator uses, and the only safe one.
const END_OF_CHAIN: i32 = -1;

/// True when the slot holds an element rather than a hole left by a removal.
pub fn is_live(next: i32) -> bool {
    next >= END_OF_CHAIN
}

/// Whether `c[i]` in C# means "the element at position `i`" for this layout, which decides
/// whether the evaluator may answer an integer index out of the view instead of refusing it
/// as a func-eval.
///
/// **Only `List<T>` and the `Collection<T>` wrappers**, whose indexer is declared
/// `this[int index]` and is positional. Everything else would be inventing a language
/// semantic that does not exist:
///
/// * `Dictionary<K,V>`'s indexer is `this[TKey]`, so `d[0]` on a `Dictionary<int, string>`
///   is a **lookup of the key 0**, not the first entry. Answering it positionally would be
///   wrong in the quietest possible way — a plausible value from the wrong place — and the
///   two coincide often enough in a corpus to hide it. `SortedList<K,V>` is the same
///   indexer over a layout that *is* positional underneath, which makes the wrong answer
///   there even more plausible.
/// * `Stack<T>`, `Queue<T>` and `HashSet<T>` have **no indexer at all**, so `s[0]` is not a
///   C# expression and the honest answer is the refusal.
///
/// The view still *presents* all of them as `[0]`, `[1]`, … because that is a presentation
/// of position, and `setVariable` addresses those children by name through
/// `values::view_child_source`. Presentation and expression syntax are different questions.
pub fn indexes_by_position(layout: Layout) -> bool {
    matches!(layout, Layout::Prefix { .. })
}

/// How many of the used slots hold an element: the count a summary line reports, without
/// reading a single entry. `None` when the two fields cannot both be believed — a negative
/// count, or more holes than slots — in which case there is no view and the value is shown
/// raw rather than with a made-up size.
pub fn live_count(used: i64, free: i64) -> Option<usize> {
    if used < 0 || free < 0 || free > used {
        return None;
    }
    Some((used - free) as usize)
}

/// The entry-array indices holding elements, in order, given each slot's `next`. The slice
/// is the used prefix (`_count` long): slots past it have never been written at all, and a
/// removal leaves a hole inside it that iteration skips while later entries keep their
/// places.
pub fn live_entries(next: &[i32]) -> Vec<usize> {
    next.iter().enumerate().filter(|(_, n)| is_live(**n)).map(|(i, _)| i).collect()
}

/// Which slot of the backing array holds element `i` of a `Queue<T>`. The buffer is
/// circular, so once it has wrapped, reading the array in order gives the wrong sequence.
pub fn ring_index(head: usize, capacity: usize, i: usize) -> Option<usize> {
    if capacity == 0 {
        return None;
    }
    Some((head + i) % capacity)
}

/// Which slot holds element `i` of a `Stack<T>`, whose top — the first thing enumerated —
/// is the last thing in its array.
pub fn reversed_index(count: usize, i: usize) -> Option<usize> {
    count.checked_sub(1)?.checked_sub(i)
}

/// Which slot holds pair `i` of a `SortedList<K,V>`: `i` itself, the two arrays being in
/// step — but only below `count`. A removal shifts both arrays down and clears only the
/// reference-typed one, so a slot past `_size` can hold a real-looking value against a
/// null key. That slot is stale, not an element (measured on `corpus/Views`'s
/// `sortedList`, where slot 2 still holds the removed pair's 3).
pub fn parallel_index(count: usize, i: usize) -> Option<usize> {
    (i < count).then_some(i)
}

/// The `[key]` half of a dictionary entry's presentation. The view names each child by its
/// key and gives it the value, which is what a `Dictionary<K,V>` looks like in VS and what
/// `DebugViewDictionaryItem<K,V>`'s own `[DebuggerDisplay("{Value}", Name = "[{Key}]")]`
/// asks for. sharpdbg instead folds both into the value (`[a] = 1`), which is the same
/// `Name =` defect already recorded against it under `[DebuggerDisplay]`.
pub fn entry_name(rendered_key: &str) -> String {
    format!("[{rendered_key}]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_types_have_a_view() {
        assert_eq!(
            layout_for("System.Collections.Generic.List`1"),
            Some(Layout::Prefix { array: "_items", count: "_size" })
        );
        // Array-backed as two arrays in step, the arrays without the underscore `_size` has.
        assert_eq!(
            layout_for("System.Collections.Generic.SortedList`2"),
            Some(Layout::Parallel { keys: "keys", values: "values", count: "_size" })
        );
        // Node- and tree-backed: no view, so the raw expansion stands.
        assert_eq!(layout_for("System.Collections.Generic.LinkedList`1"), None);
        assert_eq!(layout_for("System.Collections.Generic.SortedDictionary`2"), None);
        assert_eq!(layout_for("System.Collections.Generic.SortedSet`1"), None);
        // A user type is not a collection because it has a field of the same name.
        assert_eq!(layout_for("Views.Bag"), None);
        // The arity is part of the identity.
        assert_eq!(layout_for("System.Collections.Generic.List"), None);
    }

    #[test]
    fn the_two_entry_layouts_are_spelled_differently() {
        let Some(Layout::Entries { next: dict_next, key, .. }) = layout_for("System.Collections.Generic.Dictionary`2") else {
            panic!("no dictionary layout");
        };
        let Some(Layout::Entries { next: set_next, key: set_key, .. }) = layout_for("System.Collections.Generic.HashSet`1") else {
            panic!("no set layout");
        };
        assert_eq!((dict_next, key), ("next", Some("key")));
        assert_eq!((set_next, set_key), ("Next", None));
    }

    #[test]
    fn a_removal_leaves_a_hole_that_iteration_skips() {
        // corpus/Views `dict` and `set`, measured: three added and the middle one removed
        // writes -3 - (-1) = -2 into its `next`, and "c" keeps slot 2 rather than sliding
        // down into the hole.
        assert_eq!(live_entries(&[-1, -2, -1]), vec![0, 2]);
        // Nothing removed: every used slot is live, -1 being the end of a chain and a
        // non-negative one an index into it.
        assert_eq!(live_entries(&[-1, 0, -1]), vec![0, 1, 2]);
        // A second removal links through the first: -3 - 1 = -4. Both are holes.
        assert_eq!(live_entries(&[-4, -2, -1]), vec![2]);
        assert_eq!(live_entries(&[]), Vec::<usize>::new());
    }

    #[test]
    fn only_a_list_may_be_indexed_by_position() {
        assert!(indexes_by_position(layout_for("System.Collections.Generic.List`1").unwrap()));
        // d[0] on a Dictionary<int, string> looks up the key 0, not the first entry — and so
        // does s[0] on a SortedList<int, string>, whose arrays happen to be positional.
        assert!(!indexes_by_position(layout_for("System.Collections.Generic.Dictionary`2").unwrap()));
        assert!(!indexes_by_position(layout_for("System.Collections.Generic.SortedList`2").unwrap()));
        // No indexer at all on these three, so c[0] is not a C# expression.
        assert!(!indexes_by_position(layout_for("System.Collections.Generic.Stack`1").unwrap()));
        assert!(!indexes_by_position(layout_for("System.Collections.Generic.Queue`1").unwrap()));
        assert!(!indexes_by_position(layout_for("System.Collections.Generic.HashSet`1").unwrap()));
    }

    #[test]
    fn the_element_count_is_the_used_slots_less_the_holes() {
        assert_eq!(live_count(3, 1), Some(2)); // corpus/Views: three added, one removed
        assert_eq!(live_count(0, 0), Some(0)); // never written to
        assert_eq!(live_count(1000, 0), Some(1000));
        // Fields that cannot both be true: no view rather than an invented size.
        assert_eq!(live_count(2, 3), None);
        assert_eq!(live_count(-1, 0), None);
        assert_eq!(live_count(3, -1), None);
    }

    #[test]
    fn a_free_link_is_told_from_a_chain_link() {
        assert!(is_live(-1)); // end of the collision chain
        assert!(is_live(0)); // chains on to slot 0
        // The boundary that matters, and the one this got wrong first: -2 is what the
        // *first* removal writes, so it is a hole and not a chain link.
        assert!(!is_live(-2));
        assert!(!is_live(-3));
        assert!(!is_live(-4));
    }

    #[test]
    fn a_wrapped_queue_reads_from_its_head() {
        // corpus/Views: four in, three out, two more in, so head is 3 in a buffer of 4 and
        // the elements are the array read as 3, 0, 1.
        assert_eq!(ring_index(3, 4, 0), Some(3));
        assert_eq!(ring_index(3, 4, 1), Some(0));
        assert_eq!(ring_index(3, 4, 2), Some(1));
        // Not yet wrapped.
        assert_eq!(ring_index(0, 4, 2), Some(2));
        // An empty queue never grew a buffer; there is no slot to name.
        assert_eq!(ring_index(0, 0, 0), None);
    }

    #[test]
    fn a_stack_enumerates_from_its_top() {
        assert_eq!(reversed_index(3, 0), Some(2));
        assert_eq!(reversed_index(3, 2), Some(0));
        assert_eq!(reversed_index(0, 0), None);
        assert_eq!(reversed_index(3, 3), None);
    }

    #[test]
    fn a_slot_past_a_sorted_lists_count_is_stale() {
        // corpus/Views: "c", "a", "b" added and "b" removed, so keys is [a, c, null, null]
        // and values [1, 3, 3, 0] — slot 2 still holds the shifted-out 3 against a null key.
        assert_eq!(parallel_index(2, 0), Some(0));
        assert_eq!(parallel_index(2, 1), Some(1));
        assert_eq!(parallel_index(2, 2), None);
        assert_eq!(parallel_index(0, 0), None);
    }

    #[test]
    fn a_dictionary_child_is_named_by_its_key() {
        assert_eq!(entry_name("\"origin\""), "[\"origin\"]");
        assert_eq!(entry_name("1"), "[1]");
    }
}
