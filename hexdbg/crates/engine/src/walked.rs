//! The walked collection views (2026-10-24): the BCL collections whose elements are not one
//! array read in order -- `LinkedList<T>`, `SortedSet<T>` and `SortedDictionary<K,V>`, the
//! concurrent and immutable collections -- and the two array windows, `ArraySegment<T>`
//! and `ImmutableArray<T>`.
//!
//! The same rules as `collections.rs`, which holds the layouts and the walks themselves:
//! **a hardcoded reading of known layouts, never a func-eval and never the interpreter**,
//! so every func-eval mode shows the same view without running anything; recognised by
//! type identity; every field looked up by name, a missing one being no view
//! (`collections::refusal`, and the first node's fields checked here when the count is
//! read); every walk bounded by the collection's own count and by `WALK_CAP`, so a racing
//! or corrupt heap cannot keep a request walking. What a walk cannot reach is said in
//! that element's place.
//!
//! The order is the BCL's own enumeration order, read off each type's `GetEnumerator` at
//! v10.0.13: a linked list from its head, a tree in order, a concurrent dictionary bucket
//! by bucket, a concurrent queue segment by segment from each one's head, a concurrent
//! stack from its top, an immutable dictionary's buckets in hash order and each bucket's
//! first pair before the ones that collided with it.

use icordebug::*;

use crate::collections::{self, Layout, Part, Step, BAG_QUEUE, BUCKET, CONCURRENT_NODE, COUNTED_NODE, LINKED_NODE, PAIR, SEGMENT, STACK_NODE, TABLES, TREE_NODE, TRIE_NODE};
use crate::module::Modules;
use crate::values::{self, Backing};

type V = ComPtr<ICorDebugValue>;

/// What a view's indexer throws, answered out of the view without running it (2026-10-25):
/// past the end of a windowed or walked view, or a key not in a keyed one. The program's own
/// exception, by type and message. Today an engine-raised throw is carried as the message
/// the surface renders, as `values::view_element`'s own past-the-end read for `List<T>` is;
/// when the evaluator's typed throw lands (`Error::Thrown`, EVALUATOR.md section 8 question
/// 4) this is the one place that becomes `Error::thrown(type_name, sentence, None)`.
pub(crate) fn threw(type_name: &str, message: &str) -> crate::Error {
    crate::Error::Message(format!("{type_name}: {message}"))
}

/// One element a walk reached: its value, its key where the collection is a dictionary,
/// and its path from the object the view reads.
pub(crate) struct Element {
    pub(crate) value: V,
    pub(crate) key: Option<V>,
    pub(crate) path: Vec<Step>,
}

/// An element, or why it could not be read.
pub(crate) type Slot = std::result::Result<Element, String>;

fn field(v: &V, name: &str, modules: &Modules) -> Option<V> {
    values::member(v, name, modules, None).ok()
}

/// The object a reference points at; `None` for null.
fn object(v: V) -> Option<V> {
    let p = values::peel(&v).ok()?;
    (!p.is_null).then_some(p.value)
}

/// A reference field's object; `None` for null or missing.
fn node(v: &V, name: &str, modules: &Modules) -> Option<V> {
    field(v, name, modules).and_then(object)
}

fn int(v: &V) -> Option<i64> {
    let p = values::peel(v).ok()?;
    if p.is_null {
        return None;
    }
    Some(values::le_i64(&values::read_generic(&p.value).ok()?))
}

fn int_field(v: &V, name: &str, modules: &Modules) -> Option<i64> {
    int(&field(v, name, modules)?)
}

fn count_field(v: &V, name: &str, modules: &Modules) -> Option<usize> {
    usize::try_from(int_field(v, name, modules)?).ok()
}

/// The identity of an object, to tell a linked list's head when the walk comes round to it.
fn address(v: &V) -> Option<u64> {
    let mut a = 0u64;
    com_call!(v, GetAddress, &mut a).ok()?;
    Some(a)
}

fn same(a: &V, b: &V) -> bool {
    matches!((address(a), address(b)), (Some(x), Some(y)) if x == y)
}

