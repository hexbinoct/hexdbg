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
//! straight out of their fields -- since 2026-10-24 also by *walking* fields, node to node,
//! for the linked, tree, concurrent and immutable collections (the walks below,
//! `walked.rs` for the reads). The proxy is offered or made since step 4 (`render.rs`), but
//! the views stay the primary path: they are what every func-eval mode shows, `never`
//! included, because nothing is run for them.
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

    // The walked layouts (2026-10-24): no array to read in order, so element `i` is found
    // by following references, bounded by the count field and by `WALK_CAP` (`ring`,
    // `InOrder`, `descend`, `chains` below). The nodes' own field names are the `*_NODE`
    // constants; only the collection's own fields are named here, and `needs` lists them.
    /// `count` elements from `head` along `next`, a circular doubly linked list whose last
    /// node links back to the head. `LinkedList<T>` (`LINKED_NODE`).
    Linked { head: &'static str, count: &'static str },
    /// A binary search tree from `root`, `count` nodes, in order: the order is the
    /// comparer's and was decided when each node went in, so nothing is sorted here.
    /// `SortedSet<T>` and the `TreeSet<T>` a `SortedDictionary` holds (`TREE_NODE`).
    Tree { root: &'static str, count: &'static str },
    /// An AVL tree from `root` whose nodes count their own subtrees, so element `i` is found
    /// by descent and the count is the root's. `ImmutableList<T>` (`COUNTED_NODE`).
    Counted { root: &'static str },
    /// A hash trie: an AVL tree of buckets keyed by hash code, walked in order, each bucket
    /// one pair and then a `Counted` list of the pairs that collided with it.
    /// `ImmutableDictionary<K,V>` (`TRIE_NODE`, `BUCKET`).
    Trie { root: &'static str, count: &'static str },
    /// An array of bucket heads under `tables`, each the start of a chain of nodes; the
    /// count is the sum of `tables`' per-lock counts. `ConcurrentDictionary<K,V>`
    /// (`TABLES`, `CONCURRENT_NODE`).
    Buckets { tables: &'static str },
    /// A chain of ring-buffer segments from `head`, each holding the positions between its
    /// own head and tail. `ConcurrentQueue<T>` (`SEGMENT`).
    Segments { head: &'static str },
    /// A singly linked chain from `head` with no count field at all: the count is the walk.
    /// `ConcurrentStack<T>` (`STACK_NODE`).
    Chain { head: &'static str },
    /// `count` elements of `array` starting at `offset`. `ArraySegment<T>`.
    Window { array: &'static str, offset: &'static str, count: &'static str },
    /// The whole of `array`, whose length is the count; a null `array` is the default,
    /// uninitialized value, which has no view. `ImmutableArray<T>`.
    Whole { array: &'static str },
    /// `Delegated`, to a collection of `KeyValuePair<K,V>`s that is presented as a
    /// dictionary: each child named by its key and valued by its value.
    /// `SortedDictionary<K,V>`, whose `_set` is a `TreeSet<KeyValuePair<K,V>>`.
    Pairs { field: &'static str },
}

impl Layout {
    /// The fields of the collection object itself this layout reads, every one of which
    /// must be there for the view to exist (`refusal`).
    pub fn needs(self) -> Vec<&'static str> {
        match self {
            Layout::Prefix { array, count } | Layout::Reversed { array, count } => vec![array, count],
            Layout::Ring { array, head, count } => vec![array, head, count],
            Layout::Entries { entries, used, free, .. } => vec![entries, used, free],
            Layout::Parallel { keys, values, count } => vec![keys, values, count],
            Layout::Delegated { field } | Layout::Pairs { field } => vec![field],
            Layout::Linked { head, count } => vec![head, count],
            Layout::Tree { root, count } | Layout::Trie { root, count } => vec![root, count],
            Layout::Counted { root } => vec![root],
            Layout::Buckets { tables } => vec![tables],
            Layout::Segments { head } | Layout::Chain { head } => vec![head],
            Layout::Window { array, offset, count } => vec![array, offset, count],
            Layout::Whole { array } => vec![array],
        }
    }

    /// Whether the view is read by walking references rather than by indexing an array.
    pub fn is_walked(self) -> bool {
        matches!(
            self,
            Layout::Linked { .. } | Layout::Tree { .. } | Layout::Counted { .. } | Layout::Trie { .. } | Layout::Buckets { .. } | Layout::Segments { .. } | Layout::Chain { .. }
        )
    }

    /// Whether a child is a key/value pair, named by its key and valued by its value.
    pub fn is_keyed(self) -> bool {
        matches!(self, Layout::Entries { key: Some(_), .. } | Layout::Parallel { .. } | Layout::Pairs { .. } | Layout::Trie { .. } | Layout::Buckets { .. })
    }
}

/// The first field `layout` needs that the collection does not have, or `None` when every
/// one is there. A view with a field missing is not a view: the value is shown raw, as a
/// BCL that has moved a field must be, rather than read through a guess.
pub fn refusal(layout: Layout, has: impl Fn(&str) -> bool) -> Option<&'static str> {
    layout.needs().into_iter().find(|f| !has(f))
}

/// The node fields of the walked layouts, as the .NET 10 source spells them (read in
/// `dotnet/runtime` at v10.0.13 and measured live on `corpus/NodeViews`). A field missing
/// from a node is the same refusal as one missing from the collection: the walk stops and
/// says so in the element's place.
pub struct LinkedNode {
    pub next: &'static str,
    pub item: &'static str,
}
pub const LINKED_NODE: LinkedNode = LinkedNode { next: "next", item: "item" };

/// `SortedSet<T>.Node`, whose three members are **auto-properties**, so the fields are the
/// compiler's backing fields; a debugger shows them as `Item`, `Left` and `Right`.
pub struct TreeNode {
    pub left: &'static str,
    pub right: &'static str,
    pub item: &'static str,
}
pub const TREE_NODE: TreeNode = TreeNode { left: "<Left>k__BackingField", right: "<Right>k__BackingField", item: "<Item>k__BackingField" };

/// `ImmutableList<T>.Node`. The empty list's root is a shared sentinel whose `_left` is
/// null; every other node's children are real nodes or that sentinel, never null.
pub struct CountedNode {
    pub left: &'static str,
    pub right: &'static str,
    pub item: &'static str,
    pub count: &'static str,
}
pub const COUNTED_NODE: CountedNode = CountedNode { left: "_left", right: "_right", item: "_key", count: "_count" };

/// `SortedInt32KeyNode<HashBucket>`, the trie's tree: the same sentinel rule as
/// `CountedNode`, keyed by hash code, the bucket in `_value`.
pub struct TrieNode {
    pub left: &'static str,
    pub right: &'static str,
    pub bucket: &'static str,
}
pub const TRIE_NODE: TrieNode = TrieNode { left: "_left", right: "_right", bucket: "_value" };

/// `ImmutableDictionary<K,V>.HashBucket`, a struct: the first pair, then a `CountedNode`
/// list of the pairs whose keys hashed the same.
pub struct Bucket {
    pub first: &'static str,
    pub more: &'static str,
}
pub const BUCKET: Bucket = Bucket { first: "_firstValue", more: "_additionalElements" };

/// `KeyValuePair<K,V>`, lowercase like `Dictionary`'s entry.
pub struct Pair {
    pub key: &'static str,
    pub value: &'static str,
}
pub const PAIR: Pair = Pair { key: "key", value: "value" };

/// `ConcurrentDictionary<K,V>.Tables`: the bucket array (of `VolatileNode` structs, each
/// one field, `_node`) and the per-lock counts the count is the sum of.
pub struct Tables {
    pub buckets: &'static str,
    pub head: &'static str,
    pub counts: &'static str,
}
pub const TABLES: Tables = Tables { buckets: "_buckets", head: "_node", counts: "_countPerLock" };

/// `ConcurrentDictionary<K,V>.Node`.
pub struct ConcurrentNode {
    pub key: &'static str,
    pub value: &'static str,
    pub next: &'static str,
}
pub const CONCURRENT_NODE: ConcurrentNode = ConcurrentNode { key: "_key", value: "_value", next: "_next" };

/// `ConcurrentQueueSegment<T>`: the slots, the mask, the head and tail positions (a padded
/// struct, `Head` and `Tail`), the next segment; and each slot's `Item` and
/// `SequenceNumber`.
pub struct Segment {
    pub slots: &'static str,
    pub mask: &'static str,
    pub positions: &'static str,
    pub head: &'static str,
    pub tail: &'static str,
    pub next: &'static str,
    pub item: &'static str,
    pub sequence: &'static str,
}
pub const SEGMENT: Segment = Segment {
    slots: "_slots",
    mask: "_slotsMask",
    positions: "_headAndTail",
    head: "Head",
    tail: "Tail",
    next: "_nextSegment",
    item: "Item",
    sequence: "SequenceNumber",
};

/// `ConcurrentStack<T>.Node`.
pub struct StackNode {
    pub value: &'static str,
    pub next: &'static str,
}
pub const STACK_NODE: StackNode = StackNode { value: "_value", next: "_next" };

/// The most references any one walk follows, whatever the count field says. A count read
/// out of a corrupt or racing heap can be anything, and a node chain can loop; neither may
/// keep a `variables` request walking. A million is far past what a client pages through
/// and a second or so of reads at the worst.
pub const WALK_CAP: usize = 1_000_000;

/// The deepest a tree walk goes. A red-black tree is at most `2 log2(n + 1)` deep and an
/// AVL tree about `1.44 log2(n)`, so a real tree of any size that fits in memory is far
/// shallower; a deeper one is a corrupt one, or a cycle.
pub const MAX_DEPTH: usize = 128;

/// One step of the path to an element, from the collection object: a field, an array
/// slot, or a field followed `n` times (a linked list's element 900 is `head` and then
/// `next` 900 times, which as a chain of nested paths would be 900 deep).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Field(&'static str),
    Index(u32),
    Walk(&'static str, u32),
}

/// What a walk found at one position: the node, and the path that reaches it; or why
/// nothing could be found there, said in the element's place rather than by dropping it.
pub type Found<N> = std::result::Result<(N, Vec<Step>), String>;

/// Elements `start..end` of a circular linked list of `count` nodes from `head`, each
/// reached by `next` hops (`Step::Walk`). The list's last node links back to the head, so
/// arriving at the head again before `count` nodes is the list ending early, which -- like
/// a null link -- is said in the place of every element it leaves out.
pub fn ring<N: Clone>(
    head: Option<N>,
    count: usize,
    start: usize,
    end: usize,
    next_field: &'static str,
    mut next: impl FnMut(&N) -> Option<N>,
    same: impl Fn(&N, &N) -> bool,
) -> Vec<Found<N>> {
    let end = end.min(count);
    if start >= end {
        return Vec::new();
    }
    let Some(head) = head else {
        return (start..end).map(|_| Err(format!("the list has no first node but a count of {count}"))).collect();
    };
    let mut out = Vec::with_capacity(end - start);
    let mut node = head.clone();
    let mut at = 0usize;
    while at < end {
        if at >= WALK_CAP {
            out.extend((at.max(start)..end).map(|_| Err(format!("past the {WALK_CAP}-node walk limit"))));
            break;
        }
        if at >= start {
            out.push(Ok((node.clone(), vec![Step::Walk(next_field, at as u32)])));
        }
        at += 1;
        if at == end {
            break;
        }
        match next(&node) {
            Some(n) if !same(&n, &head) => node = n,
            _ => {
                out.extend((at.max(start)..end).map(|_| Err(format!("the list ends after {at} nodes, but its count is {count}"))));
                break;
            }
        }
    }
    out
}

/// An in-order walk of a binary tree, one node at a time, keeping the path to each: the
/// explicit-stack walk `SortedSet<T>.InOrderTreeWalk` itself does, so no recursion and
/// nothing deeper than `MAX_DEPTH`. `children(node, right)` reads a node's left or right
/// child, `None` for none (an AVL sentinel is `None` too: the caller decides what empty
/// means).
pub struct InOrder<N> {
    stack: Vec<(N, Vec<Step>)>,
    visited: usize,
    left: &'static str,
    right: &'static str,
    failed: Option<String>,
}

impl<N: Clone> InOrder<N> {
    pub fn new(root: Option<N>, left: &'static str, right: &'static str, children: &mut impl FnMut(&N, bool) -> Option<N>) -> Self {
        let mut walk = InOrder { stack: Vec::new(), visited: 0, left, right, failed: None };
        if let Some(root) = root {
            walk.push_left(root, Vec::new(), children);
        }
        walk
    }

    fn push_left(&mut self, mut node: N, mut path: Vec<Step>, children: &mut impl FnMut(&N, bool) -> Option<N>) {
        loop {
            if path.len() > MAX_DEPTH {
                self.failed = Some(format!("the tree is deeper than {MAX_DEPTH} levels"));
                return;
            }
            let left = children(&node, false);
            self.stack.push((node, path.clone()));
            match left {
                Some(l) => {
                    path.push(Step::Field(self.left));
                    node = l;
                }
                None => return,
            }
        }
    }

    /// The next node in order, `None` when the tree is done, or why the walk stopped.
    pub fn next(&mut self, children: &mut impl FnMut(&N, bool) -> Option<N>) -> Option<Found<N>> {
        if let Some(why) = &self.failed {
            return Some(Err(why.clone()));
        }
        let (node, path) = self.stack.pop()?;
        self.visited += 1;
        if self.visited > WALK_CAP {
            self.failed = Some(format!("past the {WALK_CAP}-node walk limit"));
            return Some(Err(self.failed.clone().unwrap()));
        }
        if let Some(r) = children(&node, true) {
            let mut right = path.clone();
            right.push(Step::Field(self.right));
            self.push_left(r, right, children);
        }
        Some(Ok((node, path)))
    }
}

/// Elements `start..end` of a tree of `count` nodes, in order. A tree that runs out of
/// nodes before its count says so in each missing element's place; one with more nodes
/// than its count is shown to the count, as the BCL's own `CopyTo` stops at it.
pub fn in_order<N: Clone>(
    root: Option<N>,
    count: usize,
    start: usize,
    end: usize,
    left: &'static str,
    right: &'static str,
    mut children: impl FnMut(&N, bool) -> Option<N>,
) -> Vec<Found<N>> {
    let end = end.min(count);
    if start >= end {
        return Vec::new();
    }
    let mut walk = InOrder::new(root, left, right, &mut children);
    let mut out = Vec::with_capacity(end - start);
    for at in 0..end {
        match walk.next(&mut children) {
            Some(found) if at >= start => out.push(found),
            Some(Err(why)) => {
                out.extend((start..end).map(|_| Err(why.clone())));
                break;
            }
            Some(Ok(_)) => {}
            None => {
                out.extend((at.max(start)..end).map(|_| Err(format!("the tree holds {at} nodes, but its count is {count}"))));
                break;
            }
        }
    }
    out
}

/// Where element `i` of a counted tree is, given the size of a node's left subtree: in
/// it, at the node itself, or in the right subtree at a new index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Descend {
    Left,
    Here,
    Right(usize),
}

pub fn descend_step(i: usize, left_count: usize) -> Descend {
    match i.cmp(&left_count) {
        std::cmp::Ordering::Less => Descend::Left,
        std::cmp::Ordering::Equal => Descend::Here,
        std::cmp::Ordering::Greater => Descend::Right(i - left_count - 1),
    }
}

/// Element `i` of an AVL tree whose nodes count their subtrees (`ImmutableList<T>`), by
/// descent from `root`: at most `MAX_DEPTH` steps and no walk. `size(node)` is the node's
/// count (0 for the empty sentinel); `children(node, right)` its child, `None` where the
/// node is the sentinel itself.
pub fn descend<N: Clone>(
    root: N,
    i: usize,
    left: &'static str,
    right: &'static str,
    mut size: impl FnMut(&N) -> Option<usize>,
    mut children: impl FnMut(&N, bool) -> Option<N>,
) -> Found<N> {
    let mut node = root;
    let mut i = i;
    let mut path = Vec::new();
    for _ in 0..=MAX_DEPTH {
        let Some(l) = children(&node, false) else {
            return Err(format!("the tree ends before element {i}"));
        };
        let left_count = size(&l).ok_or_else(|| "a node's count could not be read".to_string())?;
        match descend_step(i, left_count) {
            Descend::Left => {
                path.push(Step::Field(left));
                node = l;
            }
            Descend::Here => return Ok((node, path)),
            Descend::Right(next) => {
                let Some(r) = children(&node, true) else {
                    return Err(format!("the tree ends before element {i}"));
                };
                path.push(Step::Field(right));
                node = r;
                i = next;
            }
        }
    }
    Err(format!("the tree is deeper than {MAX_DEPTH} levels"))
}

/// Elements `start..end` of `buckets` chains (`ConcurrentDictionary<K,V>`): bucket `b`'s
/// head is `head(b)` and each node's successor `next(node)`, the enumerator's own order.
/// Each element comes with its bucket's index and its hops along the chain, which is its
/// path. Stops at `count`; a table that holds fewer says so in the place of the missing
/// elements.
pub fn chains<N: Clone>(
    buckets: usize,
    count: usize,
    start: usize,
    end: usize,
    mut head: impl FnMut(usize) -> Option<N>,
    mut next: impl FnMut(&N) -> Option<N>,
) -> Vec<std::result::Result<(usize, u32, N), String>> {
    let end = end.min(count);
    if start >= end {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(end - start);
    let mut at = 0usize;
    let mut visited = 0usize;
    'buckets: for b in 0..buckets {
        let mut node = head(b);
        let mut hops = 0u32;
        while let Some(n) = node {
            visited += 1;
            if visited > WALK_CAP {
                out.extend((at.max(start)..end).map(|_| Err(format!("past the {WALK_CAP}-node walk limit"))));
                return out;
            }
            if at >= start {
                out.push(Ok((b, hops, n.clone())));
            }
            at += 1;
            if at == end {
                break 'buckets;
            }
            node = next(&n);
            hops += 1;
        }
    }
    if at < end {
        out.extend((at.max(start)..end).map(|_| Err(format!("the table holds {at} entries, but its count is {count}"))));
    }
    out
}

/// How many elements a `ConcurrentQueueSegment<T>` holds, given its raw head and tail
/// positions and its length: `ConcurrentQueue<T>.GetCount`'s own arithmetic. A segment the
/// queue has moved past is frozen, which adds `FreezeOffset` (twice the length) to its tail;
/// masking takes that off again, and a head equal to the tail either way is empty.
pub fn segment_count(head: i32, tail: i32, length: usize) -> Option<usize> {
    if length == 0 || !length.is_power_of_two() {
        return None;
    }
    let mask = (length - 1) as i32;
    let freeze = (length * 2) as i32;
    if head == tail || head == tail.wrapping_sub(freeze) {
        return Some(0);
    }
    let (h, t) = ((head & mask) as usize, (tail & mask) as usize);
    Some(if h < t { t - h } else { length - h + t })
}

/// Whether a queue slot at raw position `position` holds its element: an enqueue claims the
/// position, writes the item and only then sets the slot's sequence number to
/// `position + 1`. A slot claimed but not yet written (a thread stopped in the middle of
/// an `Enqueue`) has not, and its `Item` is not an element yet.
pub fn slot_ready(sequence: i32, position: i32) -> bool {
    sequence == position.wrapping_add(1)
}

/// The text a view's summary line is, given the type's `[DebuggerDisplay]` as written and
/// the count the view read; `None` where the attribute is not the one this reproduces, in
/// which case the summary is the attribute's own rendering, as for any other type. The
/// view reads the count out of a field where the attribute's `{Count}` is a property, so
/// the text is only the attribute's where the property is known to answer that field.
pub fn summary(full_name: &str, display: Option<&str>, count: usize) -> Option<String> {
    match (full_name, display) {
        // `ImmutableArray<T>`'s `DebuggerDisplay` property, read at v10.0.13:
        // `IsDefault ? "Uninitialized" : $"Length = {Length}"`; a default one has no view.
        ("System.Collections.Immutable.ImmutableArray`1", Some("{DebuggerDisplay,nq}")) => Some(format!("Length = {count}")),
        (_, Some("Count = {Count}")) => Some(format!("Count = {count}")),
        _ => None,
    }
}

/// Whether `c.Count` in C# is the count the view read. Every type in the table has a
/// `Count` property except `ImmutableArray<T>`, whose `Count` is an explicit interface
/// implementation (`ICollection<T>.Count`), so `immArray.Count` is CS1061; its length is
/// `Length`.
pub fn has_count_property(layout: Layout) -> bool {
    !matches!(layout, Layout::Whole { .. })
}

/// The layout for a type, by its metadata name (`Ns.Type` with the arity backtick), or
/// `None` for a type this does not know — which is not a failure but the fallback: it is
/// presented raw, as everything was before this existed.
///
/// The node- and tree-backed types were left out at first (2026-09-06), because presenting
/// them means walking a structure rather than reading a field. They are walked now
/// (2026-10-24), each walk the BCL's own enumeration order read off its source, bounded by
/// the count field and by `WALK_CAP`. **`PriorityQueue<TElement, TPriority>` stays out**:
/// its array is a heap, whose order is not the order the elements come out in, and its
/// proxy sorts by running the queue's comparer, which is program code; a view in array
/// order would put the next element first and then a plausible-looking wrong sequence
/// under `[1]`, `[2]`, … (`difftest/README.md` "Walked views").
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
        "System.Collections.Generic.LinkedList`1" => Layout::Linked { head: "head", count: "count" },
        "System.Collections.Generic.SortedSet`1" => Layout::Tree { root: "root", count: "count" },
        "System.Collections.Generic.SortedDictionary`2" => Layout::Pairs { field: "_set" },
        "System.Collections.Immutable.ImmutableList`1" => Layout::Counted { root: "_root" },
        "System.Collections.Immutable.ImmutableDictionary`2" => Layout::Trie { root: "_root", count: "_count" },
        "System.Collections.Concurrent.ConcurrentDictionary`2" => Layout::Buckets { tables: "_tables" },
        "System.Collections.Concurrent.ConcurrentQueue`1" => Layout::Segments { head: "_head" },
        "System.Collections.Concurrent.ConcurrentStack`1" => Layout::Chain { head: "_head" },
        "System.ArraySegment`1" => Layout::Window { array: "_array", offset: "_offset", count: "_count" },
        "System.Collections.Immutable.ImmutableArray`1" => Layout::Whole { array: "array" },
        _ => return None,
    })
}

