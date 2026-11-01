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
    /// one element and then a `Counted` list of the ones that collided with it.
    /// `ImmutableDictionary<K,V>`, whose elements are pairs (`pairs`), and
    /// `ImmutableHashSet<T>` (2026-10-25), whose are single values (`TRIE_NODE`, `BUCKET`).
    Trie { root: &'static str, count: &'static str, pairs: bool },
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
    /// The work-stealing queues of a `ConcurrentBag<T>` (2026-10-25), from `head` along each
    /// queue's next link (`BAG_QUEUE`): no count field, the count is the sum of each queue's
    /// adds-and-takes less its steals, and each queue is read tail first, as `ToArray` --
    /// which `GetEnumerator` is -- copies it.
    Bag { head: &'static str },
    /// `Delegated`, to a dictionary of which only one half is presented: a
    /// `Dictionary<K,V>.KeyCollection` or `ValueCollection` (the `.Keys` / `.Values`
    /// objects) and `SortedDictionary`'s two (2026-10-25). The children are `[0]`, `[1]`, …
    /// in the dictionary's own order, each the entry's key or its value.
    Projected { field: &'static str, part: Part },
}

/// Which half of a dictionary's pairs a `Projected` view presents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Keys,
    Values,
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
            Layout::Delegated { field } | Layout::Pairs { field } | Layout::Projected { field, .. } => vec![field],
            Layout::Linked { head, count } => vec![head, count],
            Layout::Tree { root, count } | Layout::Trie { root, count, .. } => vec![root, count],
            Layout::Counted { root } => vec![root],
            Layout::Buckets { tables } => vec![tables],
            Layout::Segments { head } | Layout::Chain { head } | Layout::Bag { head } => vec![head],
            Layout::Window { array, offset, count } => vec![array, offset, count],
            Layout::Whole { array } => vec![array],
        }
    }

    /// Whether the view is read by walking references rather than by indexing an array.
    pub fn is_walked(self) -> bool {
        matches!(
            self,
            Layout::Linked { .. }
                | Layout::Tree { .. }
                | Layout::Counted { .. }
                | Layout::Trie { .. }
                | Layout::Buckets { .. }
                | Layout::Segments { .. }
                | Layout::Chain { .. }
                | Layout::Bag { .. }
        )
    }

    /// Whether a child is a key/value pair, named by its key and valued by its value.
    pub fn is_keyed(self) -> bool {
        matches!(self, Layout::Entries { key: Some(_), .. } | Layout::Parallel { .. } | Layout::Pairs { .. } | Layout::Trie { pairs: true, .. } | Layout::Buckets { .. })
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

/// `ConcurrentBag<T>.WorkStealingQueue`: a ring of `array` slots under `mask` holding the
/// elements between the head and tail positions; the two counters whose difference is its
/// count; the operation in flight (`Operation.None` is 0); and the next queue.
pub struct BagQueue {
    pub head: &'static str,
    pub tail: &'static str,
    pub array: &'static str,
    pub mask: &'static str,
    pub added: &'static str,
    pub stolen: &'static str,
    pub operation: &'static str,
    pub next: &'static str,
}
pub const BAG_QUEUE: BagQueue = BagQueue {
    head: "_headIndex",
    tail: "_tailIndex",
    array: "_array",
    mask: "_mask",
    added: "_addTakeCount",
    stolen: "_stealCount",
    operation: "_currentOp",
    next: "_nextQueue",
};

/// The slots of one work-stealing queue in the order `ToArray` copies them out, or `None`
/// when the queue is not at rest. `DangerousCopyTo` walks the slots from the head and
/// writes them into its output *backwards*, so the first element out is the one at the
/// tail: the last added. A queue is at rest when no add or take is in flight (`operation`
/// is `Operation.None`) and its count -- adds-and-takes less steals -- is the span between
/// head and tail. A thread stopped inside a push, a pop or a steal leaves one of those out
/// of step, and the program's own `ToArray` would wait for it (`FreezeBag`) rather than
/// read it, so this does not read it either.
pub fn bag_slots(head: i32, tail: i32, added: i32, stolen: i32, operation: i32, length: usize) -> Option<Vec<usize>> {
    let count = added.checked_sub(stolen)?;
    if operation != 0 || count < 0 || tail.wrapping_sub(head) != count || count as usize > length || !length.is_power_of_two() {
        return None;
    }
    let mask = (length - 1) as i32;
    Some((0..count).map(|j| (head.wrapping_add(count - 1 - j) & mask) as usize).collect())
}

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
        "System.Collections.Immutable.ImmutableDictionary`2" => Layout::Trie { root: "_root", count: "_count", pairs: true },
        "System.Collections.Concurrent.ConcurrentDictionary`2" => Layout::Buckets { tables: "_tables" },
        "System.Collections.Concurrent.ConcurrentQueue`1" => Layout::Segments { head: "_head" },
        "System.Collections.Concurrent.ConcurrentStack`1" => Layout::Chain { head: "_head" },
        "System.ArraySegment`1" => Layout::Window { array: "_array", offset: "_offset", count: "_count" },
        "System.Collections.Immutable.ImmutableArray`1" => Layout::Whole { array: "array" },
        // 2026-10-25. `ImmutableSortedSet<T>.Node` spells its fields as `ImmutableList<T>`'s
        // does, and counts its subtrees the same way, so element `i` is a descent too.
        "System.Collections.Immutable.ImmutableSortedSet`1" => Layout::Counted { root: "_root" },
        "System.Collections.Immutable.ImmutableHashSet`1" => Layout::Trie { root: "_root", count: "_count", pairs: false },
        "System.Collections.Concurrent.ConcurrentBag`1" => Layout::Bag { head: "_workStealingQueues" },
        "System.Collections.Generic.Dictionary`2.KeyCollection" | "System.Collections.Generic.SortedDictionary`2.KeyCollection" => {
            Layout::Projected { field: "_dictionary", part: Part::Keys }
        }
        "System.Collections.Generic.Dictionary`2.ValueCollection" | "System.Collections.Generic.SortedDictionary`2.ValueCollection" => {
            Layout::Projected { field: "_dictionary", part: Part::Values }
        }
        _ => return None,
    })
}