/// An array field: `Some(None)` for a null one, `None` for one missing or not an array.
fn array(v: &V) -> Option<Option<(ComPtr<ICorDebugArrayValue>, usize)>> {
    let p = values::peel(v).ok()?;
    if p.is_null {
        return Some(None);
    }
    let a = p.value.cast::<ICorDebugArrayValue>().ok()?;
    let mut n = 0u32;
    com_call!(a, GetCount, &mut n).ok()?;
    Some(Some((a, n as usize)))
}

fn at(a: &ComPtr<ICorDebugArrayValue>, i: usize) -> Option<V> {
    com_get!(a, GetElementAtPosition => ICorDebugValue, i as u32).ok()
}

/// Whether every one of `names` is a field of `v`: the first node's check, so a layout whose
/// nodes have moved is no view rather than a view of unreadable elements.
fn has_all(v: &V, names: &[&str], modules: &Modules) -> bool {
    names.iter().all(|n| field(v, n, modules).is_some())
}

/// An AVL node that is not the shared empty sentinel, whose `_left` is null.
fn non_empty(v: V, left: &str, modules: &Modules) -> Option<V> {
    node(&v, left, modules).map(|_| v)
}

/// A `ConcurrentQueueSegment<T>` as the view reads it.
struct Segment {
    head: i32,
    count: usize,
    slots: ComPtr<ICorDebugArrayValue>,
    mask: i32,
}

/// The segments of a `ConcurrentQueue<T>` from its head, with what each holds; `None` when a
/// segment is not the expected shape (no view).
fn segments(me: &V, head: &str, modules: &Modules) -> Option<Vec<Segment>> {
    let mut out = Vec::new();
    let mut current = node(me, head, modules);
    while let Some(segment) = current {
        if out.len() >= collections::WALK_CAP {
            return None;
        }
        let positions = field(&segment, SEGMENT.positions, modules)?;
        let h = i32::try_from(int_field(&positions, SEGMENT.head, modules)?).ok()?;
        let t = i32::try_from(int_field(&positions, SEGMENT.tail, modules)?).ok()?;
        let (slots, length) = array(&field(&segment, SEGMENT.slots, modules)?)??;
        let mask = i32::try_from(int_field(&segment, SEGMENT.mask, modules)?).ok()?;
        if i64::from(mask) != length as i64 - 1 {
            return None;
        }
        if length > 0 && !has_all(&at(&slots, 0)?, &[SEGMENT.item, SEGMENT.sequence], modules) {
            return None;
        }
        let count = collections::segment_count(h, t, length)?;
        out.push(Segment { head: h, count, slots, mask });
        current = node(&segment, SEGMENT.next, modules);
    }
    Some(out)
}

/// A `ConcurrentBag<T>.WorkStealingQueue` as the view reads it: its count, and where its
/// elements are in `ToArray`'s order, or `None` when it is not at rest.
struct BagQueue {
    count: i32,
    array: Option<ComPtr<ICorDebugArrayValue>>,
    slots: Option<Vec<usize>>,
}

/// The queues of a `ConcurrentBag<T>` from `head` along `_nextQueue`, the order
/// `CopyFromEachQueueToArray` copies them in; `None` when a queue is not the expected shape
/// (no view). The first queue's fields are all checked, so a layout that has moved is no
/// view rather than a view of unreadable elements.
fn bag_queues(me: &V, head: &str, modules: &Modules) -> Option<Vec<BagQueue>> {
    let q = BAG_QUEUE;
    let mut out = Vec::new();
    let mut current = node(me, head, modules);
    while let Some(queue) = current {
        if out.len() >= collections::WALK_CAP {
            return None;
        }
        let read = |name: &str| int_field(&queue, name, modules).and_then(|v| i32::try_from(v).ok());
        let (h, t, added, stolen, operation) = (read(q.head)?, read(q.tail)?, read(q.added)?, read(q.stolen)?, read(q.operation)?);
        let (array, length) = array(&field(&queue, q.array, modules)?)??;
        let mask = read(q.mask)?;
        if i64::from(mask) != length as i64 - 1 {
            return None;
        }
        let count = added.checked_sub(stolen)?;
        let slots = collections::bag_slots(h, t, added, stolen, operation, length);
        out.push(BagQueue { count, array: Some(array), slots });
        current = node(&queue, q.next, modules);
    }
    Some(out)
}