/// A type that derives from one in the table but whose fields do not mean what the
/// base's do, so meeting it on the way up the hierarchy is no view rather than the base's.
/// `SortedSet<T>.GetViewBetween` returns a `TreeSubSet`: its `root` is the *underlying*
/// set's tree and its `count` a cache that is only brought up to date by a call, so walking
/// it as a `SortedSet<T>` would list every element of the whole set.
pub fn refuses_derived(full_name: &str) -> bool {
    full_name == "System.Collections.Generic.SortedSet`1.TreeSubSet"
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
        // Node- and tree-backed, walked since 2026-10-24.
        assert_eq!(layout_for("System.Collections.Generic.LinkedList`1"), Some(Layout::Linked { head: "head", count: "count" }));
        assert_eq!(layout_for("System.Collections.Generic.SortedDictionary`2"), Some(Layout::Pairs { field: "_set" }));
        assert_eq!(layout_for("System.Collections.Generic.SortedSet`1"), Some(Layout::Tree { root: "root", count: "count" }));
        // A heap is not the order its elements come out in: no view.
        assert_eq!(layout_for("System.Collections.Generic.PriorityQueue`2"), None);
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

    /// The fields each walked layout reads off the collection, as `refusal` checks them. A
    /// layout whose type has lost one is no view.
    #[test]
    fn a_layout_with_a_field_missing_is_refused() {
        let linked = layout_for("System.Collections.Generic.LinkedList`1").unwrap();
        // .NET 10's LinkedList<T>: head, count, version, _siInfo.
        let net10 = ["head", "count", "version", "_siInfo"];
        assert_eq!(refusal(linked, |f| net10.contains(&f)), None);
        // A runtime that renamed `head` to `_head`: refused, and the field named.
        let renamed = ["_head", "count", "version"];
        assert_eq!(refusal(linked, |f| renamed.contains(&f)), Some("head"));
        let segment = layout_for("System.ArraySegment`1").unwrap();
        assert_eq!(refusal(segment, |f| ["_array", "_offset"].contains(&f)), Some("_count"));
        assert_eq!(refusal(segment, |f| ["_array", "_offset", "_count"].contains(&f)), None);
        // Every entry in the table names what it reads, so none can be accepted blind.
        for name in [
            "System.Collections.Generic.SortedSet`1",
            "System.Collections.Generic.SortedDictionary`2",
            "System.Collections.Immutable.ImmutableList`1",
            "System.Collections.Immutable.ImmutableDictionary`2",
            "System.Collections.Immutable.ImmutableArray`1",
            "System.Collections.Concurrent.ConcurrentDictionary`2",
            "System.Collections.Concurrent.ConcurrentQueue`1",
            "System.Collections.Concurrent.ConcurrentStack`1",
        ] {
            let layout = layout_for(name).unwrap();
            assert!(!layout.needs().is_empty(), "{name}");
            assert!(refusal(layout, |_| false).is_some(), "{name}");
            assert_eq!(refusal(layout, |_| true), None, "{name}");
        }
    }

    #[test]
    fn a_tree_subset_is_refused_on_the_way_up() {
        assert!(refuses_derived("System.Collections.Generic.SortedSet`1.TreeSubSet"));
        assert!(!refuses_derived("System.Collections.Generic.TreeSet`1"));
        assert!(!refuses_derived("System.Collections.Generic.SortedSet`1"));
    }

    /// A fake heap for the walks: node `i` is `nodes[i]`, a link an index.
    fn linked(next: &[Option<usize>]) -> impl FnMut(&usize) -> Option<usize> + '_ {
        move |n| next[*n]
    }

    fn found<N: Clone>(walk: &[Found<N>]) -> Vec<std::result::Result<N, String>> {
        walk.iter().map(|f| f.clone().map(|(n, _)| n)).collect()
    }

    #[test]
    fn a_linked_list_is_walked_from_its_head_and_stops_at_its_count() {
        // corpus/NodeViews `linked`: AddFirst(0) put node 3 at the head, Remove(2) unlinked
        // node 1, so the ring reads 3 -> 0 -> 2 -> back to 3.
        let next = [Some(2), None, Some(3), Some(0)];
        let walk = ring(Some(3usize), 3, 0, 3, "next", linked(&next), |a, b| a == b);
        assert_eq!(found(&walk), vec![Ok(3), Ok(0), Ok(2)]);
        // Each path is `next` followed i times, one node however far along it is.
        assert_eq!(walk[2].as_ref().unwrap().1, vec![Step::Walk("next", 2)]);
        // A window from the middle.
        assert_eq!(found(&ring(Some(3usize), 3, 1, 2, "next", linked(&next), |a, b| a == b)), vec![Ok(0)]);
        // A count larger than the ring: back at the head after three, said in place.
        let short = ring(Some(3usize), 5, 0, 5, "next", linked(&next), |a, b| a == b);
        assert_eq!(found(&short)[..3], [Ok(3), Ok(0), Ok(2)]);
        assert_eq!(found(&short)[3], Err("the list ends after 3 nodes, but its count is 5".to_string()));
        assert_eq!(short.len(), 5);
        // A null link (a chain, a ConcurrentStack) ends it too.
        let chain = [Some(1), None];
        assert_eq!(found(&ring(Some(0usize), 3, 0, 3, "_next", linked(&chain), |_, _| false))[2], Err("the list ends after 2 nodes, but its count is 3".to_string()));
        // No head but a count: nothing to walk, every element said.
        assert_eq!(ring(None::<usize>, 2, 0, 2, "next", |_| None, |a, b| a == b).iter().filter(|f| f.is_err()).count(), 2);
        // A loop that never comes back to the head (a corrupt heap) stops at the cap.
        let looping = [Some(1), Some(1)];
        let capped = ring(Some(0usize), WALK_CAP + 5, WALK_CAP - 1, WALK_CAP + 1, "next", linked(&looping), |a, b| a == b);
        assert!(capped[0].is_ok());
        assert_eq!(found(&capped)[1], Err(format!("past the {WALK_CAP}-node walk limit")));
    }

    /// A tree as (left, right) per node index.
    fn tree(nodes: &[(Option<usize>, Option<usize>)]) -> impl FnMut(&usize, bool) -> Option<usize> + '_ {
        move |n, right| if right { nodes[*n].1 } else { nodes[*n].0 }
    }

    #[test]
    fn a_tree_is_walked_in_order_with_a_path_to_each_node() {
        //        3
        //      1   5
        //     0 2 4 6        node i holds i, so in order is 0..=6
        let nodes = [(None, None), (Some(0), Some(2)), (None, None), (Some(1), Some(5)), (None, None), (Some(4), Some(6)), (None, None)];
        let walk = in_order(Some(3usize), 7, 0, 7, "L", "R", tree(&nodes));
        assert_eq!(found(&walk), (0..7).map(Ok).collect::<Vec<_>>());
        assert_eq!(walk[0].as_ref().unwrap().1, vec![Step::Field("L"), Step::Field("L")]);
        assert_eq!(walk[3].as_ref().unwrap().1, Vec::<Step>::new());
        assert_eq!(walk[4].as_ref().unwrap().1, vec![Step::Field("R"), Step::Field("L")]);
        // A window.
        assert_eq!(found(&in_order(Some(3usize), 7, 2, 4, "L", "R", tree(&nodes))), vec![Ok(2), Ok(3)]);
        // Fewer nodes than the count: said in place of the missing ones.
        let short = in_order(Some(3usize), 9, 6, 9, "L", "R", tree(&nodes));
        assert_eq!(found(&short), vec![Ok(6), Err("the tree holds 7 nodes, but its count is 9".to_string()), Err("the tree holds 7 nodes, but its count is 9".to_string())]);
        // More nodes than the count: shown to the count.
        assert_eq!(in_order(Some(3usize), 2, 0, 7, "L", "R", tree(&nodes)).len(), 2);
        // A cycle through the left links is a tree deeper than any real one.
        let cyclic = [(Some(0), None)];
        let walk = in_order(Some(0usize), 3, 0, 3, "L", "R", tree(&cyclic));
        assert_eq!(found(&walk)[0], Err(format!("the tree is deeper than {MAX_DEPTH} levels")));
    }

    #[test]
    fn a_counted_tree_finds_element_i_by_descent() {
        // The same tree as an ImmutableList: node i's count is its subtree's size, and the
        // empty sentinel (index 7) has count 0 and no children.
        let nodes = [(Some(7), Some(7)), (Some(0), Some(2)), (Some(7), Some(7)), (Some(1), Some(5)), (Some(7), Some(7)), (Some(4), Some(6)), (Some(7), Some(7)), (None, None)];
        let sizes = [1usize, 3, 1, 7, 1, 3, 1, 0];
        for i in 0..7 {
            let (n, _) = descend(3usize, i, "_left", "_right", |n| Some(sizes[*n]), tree(&nodes)).unwrap();
            assert_eq!(n, i);
        }
        let (_, path) = descend(3usize, 4, "_left", "_right", |n| Some(sizes[*n]), tree(&nodes)).unwrap();
        assert_eq!(path, vec![Step::Field("_right"), Step::Field("_left")]);
        // Past the end: the sentinel is reached and said.
        assert!(descend(3usize, 7, "_left", "_right", |n| Some(sizes[*n]), tree(&nodes)).is_err());
        assert_eq!(descend_step(2, 3), Descend::Left);
        assert_eq!(descend_step(3, 3), Descend::Here);
        assert_eq!(descend_step(5, 3), Descend::Right(1));
    }

    #[test]
    fn bucket_chains_are_read_bucket_by_bucket() {
        // Three buckets: [a -> b], [], [c].
        let heads = [Some(0usize), None, Some(2)];
        let next = [Some(1), None, None];
        let walk = chains(3, 3, 0, 3, |b| heads[b], linked(&next));
        let got: Vec<(usize, u32, usize)> = walk.into_iter().map(Result::unwrap).collect();
        assert_eq!(got, vec![(0, 0, 0), (0, 1, 1), (2, 0, 2)]);
        // A window starting inside the first chain.
        assert_eq!(chains(3, 3, 1, 2, |b| heads[b], linked(&next)).into_iter().map(Result::unwrap).collect::<Vec<_>>(), vec![(0, 1, 1)]);
        // A count the buckets do not hold.
        let short = chains(3, 4, 0, 4, |b| heads[b], linked(&next));
        assert_eq!(short[3], Err("the table holds 3 entries, but its count is 4".to_string()));
    }

    #[test]
    fn a_queue_segment_counts_as_concurrent_queue_does() {
        // corpus/NodeViews `queue`: the first segment (32 slots) took 0..31 and was frozen
        // when the 33rd came, its tail 32 + FreezeOffset 64; five dequeued, head 5.
        assert_eq!(segment_count(5, 32 + 64, 32), Some(27));
        // The second (64 slots) holds 32..39 at positions 0..8, not frozen.
        assert_eq!(segment_count(0, 8, 64), Some(8));
        // Empty, either way.
        assert_eq!(segment_count(7, 7, 32), Some(0));
        assert_eq!(segment_count(7, 7 + 64, 32), Some(0));
        // Full, and wrapped past the end of the slots.
        assert_eq!(segment_count(0, 32, 32), Some(32));
        assert_eq!(segment_count(30, 34, 32), Some(4));
        // A length that is not a power of two is not a segment.
        assert_eq!(segment_count(0, 1, 3), None);
        assert_eq!(segment_count(0, 1, 0), None);
        // A slot is an element once its enqueue set the sequence number past it.
        assert!(slot_ready(6, 5));
        assert!(!slot_ready(5, 5)); // claimed, not yet written
        assert!(!slot_ready(5 + 32, 5)); // dequeued
    }

    #[test]
    fn the_summary_is_the_attributes_own_text() {
        let list = "System.Collections.Generic.List`1";
        assert_eq!(summary(list, Some("Count = {Count}"), 3), Some("Count = 3".into()));
        // A subclass's own attribute is its own presentation.
        assert_eq!(summary(list, Some("Bag of {Count}"), 3), None);
        assert_eq!(summary(list, None, 3), None);
        let array = "System.Collections.Immutable.ImmutableArray`1";
        assert_eq!(summary(array, Some("{DebuggerDisplay,nq}"), 3), Some("Length = 3".into()));
        assert_eq!(summary("Views.Bag", Some("{DebuggerDisplay,nq}"), 3), None);
        // `immArray.Count` is not C#; every other layout's `Count` is the view's count.
        assert!(!has_count_property(layout_for(array).unwrap()));
        assert!(has_count_property(layout_for("System.Collections.Generic.LinkedList`1").unwrap()));
    }
}