/// Whether a view's elements are where their own values filed them, so that a write in
/// place would leave one in the wrong bucket or out of order (2026-10-25): the two
/// immutable sets, which the program cannot write at all. `SortedSet<T>` and `HashSet<T>`
/// are the same shape and predate this; their children are still written as they were,
/// unless the session's `enableSetElementWrites` is false (2026-11-01, question 15; default
/// true), which refuses them the same way ([`mutable_set_elements_are_keys`]).
pub fn elements_are_keys(full_name: &str) -> bool {
    matches!(full_name, "System.Collections.Immutable.ImmutableSortedSet`1" | "System.Collections.Immutable.ImmutableHashSet`1")
        || (mutable_set_elements_are_keys(full_name) && !crate::settings::preferences(|p| p.set_element_writes))
}

/// `SortedSet<T>` (and so the `TreeSet<T>` a `SortedDictionary` holds, whose view is its
/// base's) and `HashSet<T>`: sets the program can write, whose elements are their own keys
/// all the same.
pub fn mutable_set_elements_are_keys(full_name: &str) -> bool {
    matches!(full_name, "System.Collections.Generic.SortedSet`1" | "System.Collections.Generic.HashSet`1")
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
/// **`List<T>` and the `Collection<T>` wrappers**, whose indexer is declared
/// `this[int index]` and is positional; and since 2026-10-25 the walked and windowed views
/// whose indexer is the same shape -- `ArraySegment<T>` (`Window`), `ImmutableList<T>` and
/// `ImmutableSortedSet<T>` (`Counted`, element `i` by descent, which is what their
/// `ItemRef` does) and `ImmutableArray<T>` (`Whole`). Each answers past its end with its own
/// exception (`out_of_range`). Everything else would be inventing a language semantic that
/// does not exist:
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
    matches!(layout, Layout::Prefix { .. } | Layout::Window { .. } | Layout::Counted { .. } | Layout::Whole { .. })
}