/// How many elements a walked or windowed view has, cheaply where the type keeps a count;
/// `None` when the fields are not what the layout expects, which is no view. The first
/// node's fields are checked here, once, rather than found missing element by element.
pub(crate) fn count(object: &ComPtr<ICorDebugObjectValue>, layout: Layout, modules: &Modules) -> Option<usize> {
    let me = object.cast::<ICorDebugValue>().ok()?;
    match layout {
        Layout::Linked { head, count } => {
            let n = count_field(&me, count, modules)?;
            match node(&me, head, modules) {
                Some(first) => has_all(&first, &[LINKED_NODE.next, LINKED_NODE.item], modules).then_some(n),
                None => (n == 0).then_some(0),
            }
        }
        Layout::Tree { root, count } => {
            let n = count_field(&me, count, modules)?;
            match node(&me, root, modules) {
                Some(r) => has_all(&r, &[TREE_NODE.left, TREE_NODE.right, TREE_NODE.item], modules).then_some(n),
                None => (n == 0).then_some(0),
            }
        }
        Layout::Counted { root } => {
            let r = node(&me, root, modules)?;
            if !has_all(&r, &[COUNTED_NODE.left, COUNTED_NODE.right, COUNTED_NODE.item, COUNTED_NODE.count], modules) {
                return None;
            }
            count_field(&r, COUNTED_NODE.count, modules)
        }
        Layout::Trie { root, count, .. } => {
            let r = node(&me, root, modules)?;
            if !has_all(&r, &[TRIE_NODE.left, TRIE_NODE.right, TRIE_NODE.bucket], modules) {
                return None;
            }
            count_field(&me, count, modules)
        }
        Layout::Buckets { tables } => {
            let t = node(&me, tables, modules)?;
            let (buckets, length) = array(&field(&t, TABLES.buckets, modules)?)??;
            if length > 0 && field(&at(&buckets, 0)?, TABLES.head, modules).is_none() {
                return None;
            }
            let (counts, locks) = array(&field(&t, TABLES.counts, modules)?)??;
            let mut n = 0usize;
            for i in 0..locks.min(collections::WALK_CAP) {
                n = n.checked_add(usize::try_from(int(&at(&counts, i)?)?).ok()?)?;
            }
            Some(n)
        }
        Layout::Segments { head } => Some(segments(&me, head, modules)?.iter().map(|s| s.count).sum()),
        // `DangerousCount`, which `Count` returns once the bag is frozen: each queue's adds
        // and takes less its steals, summed. A queue not at rest still counts, as the
        // program's own count would once it had waited; its elements are said in place.
        Layout::Bag { head } => {
            let mut n = 0usize;
            for queue in bag_queues(&me, head, modules)? {
                n = n.checked_add(usize::try_from(queue.count).ok()?)?;
            }
            Some(n)
        }
        Layout::Chain { head } => {
            // No count field: the count is the walk, and a walk that reaches the cap has no
            // honest count to give, so no view.
            let mut n = 0usize;
            let mut current = node(&me, head, modules);
            if let Some(top) = &current {
                if !has_all(top, &[STACK_NODE.value, STACK_NODE.next], modules) {
                    return None;
                }
            }
            while let Some(c) = current {
                n += 1;
                if n > collections::WALK_CAP {
                    return None;
                }
                current = node(&c, STACK_NODE.next, modules);
            }
            Some(n)
        }
        Layout::Window { array: a, offset, count } => {
            let off = count_field(&me, offset, modules)?;
            let n = count_field(&me, count, modules)?;
            match array(&field(&me, a, modules)?)? {
                // The default segment: no array, and nothing in it.
                None => (off == 0 && n == 0).then_some(0),
                Some((_, length)) => (off.checked_add(n)? <= length).then_some(n),
            }
        }
        // A default `ImmutableArray<T>` has no array: "Uninitialized", and no view.
        Layout::Whole { array: a } => Some(array(&field(&me, a, modules)?)??.1),
        _ => None,
    }
}

