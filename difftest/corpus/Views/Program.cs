using System.Collections.ObjectModel;
using System.Diagnostics;

namespace Views;

/// <summary>
/// ROADMAP §4C: collection and dictionary views, and the <c>Raw View</c> node that has to
/// sit beside one.
///
/// A view is the presentation that makes a <c>List&lt;T&gt;</c> read as its elements
/// rather than as <c>_items</c> / <c>_size</c> / <c>_version</c>. <c>corpus/Collections</c>
/// already asks whether the BCL containers are expanded at all; what it cannot ask is how,
/// and several of the questions a view has to answer are invisible there:
///
/// <list type="bullet">
/// <item>A dictionary and a set with a <b>removed</b> element, so the entry array has a
/// free slot in the middle. The live-entry rule these depend on cannot be exercised by a
/// collection that has only ever been added to, and an engine that ignores it reports a
/// stale key at the wrong index.</item>
/// <item>A queue whose circular buffer has <b>wrapped</b>, so <c>_head</c> is past
/// <c>_tail</c> and reading the backing array in order gives the wrong sequence.</item>
/// <item>A <see cref="Stack{T}"/>, which enumerates in the <b>reverse</b> of its backing
/// array's order.</item>
/// <item>A list whose backing array is <b>longer than its count</b> — the default growth
/// leaves stale elements past <c>_size</c> that must not appear.</item>
/// <item>Tree- and node-backed collections, which have no backing array to read at all and
/// must fall back to the raw expansion rather than guess.</item>
/// <item>A <see cref="SortedList{TKey, TValue}"/>, array-backed but as two <b>parallel</b>
/// arrays in key order, so the pair at <c>i</c> is <c>keys[i]</c> and <c>values[i]</c> and
/// a removal shifts both rather than leaving a hole.</item>
/// </list>
///
/// The last group is the point of the fallback rule: a view here is a hardcoded reading of
/// a known layout, because the general mechanism — <c>[DebuggerTypeProxy]</c>, which the
/// BCL puts on all of these — needs a func-eval and is Phase 3.
/// </summary>
public static class Program
{
    public static void Main()
    {
        // A count shorter than the backing array: List<int> grows 0, 4, 8, so three
        // elements leave a fourth slot holding a default that is not an element.
        var few = new List<int> { 1, 2, 3 };

        // Elements that are rendered, not just counted.
        var words = new List<string> { "alpha", "beta" };

        // The empty and null ends of the same type. A view of nothing still has a count;
        // a null reference has no view at all.
        var empty = new List<int>();
        List<int>? missing = null;

        // Past any paging boundary an engine uses.
        var big = new List<int>();
        for (var i = 0; i < 1000; i++)
        {
            big.Add(i); // BREAK: bigadd
        }

        // A free slot in the middle of the entry array: "b" is entry 1, and removing it
        // leaves a hole that iteration has to skip while "c" stays at entry 2.
        var dict = new Dictionary<string, int> { ["a"] = 1, ["b"] = 2, ["c"] = 3 };
        dict.Remove("b");

        var emptyDict = new Dictionary<string, int>();

        // The same hole, in the type whose entry fields are spelled differently.
        var set = new HashSet<string> { "x", "y", "z" };
        set.Remove("y");

        // A circular buffer that has wrapped: four in, three out, two more in, so the
        // live elements are 4, 5, 6 and the backing array reads 5, 6, _, 4.
        var wrapped = new Queue<int>();
        for (var i = 1; i <= 4; i++)
        {
            wrapped.Enqueue(i); // BREAK: enqueue
        }
        wrapped.Dequeue(); // BREAK: dequeue1
        wrapped.Dequeue(); // BREAK: dequeue2
        wrapped.Dequeue();
        wrapped.Enqueue(5); // BREAK: wrapped5
        wrapped.Enqueue(6);

        // Enumerates 3, 2, 1 — the reverse of its backing array.
        var stack = new Stack<int>();
        stack.Push(1); // BREAK: push1
        stack.Push(2);
        stack.Push(3);

        // A view whose elements have views of their own.
        var nested = new List<List<int>> { new() { 1, 2 }, new() { 3 } };

        // A view composing with [DebuggerDisplay] (§4C's first attribute, done): each
        // element is rendered by its own display, and the dictionary's value side too.
        var points = new List<Point> { new(1, 2), new(3, 4) };
        var byName = new Dictionary<string, Point> { ["origin"] = new(0, 0), ["unit"] = new(1, 1) };

        // Node- and tree-backed: no backing array, so no view. These are here to measure
        // the fallback, not to be viewed.
        var linked = new LinkedList<int>();
        linked.AddLast(1);
        linked.AddLast(2);
        var sorted = new SortedDictionary<string, int> { ["b"] = 2, ["a"] = 1 };
        var sortedSet = new SortedSet<int> { 3, 1, 2 };

        // Array-backed but through a wrapper, which is where a naive "has an _items field"
        // rule and a real type check disagree.
        var observable = new ObservableCollection<int> { 7, 8 };

        // Array-backed, but as two parallel arrays kept in key order rather than one array
        // of entries: keys[i] and values[i] are a pair and _size says how many. Added out
        // of order, and with one removed, because a removal shifts both arrays down and
        // clears only the reference-typed one — so past _size a real-looking value sits
        // against a null key, and an engine that read one array without the other would
        // pair the wrong two. Declared last so the locals before it keep their indices.
        var sortedList = new SortedList<string, int> { ["c"] = 3, ["a"] = 1, ["b"] = 2 };
        sortedList.Remove("b");

        Console.WriteLine($"[views] few={few.Count} words={words.Count} empty={empty.Count} " +
                          $"missing={missing?.Count ?? -1} big={big.Count} dict={dict.Count} " +
                          $"emptyDict={emptyDict.Count} set={set.Count} wrapped={wrapped.Count} " +
                          $"stack={stack.Count} nested={nested.Count} points={points.Count} " +
                          $"byName={byName.Count} linked={linked.Count} sorted={sorted.Count} " +
                          $"sortedSet={sortedSet.Count} sortedList={sortedList.Count} " +
                          $"observable={observable.Count}"); // BREAK: views
    }
}

/// <summary>An element with a display of its own, so a view and §4C's first attribute meet.</summary>
[DebuggerDisplay("({X}, {Y})")]
public readonly struct Point(int x, int y)
{
    public int X { get; } = x;
    public int Y { get; } = y;
}