/// What the program's own indexer throws for a position outside a walked or windowed view
/// (negative, or not below the count): the exception's type and its message, read off each
/// indexer at v10.0.13 and the resource strings it formats. `None` for a layout this does
/// not index (and for `List<T>`, whose read predates this and is answered where it was).
///
/// * `ArraySegment<T>[i]`: `ThrowHelper.ThrowArgumentOutOfRange_IndexMustBeLessException`.
/// * `ImmutableList<T>[i]`, `ImmutableSortedSet<T>[i]`: `Node.ItemRef`'s
///   `Requires.Range(index >= 0 && index < this.Count, nameof(index))`, which throws
///   `new ArgumentOutOfRangeException("index")` and so the default message.
/// * `ImmutableArray<T>[i]`: `array![index]`, the array's own `IndexOutOfRangeException`.
pub fn out_of_range(layout: Layout) -> Option<(&'static str, &'static str)> {
    Some(match layout {
        Layout::Window { .. } => (
            "System.ArgumentOutOfRangeException",
            "Index was out of range. Must be non-negative and less than the size of the collection. (Parameter 'index')",
        ),
        Layout::Counted { .. } => ("System.ArgumentOutOfRangeException", "Specified argument was out of the range of valid values. (Parameter 'index')"),
        Layout::Whole { .. } => ("System.IndexOutOfRangeException", "Index was outside the bounds of the array."),
        _ => return None,
    })
}

/// Whether `c[key]` may be answered out of the view by finding the child the view names by
/// that key (2026-10-25): `ConcurrentDictionary<K,V>` (`Buckets`) and `SortedDictionary<K,V>`
/// (`Pairs`). It is decided per collection by `lookup_rule`, from the key type and the
/// comparer actually in the object, because the view's names are the keys *rendered*, and a
/// match on the rendering is the program's lookup only where the comparer's equality is the
/// rendering's: never for a comparer the program supplied (difftest/README.md, "Evaluating
/// through a view": under `OrdinalIgnoreCase` C# finds `d["C"]` and a text match does not).
pub fn looks_up_by_key(layout: Layout) -> bool {
    matches!(layout, Layout::Buckets { .. } | Layout::Pairs { .. })
}

/// The C# integral types a key or a key argument can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integral {
    SByte,
    Byte,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
}

impl Integral {
    fn range(self) -> (i128, i128) {
        match self {
            Integral::SByte => (i8::MIN.into(), i8::MAX.into()),
            Integral::Byte => (0, u8::MAX.into()),
            Integral::Short => (i16::MIN.into(), i16::MAX.into()),
            Integral::UShort => (0, u16::MAX.into()),
            Integral::Int => (i32::MIN.into(), i32::MAX.into()),
            Integral::UInt => (0, u32::MAX.into()),
            Integral::Long => (i64::MIN.into(), i64::MAX.into()),
            Integral::ULong => (0, u64::MAX.into()),
        }
    }

    /// C#'s implicit numeric conversions between integral types (§10.2.3).
    fn widens_to(self, to: Integral) -> bool {
        use Integral::*;
        self == to
            || matches!(
                (self, to),
                (SByte, Short | Int | Long)
                    | (Byte, Short | UShort | Int | UInt | Long | ULong)
                    | (Short, Int | Long)
                    | (UShort, Int | UInt | Long | ULong)
                    | (Int, Long)
                    | (UInt, Long | ULong)
            )
    }
}

/// The key types a lookup by rendering can be exact for: integral, `char`, `bool` and
/// `string`, each of which `describe` renders injectively (a number in decimal, a `char`
/// by its code first, a string quoted and escaped). Not `float`/`double` (`-0.0` equals
/// `0.0` and renders differently, `NaN` equals nothing), not `decimal` (`1.0m` equals `1m`),
/// not an enum (two names can share a value), not `object` (a boxed `1` and `1L` render
/// alike and are not equal).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyType {
    Integral(Integral),
    Char,
    Bool,
    String,
}

/// A key as the user wrote it, already evaluated: its value and, for a number, the C# type
/// it has and whether it is a constant (which widens the conversions, §10.2.11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyArg {
    Integral { value: i128, ty: Integral, constant: bool },
    Char(u16),
    Bool(bool),
    String(String),
}