/// `count` elements of a walked or windowed view, `start..end`, each with its path from the
/// object the view reads.
pub(crate) fn elements(view: &Backing, modules: &Modules, start: usize, end: usize) -> Vec<Slot> {
    let end = end.min(view.count);
    if start >= end {
        return Vec::new();
    }
    let Ok(me) = view.object.cast::<ICorDebugValue>() else {
        return (start..end).map(|_| Err("the collection could not be read".to_string())).collect();
    };
    let found = match view.layout {
        Layout::Linked { head, .. } => collections::ring(
            node(&me, head, modules),
            view.count,
            start,
            end,
            LINKED_NODE.next,
            |n| node(n, LINKED_NODE.next, modules),
            same,
        )
        .into_iter()
        .map(|f| f.map(|(n, steps)| (n, [vec![Step::Field(head)], steps].concat())))
        .map(|f| item(f, LINKED_NODE.item, modules))
        .collect(),
        Layout::Tree { root, .. } => collections::in_order(
            node(&me, root, modules),
            view.count,
            start,
            end,
            TREE_NODE.left,
            TREE_NODE.right,
            |n, right| node(n, if right { TREE_NODE.right } else { TREE_NODE.left }, modules),
        )
        .into_iter()
        .map(|f| f.map(|(n, steps)| (n, [vec![Step::Field(root)], steps].concat())))
        .map(|f| item(f, TREE_NODE.item, modules))
        .collect(),
        Layout::Counted { root } => match node(&me, root, modules) {
            Some(r) => (start..end).map(|i| counted(&r, i, modules).map(|(n, steps)| (n, [vec![Step::Field(root)], steps].concat()))).map(|f| item(f, COUNTED_NODE.item, modules)).collect(),
            None => (start..end).map(|_| Err("the list has no root node".to_string())).collect(),
        },
        Layout::Trie { root, pairs, .. } => trie(&me, root, view.count, start, end, pairs, modules),
        Layout::Bag { head } => bag(&me, head, view.count, start, end, modules),
        Layout::Buckets { tables } => buckets(&me, tables, view.count, start, end, modules),
        Layout::Segments { head } => queue(&me, head, start, end, modules),
        Layout::Chain { head } => collections::ring(node(&me, head, modules), view.count, start, end, STACK_NODE.next, |n| node(n, STACK_NODE.next, modules), |_, _| false)
            .into_iter()
            .map(|f| f.map(|(n, steps)| (n, [vec![Step::Field(head)], steps].concat())))
            .map(|f| item(f, STACK_NODE.value, modules))
            .collect(),
        Layout::Window { array: a, offset, .. } => {
            let off = count_field(&me, offset, modules).unwrap_or(0);
            sliced(&me, a, off, start, end, modules)
        }
        Layout::Whole { array: a } => sliced(&me, a, 0, start, end, modules),
        _ => Vec::new(),
    };
    if view.pairs {
        found.into_iter().map(|slot| slot.and_then(|e| pair(e, modules)).map(|e| half(e, view.project))).collect()
    } else {
        found
    }
}

/// One half of a pair, for a `KeyCollection` or `ValueCollection` (`Layout::Projected`): the
/// key, on a path ending in the pair's `key` field, or the value without its key. The
/// whole pair when nothing is projected.
fn half(e: Element, project: Option<Part>) -> Element {
    match (project, e.key) {
        (Some(Part::Keys), Some(key)) => {
            let mut path = e.path;
            // The pair's path ends in its `value` field; the key is beside it.
            path.pop();
            path.push(Step::Field(PAIR.key));
            Element { value: key, key: None, path }
        }
        (Some(Part::Values), _) => Element { value: e.value, key: None, path: e.path },
        (_, key) => Element { value: e.value, key, path: e.path },
    }
}

/// `ConcurrentBag<T>`: queue by queue, each from its tail, as `ToArray` copies it; a queue
/// stopped in the middle of an add, a take or a steal is said in the place of each of its
/// elements rather than read half-changed.
fn bag(me: &V, head: &'static str, count: usize, start: usize, end: usize, modules: &Modules) -> Vec<Slot> {
    let Some(queues) = bag_queues(me, head, modules) else {
        return (start..end).map(|_| Err("the bag's queues could not be read".to_string())).collect();
    };
    let mut out = Vec::with_capacity(end - start);
    let mut at_ = 0usize;
    for (q, queue) in queues.iter().enumerate() {
        let size = usize::try_from(queue.count).unwrap_or(0);
        for k in 0..size {
            let i = at_ + k;
            if i >= end {
                return out;
            }
            if i < start {
                continue;
            }
            let slot = match (&queue.slots, &queue.array) {
                (Some(slots), Some(array_)) => {
                    let index = slots[k];
                    at(array_, index).map(|value| Element {
                        value,
                        key: None,
                        path: vec![Step::Field(head), Step::Walk(BAG_QUEUE.next, q as u32), Step::Field(BAG_QUEUE.array), Step::Index(index as u32)],
                    })
                    .ok_or_else(|| "a slot could not be read".to_string())
                }
                _ => Err("an add, take or steal on this element's queue had not finished when the program stopped".to_string()),
            };
            out.push(slot);
        }
        at_ += size;
    }
    if at_ < end {
        out.extend((at_.max(start)..end).map(|_| Err(format!("the bag holds {at_} elements, but its count is {count}"))));
    }
    out
}

/// A node's element, read out of its `item` field, with that field on the path.
fn item(found: collections::Found<V>, item: &'static str, modules: &Modules) -> Slot {
    let (node, mut path) = found?;
    let value = field(&node, item, modules).ok_or_else(|| format!("a node has no field '{item}'"))?;
    path.push(Step::Field(item));
    Ok(Element { value, key: None, path })
}

/// A `KeyValuePair<K,V>` element as a dictionary's child: keyed by `key`, valued by `value`.
fn pair(e: Element, modules: &Modules) -> Slot {
    let key = field(&e.value, PAIR.key, modules).ok_or("a pair has no key")?;
    let value = field(&e.value, PAIR.value, modules).ok_or("a pair has no value")?;
    let mut path = e.path;
    path.push(Step::Field(PAIR.value));
    Ok(Element { value, key: Some(key), path })
}

/// Element `i` of an `ImmutableList<T>`-shaped tree from `root`, by descent.
fn counted(root: &V, i: usize, modules: &Modules) -> collections::Found<V> {
    collections::descend(
        root.clone(),
        i,
        COUNTED_NODE.left,
        COUNTED_NODE.right,
        |n| count_field(n, COUNTED_NODE.count, modules),
        |n, right| node(n, if right { COUNTED_NODE.right } else { COUNTED_NODE.left }, modules),
    )
}

/// Slots `offset + start .. offset + end` of an array field.
fn sliced(me: &V, a: &'static str, offset: usize, start: usize, end: usize, modules: &Modules) -> Vec<Slot> {
    let Some(Some((array, length))) = field(me, a, modules).and_then(|v| array(&v)) else {
        return (start..end).map(|_| Err("the array could not be read".to_string())).collect();
    };
    (start..end)
        .map(|i| {
            let slot = offset + i;
            if slot >= length {
                return Err("element is outside the backing array".to_string());
            }
            let value = at(&array, slot).ok_or("the element could not be read")?;
            Ok(Element { value, key: None, path: vec![Step::Field(a), Step::Index(slot as u32)] })
        })
        .collect()
}

/// `ImmutableDictionary<K,V>` (`pairs`) and `ImmutableHashSet<T>`: the trie's buckets in order,
/// each its first element and then its collisions, `start..end` of `count`.
fn trie(me: &V, root: &'static str, count: usize, start: usize, end: usize, pairs: bool, modules: &Modules) -> Vec<Slot> {
    let mut children = |n: &V, right: bool| node(n, if right { TRIE_NODE.right } else { TRIE_NODE.left }, modules).and_then(|c| non_empty(c, TRIE_NODE.left, modules));
    let first = node(me, root, modules).and_then(|r| non_empty(r, TRIE_NODE.left, modules));
    let mut walk = collections::InOrder::new(first, TRIE_NODE.left, TRIE_NODE.right, &mut children);
    let mut out = Vec::with_capacity(end - start);
    let mut at_ = 0usize;
    while at_ < end {
        let (n, steps) = match walk.next(&mut children) {
            Some(Ok(found)) => found,
            Some(Err(why)) => {
                out.extend((at_.max(start)..end).map(|_| Err(why.clone())));
                return out;
            }
            None => break,
        };
        let mut base = vec![Step::Field(root)];
        base.extend(steps);
        base.push(Step::Field(TRIE_NODE.bucket));
        let Some(bucket) = field(&n, TRIE_NODE.bucket, modules) else {
            out.extend((at_.max(start)..end).map(|_| Err("a bucket could not be read".to_string())));
            return out;
        };
        let more = node(&bucket, BUCKET.more, modules);
        let extra = more.as_ref().and_then(|m| count_field(m, COUNTED_NODE.count, modules)).unwrap_or(0);
        let size = 1 + extra;
        if at_ + size <= start {
            at_ += size;
            continue;
        }
        for k in 0..size {
            let i = at_ + k;
            if i >= end {
                break;
            }
            if i < start {
                continue;
            }
            let slot = if k == 0 {
                field(&bucket, BUCKET.first, modules)
                    .map(|value| Element { value, key: None, path: [base.clone(), vec![Step::Field(BUCKET.first)]].concat() })
                    .ok_or_else(|| "a bucket's first pair could not be read".to_string())
            } else {
                match &more {
                    Some(m) => item(counted(m, k - 1, modules), COUNTED_NODE.item, modules).map(|mut e| {
                        e.path = [base.clone(), vec![Step::Field(BUCKET.more)], e.path].concat();
                        e
                    }),
                    None => Err("a bucket's collisions could not be read".to_string()),
                }
            };
            out.push(if pairs { slot.and_then(|e| pair(e, modules)) } else { slot });
        }
        at_ += size;
    }
    if at_ < end {
        out.extend((at_.max(start)..end).map(|_| Err(format!("the dictionary holds {at_} pairs, but its count is {count}"))));
    }
    out
}