/// The key a lookup is for, converted to the dictionary's key type the way C# converts the
/// argument to the indexer's `TKey` parameter; `None` where there is no implicit conversion
/// (C# would not compile it, so the view does not answer it either and the indexer is asked
/// as before). The integral value is kept as the number it is, which is also its rendering.
pub fn convert_key(arg: &KeyArg, to: KeyType) -> Option<KeyArg> {
    match (arg, to) {
        (KeyArg::Integral { value, ty, constant }, KeyType::Integral(target)) => {
            let (lo, hi) = target.range();
            // A constant `int` converts to any integral type its value fits, and a constant
            // `long` to `ulong` when it is not negative (§10.2.11); otherwise the widenings.
            let constant_fits = *constant && matches!((ty, target), (Integral::Int, _) | (Integral::Long, Integral::ULong)) && (lo..=hi).contains(value);
            (ty.widens_to(target) || constant_fits).then(|| KeyArg::Integral { value: *value, ty: target, constant: *constant })
        }
        // `char` widens to the integral types wide enough for its code (§10.2.3).
        (KeyArg::Char(c), KeyType::Integral(target)) => matches!(target, Integral::UShort | Integral::Int | Integral::UInt | Integral::Long | Integral::ULong)
            .then(|| KeyArg::Integral { value: i128::from(*c), ty: target, constant: false }),
        (KeyArg::Char(c), KeyType::Char) => Some(KeyArg::Char(*c)),
        (KeyArg::Bool(b), KeyType::Bool) => Some(KeyArg::Bool(*b)),
        (KeyArg::String(s), KeyType::String) => Some(KeyArg::String(s.clone())),
        _ => None,
    }
}

/// How far a lookup by rendered key is the program's lookup, given the comparer in the
/// collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupRule {
    /// The comparer's equality is the rendering's: a key found is the program's answer, and
    /// a key not found is its `KeyNotFoundException`.
    Exact,
    /// A key found is the program's answer, a key not found proves nothing: the comparer
    /// may call a differently spelt key equal. `SortedDictionary<string, V>` under
    /// `Comparer<string>.Default`, which compares by the current culture -- and keys that
    /// compare equal cannot both be in the tree, so an ordinal match is the one it finds.
    FoundOnly,
}

/// The lookup rule for a collection, from its key type and its comparer's runtime type
/// (`None` for a null comparer), or `None` when the view must not answer at all. Every
/// comparer named is sealed or internal, so a program cannot subclass one into another
/// meaning.
///
/// * `ConcurrentDictionary<K,V>` (`Buckets`), `_tables._comparer`: for a value-type key,
///   null is the default (`EqualityComparer<TKey>.Default` is nulled in the constructor);
///   for a string key, the non-randomized ordinal wrapper it substitutes for the default
///   and for `StringComparer.Ordinal`, or the randomized ordinal one a rehash upgrades it to.
///   `OrdinalIgnoreCaseComparer` is neither (measured on `corpus/NodeViews`).
/// * `SortedDictionary<K,V>` (`Pairs`), `_set.comparer.keyComparer`: `Comparer<TKey>.Default`
///   is a `GenericComparer<TKey>`, which for the integral types, `char` and `bool` is their
///   own `CompareTo`, and for `string` is the culture's (`FoundOnly`); `StringComparer.Ordinal`
///   is `OrdinalCaseSensitiveComparer`.
pub fn lookup_rule(layout: Layout, key: KeyType, comparer: Option<&str>) -> Option<LookupRule> {
    const NON_RANDOMIZED_ORDINAL: &str = "System.Collections.Generic.NonRandomizedStringEqualityComparer.OrdinalComparer";
    const RANDOMIZED_ORDINAL: &str = "System.Collections.Generic.RandomizedStringEqualityComparer.OrdinalComparer";
    const GENERIC_COMPARER: &str = "System.Collections.Generic.GenericComparer`1";
    const ORDINAL: &str = "System.OrdinalCaseSensitiveComparer";
    match (layout, key, comparer) {
        (Layout::Buckets { .. }, KeyType::String, Some(NON_RANDOMIZED_ORDINAL | RANDOMIZED_ORDINAL)) => Some(LookupRule::Exact),
        (Layout::Buckets { .. }, KeyType::String, _) => None,
        (Layout::Buckets { .. }, _, None) => Some(LookupRule::Exact),
        (Layout::Pairs { .. }, KeyType::String, Some(ORDINAL)) => Some(LookupRule::Exact),
        (Layout::Pairs { .. }, KeyType::String, Some(GENERIC_COMPARER)) => Some(LookupRule::FoundOnly),
        (Layout::Pairs { .. }, KeyType::Integral(_) | KeyType::Char | KeyType::Bool, Some(GENERIC_COMPARER)) => Some(LookupRule::Exact),
        _ => None,
    }
}