/// `ConcurrentDictionary<K,V>`: bucket by bucket, each chain from its head.
fn buckets(me: &V, tables: &'static str, count: usize, start: usize, end: usize, modules: &Modules) -> Vec<Slot> {
    let array_of = node(me, tables, modules).and_then(|t| field(&t, TABLES.buckets, modules)).and_then(|b| array(&b)).flatten();
    let Some((array_, length)) = array_of else {
        return (start..end).map(|_| Err("the bucket array could not be read".to_string())).collect();
    };
    collections::chains(
        length,
        count,
        start,
        end,
        |b| at(&array_, b).and_then(|v| node(&v, TABLES.head, modules)),
        |n| node(n, CONCURRENT_NODE.next, modules),
    )
    .into_iter()
    .map(|f| {
        let (b, hops, n) = f?;
        let key = field(&n, CONCURRENT_NODE.key, modules).ok_or("a node has no key")?;
        let value = field(&n, CONCURRENT_NODE.value, modules).ok_or("a node has no value")?;
        let path = vec![
            Step::Field(tables),
            Step::Field(TABLES.buckets),
            Step::Index(b as u32),
            Step::Field(TABLES.head),
            Step::Walk(CONCURRENT_NODE.next, hops),
            Step::Field(CONCURRENT_NODE.value),
        ];
        Ok(Element { value, key: Some(key), path })
    })
    .collect()
}

/// `ConcurrentQueue<T>`: segment by segment from the head, each from its own head position.
fn queue(me: &V, head: &'static str, start: usize, end: usize, modules: &Modules) -> Vec<Slot> {
    let Some(segments) = segments(me, head, modules) else {
        return (start..end).map(|_| Err("the queue's segments could not be read".to_string())).collect();
    };
    let mut out = Vec::with_capacity(end - start);
    let mut at_ = 0usize;
    for (s, segment) in segments.iter().enumerate() {
        if at_ >= end {
            break;
        }
        for k in 0..segment.count {
            let i = at_ + k;
            if i >= end {
                break;
            }
            if i < start {
                continue;
            }
            let position = segment.head.wrapping_add(k as i32);
            let index = (position & segment.mask) as usize;
            let slot = at(&segment.slots, index).ok_or_else(|| "a slot could not be read".to_string()).and_then(|slot| {
                let sequence = int_field(&slot, SEGMENT.sequence, modules).ok_or("a slot has no sequence number")?;
                if !collections::slot_ready(sequence as i32, position) {
                    return Err("an enqueue of this element has not finished".to_string());
                }
                let value = field(&slot, SEGMENT.item, modules).ok_or("a slot has no item")?;
                let path = vec![Step::Field(head), Step::Walk(SEGMENT.next, s as u32), Step::Field(SEGMENT.slots), Step::Index(index as u32), Step::Field(SEGMENT.item)];
                Ok(Element { value, key: None, path })
            });
            out.push(slot);
        }
        at_ += segment.count;
    }
    out
}