/// `key.ToString()` for the `KeyNotFoundException` message both indexers format
/// (`SR.Arg_KeyNotFoundWithKey`): the number, the character, `True`/`False`, the text.
pub fn key_text(key: &KeyArg) -> String {
    match key {
        KeyArg::Integral { value, .. } => value.to_string(),
        KeyArg::Char(c) => char::from_u32(u32::from(*c)).map(String::from).unwrap_or_else(|| "\u{FFFD}".into()),
        KeyArg::Bool(b) => if *b { "True".into() } else { "False".into() },
        KeyArg::String(s) => s.clone(),
    }
}

/// The `KeyNotFoundException` the two indexers throw for a key that is not there.
pub fn key_not_found(key: &KeyArg) -> (&'static str, String) {
    ("System.Collections.Generic.KeyNotFoundException", format!("The given key '{}' was not present in the dictionary.", key_text(key)))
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
            "System.Collections.Immutable.ImmutableSortedSet`1",
            "System.Collections.Immutable.ImmutableHashSet`1",
            "System.Collections.Concurrent.ConcurrentBag`1",
            "System.Collections.Generic.Dictionary`2.KeyCollection",
            "System.Collections.Generic.SortedDictionary`2.ValueCollection",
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

    #[test]
    fn the_second_batch_is_recognised_by_name() {
        // ImmutableSortedSet<T>.Node is ImmutableList<T>.Node's shape; ImmutableHashSet<T> is
        // ImmutableDictionary's trie of single values, so its children are not keyed.
        assert_eq!(layout_for("System.Collections.Immutable.ImmutableSortedSet`1"), Some(Layout::Counted { root: "_root" }));
        let hash = layout_for("System.Collections.Immutable.ImmutableHashSet`1").unwrap();
        assert_eq!(hash, Layout::Trie { root: "_root", count: "_count", pairs: false });
        assert!(!hash.is_keyed());
        assert!(layout_for("System.Collections.Immutable.ImmutableDictionary`2").unwrap().is_keyed());
        let bag = layout_for("System.Collections.Concurrent.ConcurrentBag`1").unwrap();
        assert!(bag.is_walked() && !bag.is_keyed());
        // The `.Keys` / `.Values` objects, nested types named as metadata names them.
        for (name, part) in [
            ("System.Collections.Generic.Dictionary`2.KeyCollection", Part::Keys),
            ("System.Collections.Generic.Dictionary`2.ValueCollection", Part::Values),
            ("System.Collections.Generic.SortedDictionary`2.KeyCollection", Part::Keys),
            ("System.Collections.Generic.SortedDictionary`2.ValueCollection", Part::Values),
        ] {
            assert_eq!(layout_for(name), Some(Layout::Projected { field: "_dictionary", part }), "{name}");
        }
        // SortedList's key list is another layout, and not this one.
        assert_eq!(layout_for("System.Collections.Generic.SortedList`2.KeyList"), None);
        assert!(elements_are_keys("System.Collections.Immutable.ImmutableHashSet`1"));
        assert!(!elements_are_keys("System.Collections.Immutable.ImmutableList`1"));
    }

    #[test]
    fn a_bag_queue_is_read_from_its_tail_and_only_at_rest() {
        // corpus/NodeViews `bag`: the adder thread's queue holds 10, 20 in slots 0, 1 (head 0,
        // tail 2), and ToArray copies it backwards: 20 first. (This thread's reads the same:
        // 1, 2, 3 added and 3 popped back leaves tail 2 and adds-and-takes 2.)
        assert_eq!(bag_slots(0, 2, 2, 0, 0, 32), Some(vec![1, 0]));
        // Stolen from: the head has moved past what was stolen, and the count with it.
        assert_eq!(bag_slots(1, 3, 3, 1, 0, 32), Some(vec![2, 1]));
        // Wrapped round the ring.
        assert_eq!(bag_slots(31, 33, 2, 0, 0, 32), Some(vec![0, 31]));
        assert_eq!(bag_slots(5, 5, 0, 0, 0, 32), Some(vec![]));
        // A thread stopped inside an add or a take (`_currentOp` not None), or a steal that
        // has moved the head but not yet counted itself: not at rest, not read.
        assert_eq!(bag_slots(0, 2, 2, 0, 1, 32), None);
        assert_eq!(bag_slots(0, 2, 2, 0, 2, 32), None);
        assert_eq!(bag_slots(1, 2, 2, 0, 0, 32), None);
        // Counters that cannot be true, or a ring that is not one.
        assert_eq!(bag_slots(0, 40, 40, 0, 0, 32), None);
        assert_eq!(bag_slots(0, 1, 0, 1, 0, 32), None);
        assert_eq!(bag_slots(0, 1, 1, 0, 0, 3), None);
        assert_eq!(bag_slots(0, 0, 0, 0, 0, 0), None);
    }

    #[test]
    fn positional_indexing_reaches_the_windows_and_the_avl_lists() {
        for (name, exception) in [
            ("System.ArraySegment`1", "System.ArgumentOutOfRangeException"),
            ("System.Collections.Immutable.ImmutableList`1", "System.ArgumentOutOfRangeException"),
            ("System.Collections.Immutable.ImmutableSortedSet`1", "System.ArgumentOutOfRangeException"),
            ("System.Collections.Immutable.ImmutableArray`1", "System.IndexOutOfRangeException"),
        ] {
            let layout = layout_for(name).unwrap();
            assert!(indexes_by_position(layout), "{name}");
            assert_eq!(out_of_range(layout).map(|(e, _)| e), Some(exception), "{name}");
        }
        // The two messages differ: ThrowHelper's resource string, and Requires.Range's
        // parameterless ArgumentOutOfRangeException.
        assert!(out_of_range(layout_for("System.ArraySegment`1").unwrap()).unwrap().1.starts_with("Index was out of range."));
        assert!(out_of_range(layout_for("System.Collections.Immutable.ImmutableList`1").unwrap()).unwrap().1.starts_with("Specified argument"));
        // No indexer at all, or one by key: never positional.
        for name in [
            "System.Collections.Generic.LinkedList`1",
            "System.Collections.Generic.SortedSet`1",
            "System.Collections.Immutable.ImmutableHashSet`1",
            "System.Collections.Concurrent.ConcurrentBag`1",
            "System.Collections.Concurrent.ConcurrentDictionary`2",
            "System.Collections.Generic.SortedDictionary`2",
            "System.Collections.Immutable.ImmutableDictionary`2",
            "System.Collections.Generic.Dictionary`2.KeyCollection",
        ] {
            assert!(!indexes_by_position(layout_for(name).unwrap()), "{name}");
        }
        // List<T>'s past-the-end read predates this and stays where it is.
        assert_eq!(out_of_range(layout_for("System.Collections.Generic.List`1").unwrap()), None);
    }

    #[test]
    fn a_key_converts_as_csharp_converts_an_indexer_argument() {
        let int = |value: i128, constant: bool| KeyArg::Integral { value, ty: Integral::Int, constant };
        let long = KeyType::Integral(Integral::Long);
        // int widens to long; a constant int fits a byte key, a variable one does not.
        assert_eq!(convert_key(&int(20, false), long), Some(KeyArg::Integral { value: 20, ty: Integral::Long, constant: false }));
        assert!(convert_key(&int(7, true), KeyType::Integral(Integral::Byte)).is_some());
        assert!(convert_key(&int(7, false), KeyType::Integral(Integral::Byte)).is_none());
        assert!(convert_key(&int(300, true), KeyType::Integral(Integral::Byte)).is_none());
        // `concurrentInt[2L]`: long does not convert to int (CS1503), so the view declines.
        assert!(convert_key(&KeyArg::Integral { value: 2, ty: Integral::Long, constant: true }, KeyType::Integral(Integral::Int)).is_none());
        // A constant long converts to ulong when it is not negative.
        assert!(convert_key(&KeyArg::Integral { value: 2, ty: Integral::Long, constant: true }, KeyType::Integral(Integral::ULong)).is_some());
        assert!(convert_key(&KeyArg::Integral { value: -2, ty: Integral::Long, constant: true }, KeyType::Integral(Integral::ULong)).is_none());
        // char widens to int; an int does not become a char; a string is only a string.
        assert_eq!(convert_key(&KeyArg::Char(97), KeyType::Integral(Integral::Int)), Some(KeyArg::Integral { value: 97, ty: Integral::Int, constant: false }));
        assert!(convert_key(&int(97, true), KeyType::Char).is_none());
        assert!(convert_key(&KeyArg::String("a".into()), KeyType::Char).is_none());
        assert_eq!(convert_key(&KeyArg::String("a".into()), KeyType::String), Some(KeyArg::String("a".into())));
        assert!(convert_key(&KeyArg::Bool(true), KeyType::Integral(Integral::Int)).is_none());
    }

    #[test]
    fn a_lookup_by_rendering_is_answered_only_under_a_comparer_that_agrees_with_it() {
        let concurrent = layout_for("System.Collections.Concurrent.ConcurrentDictionary`2").unwrap();
        let sorted = layout_for("System.Collections.Generic.SortedDictionary`2").unwrap();
        let int = KeyType::Integral(Integral::Int);
        assert!(looks_up_by_key(concurrent) && looks_up_by_key(sorted));
        assert!(!looks_up_by_key(layout_for("System.Collections.Generic.Dictionary`2").unwrap()));
        // Measured on corpus/NodeViews: `concurrent` (no comparer given) holds the
        // non-randomized ordinal wrapper, `concurrentInt` a null comparer.
        assert_eq!(lookup_rule(concurrent, KeyType::String, Some("System.Collections.Generic.NonRandomizedStringEqualityComparer.OrdinalComparer")), Some(LookupRule::Exact));
        assert_eq!(lookup_rule(concurrent, KeyType::String, Some("System.Collections.Generic.RandomizedStringEqualityComparer.OrdinalComparer")), Some(LookupRule::Exact));
        assert_eq!(lookup_rule(concurrent, int, None), Some(LookupRule::Exact));
        // `concurrentIgnoreCase`: "a" finds "A" in the program, so the view must not answer.
        assert_eq!(lookup_rule(concurrent, KeyType::String, Some("System.Collections.Generic.NonRandomizedStringEqualityComparer.OrdinalIgnoreCaseComparer")), None);
        assert_eq!(lookup_rule(concurrent, int, Some("NodeViews.FirstLetter")), None);
        // `sortedInt`, `sortedOrdinal`, and `sortedDict`'s culture comparer: a key found is
        // the answer, a key not found is not a KeyNotFoundException.
        assert_eq!(lookup_rule(sorted, KeyType::Integral(Integral::Long), Some("System.Collections.Generic.GenericComparer`1")), Some(LookupRule::Exact));
        assert_eq!(lookup_rule(sorted, KeyType::String, Some("System.OrdinalCaseSensitiveComparer")), Some(LookupRule::Exact));
        assert_eq!(lookup_rule(sorted, KeyType::String, Some("System.Collections.Generic.GenericComparer`1")), Some(LookupRule::FoundOnly));
        assert_eq!(lookup_rule(sorted, int, Some("NodeViews.Descending")), None);
        assert_eq!(lookup_rule(sorted, int, None), None);
        // KeyNotFoundException's message is the key's ToString().
        assert_eq!(key_not_found(&KeyArg::String("b".into())).1, "The given key 'b' was not present in the dictionary.");
        assert_eq!(key_text(&KeyArg::Bool(true)), "True");
        assert_eq!(key_text(&KeyArg::Char(97)), "a");
        assert_eq!(key_text(&KeyArg::Integral { value: -25, ty: Integral::Long, constant: true }), "-25");
    }
}
