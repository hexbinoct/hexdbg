using System.Collections.Concurrent;
using System.Collections.Immutable;
using System.Collections.ObjectModel;
using System.Diagnostics;

namespace NodeViews;

/// <summary>
/// ROADMAP §4C, the second half of the collection views: the BCL collections whose elements
/// are not one array read in order. <c>corpus/Views</c> measured the array-backed ones and
/// carried a linked list and two trees only to measure the fallback; this program is the
/// one each of the walked views is checked against, element by element.
///
/// Every local asks a question a naive reading gets plausibly wrong:
/// <list type="bullet">
/// <item>A linked list whose <b>head is not the first node added</b> (an <c>AddFirst</c>)
/// and with a node <b>removed from the middle</b>, so the circular <c>next</c> chain is the
/// only thing that knows the order.</item>
/// <item>Trees filled <b>out of order</b> and with removals, so the in-order walk is the
/// only order there is; one with a <b>descending comparer</b>, so a debugger that sorted
/// the elements itself would be caught; a <b>view between</b> two bounds, which shares the
/// underlying tree and must not be walked as if it were the whole of it.</item>
/// <item>A <c>SortedDictionary</c>, which is a tree of <c>KeyValuePair</c>s inside a
/// wrapper.</item>
/// <item>A <c>ConcurrentQueue</c> long enough to need a <b>second segment</b> and
/// dequeued from, and a <c>ConcurrentStack</c>, which has no count field at all.</item>
/// <item>A <c>ConcurrentDictionary</c> with a removal.</item>
/// <item>The immutable collections: an array, an AVL list, and a hash trie with a
/// <b>hash collision</b> forced by its comparer, so one bucket holds more than one
/// pair.</item>
/// <item>An <c>ArraySegment</c> that starts past the array's first slot and ends before
/// its last, and the default (null) one.</item>
/// <item>A <c>PriorityQueue</c>, whose array is a heap: its order is not the order the
/// elements come out in. Not viewed (difftest/README.md says why), here to measure that.</item>
/// </list>
/// </summary>
public static class Program
{
    public static void Main()
    {
        // 0, 1, 3: AddFirst moves the head, and Remove(2) unlinks a middle node.
        var linked = new LinkedList<int>();
        linked.AddLast(1);
        linked.AddLast(2);
        linked.AddLast(3);
        linked.AddFirst(0);
        linked.Remove(2);

        var linkedWords = new LinkedList<string>(["alpha", "beta"]);
        var emptyLinked = new LinkedList<int>();

        // Past any paging boundary, and long enough that a walk is the cost.
        var bigLinked = new LinkedList<int>();
        for (var i = 0; i < 1000; i++)
        {
            bigLinked.AddLast(i);
        }

        // Added out of order, two removed: in order it is 1, 2, 4, 5, 6, 8, 9.
        var sortedSet = new SortedSet<int> { 5, 3, 8, 1, 4, 7, 9, 2, 6 };
        sortedSet.Remove(3);
        sortedSet.Remove(7);

        // The tree's order is the comparer's: 9, 6, 2.
        var descending = new SortedSet<int>(Comparer<int>.Create((a, b) => b.CompareTo(a))) { 2, 9, 6 };

        // 4, 5, 6 -- a TreeSubSet over sortedSet's own tree, bounded by 3 and 7.
        var between = sortedSet.GetViewBetween(3, 7);

        var bigSorted = new SortedSet<int>();
        for (var i = 999; i >= 0; i--)
        {
            bigSorted.Add(i);
        }

        // A tree of KeyValuePairs inside a wrapper: a, b, d.
        var sortedDict = new SortedDictionary<string, int> { ["d"] = 4, ["b"] = 2, ["a"] = 1, ["c"] = 3 };
        sortedDict.Remove("c");

        // Two segments: the first holds 32, so 40 in and 5 out leaves 5..31 in the first
        // and 32..39 in the second.
        var queue = new ConcurrentQueue<int>();
        for (var i = 0; i < 40; i++)
        {
            queue.Enqueue(i);
        }
        for (var i = 0; i < 5; i++)
        {
            queue.TryDequeue(out _);
        }

        // 3, 2, 1, the last pushed first, and no count field.
        var stack = new ConcurrentStack<int>();
        stack.Push(1);
        stack.Push(2);
        stack.Push(3);

        var concurrent = new ConcurrentDictionary<string, int>();
        concurrent["a"] = 1;
        concurrent["b"] = 2;
        concurrent["c"] = 3;
        concurrent.TryRemove("b", out _);

        var immArray = ImmutableArray.Create(10, 20, 30);
        var defaultArray = default(ImmutableArray<int>);

        // An AVL list: 0..9 with 4 removed.
        var immList = ImmutableList.CreateRange(Enumerable.Range(0, 10)).Remove(4);
        var bigImmList = ImmutableList.CreateRange(Enumerable.Range(0, 1000));

        // A hash trie whose comparer hashes "x" and "xx" alike, so one bucket holds two.
        var immDict = ImmutableDictionary.Create<string, int>(new FirstLetter())
            .Add("x", 1).Add("y", 2).Add("xx", 3);

        // Slots 2..4 of 0..5, and the default segment, which has no array.
        var segment = new ArraySegment<int>([0, 1, 2, 3, 4, 5], 2, 3);
        var defaultSegment = default(ArraySegment<int>);

        var observable = new ObservableCollection<string> { "one", "two" };

        // A heap: the array reads lowest-priority first and then whatever the sift left.
        var pq = new PriorityQueue<string, int>();
        pq.Enqueue("c", 3);
        pq.Enqueue("a", 1);
        pq.Enqueue("d", 4);
        pq.Enqueue("b", 2);

        var points = new LinkedList<Point>([new(1, 2), new(3, 4)]);

        // 2026-10-25, the second batch. An AVL set filled out of order, one removed: 1, 3,
        // 5, 7; and one whose comparer descends, so its order is the comparer's: 9, 6, 2.
        var immSorted = ImmutableSortedSet.Create(5, 1, 7, 3, 9).Remove(9);
        var immSortedDesc = ImmutableSortedSet.Create(Comparer<int>.Create((a, b) => b.CompareTo(a)), 2, 9, 6);

        // A hash trie of single values whose comparer makes "x" and "xx" collide: x, xx, y.
        var immHash = ImmutableHashSet.Create(new FirstLetter(), "x", "y", "xx");

        // A bag filled from two threads, so two work-stealing queues, the newest first; and
        // one taken back on this thread, which pops its own queue's last: 20, 10, 2, 1.
        var bag = new ConcurrentBag<int>();
        bag.Add(1);
        bag.Add(2);
        bag.Add(3);
        AddFromAnotherThread(bag, 10, 20);
        bag.TryTake(out _);

        // The `.Keys` and `.Values` objects: a dictionary with a hole in its entries (b
        // removed), and the sorted dictionary's, in key order.
        var plain = new Dictionary<string, int> { ["c"] = 3, ["a"] = 1, ["b"] = 2, ["d"] = 4 };
        plain.Remove("b");
        var plainKeys = plain.Keys;
        var plainValues = plain.Values;
        var sortedKeys = sortedDict.Keys;
        var sortedValues = sortedDict.Values;

        // Key lookups the views can answer exactly, and two they must not: an int key, an
        // ordinal sorted dictionary, and two comparers that make a rendered-text match wrong
        // (OrdinalIgnoreCase finds "A" for "a"; the sorted dictionary's default string
        // comparer is the culture's).
        var concurrentInt = new ConcurrentDictionary<int, string> { [1] = "one", [2] = "two", [3] = "three" };
        var concurrentIgnoreCase = new ConcurrentDictionary<string, int>(StringComparer.OrdinalIgnoreCase) { ["A"] = 1 };
        var sortedInt = new SortedDictionary<long, string> { [30] = "thirty", [10] = "ten", [20] = "twenty" };
        var sortedOrdinal = new SortedDictionary<string, int>(StringComparer.Ordinal) { ["b"] = 2, ["a"] = 1 };

        // What each new view must equal, enumerated by the program itself.
        Console.WriteLine($"[nodeviews] orders immSorted={string.Join(",", immSorted)} " +
                          $"immSortedDesc={string.Join(",", immSortedDesc)} immHash={string.Join(",", immHash)} " +
                          $"bag={string.Join(",", bag)} plainKeys={string.Join(",", plainKeys)} " +
                          $"plainValues={string.Join(",", plainValues)} sortedKeys={string.Join(",", sortedKeys)} " +
                          $"sortedValues={string.Join(",", sortedValues)}");

        Console.WriteLine($"[nodeviews] linked={linked.Count} words={linkedWords.Count} " +
                          $"empty={emptyLinked.Count} big={bigLinked.Count} set={sortedSet.Count} " +
                          $"descending={descending.Count} between={between.Count} " +
                          $"bigSorted={bigSorted.Count} dict={sortedDict.Count} queue={queue.Count} " +
                          $"stack={stack.Count} concurrent={concurrent.Count} array={immArray.Length} " +
                          $"default={defaultArray.IsDefault} list={immList.Count} bigList={bigImmList.Count} " +
                          $"immDict={immDict.Count} segment={segment.Count} defaultSegment={defaultSegment.Count} " +
                          $"observable={observable.Count} pq={pq.Count} points={points.Count} " +
                          $"concurrentInt={concurrentInt.Count} ignoreCase={concurrentIgnoreCase.Count} " +
                          $"sortedInt={sortedInt.Count} sortedOrdinal={sortedOrdinal.Count}"); // BREAK: nodeviews
    }

    /// <summary>
    /// Adds to the bag from a thread of its own, which gives the bag a second work-stealing
    /// queue. The thread is not a local of <c>Main</c> on purpose: netcoredbg func-evals a
    /// finished <c>Thread</c>'s <c>IsBackground</c>, which throws ThreadStateException, and on
    /// .NET 9 that exception kills the debuggee (difftest/README.md, 2026-10-25).
    /// </summary>
    private static void AddFromAnotherThread(ConcurrentBag<int> bag, int first, int second)
    {
        var adder = new Thread(() =>
        {
            bag.Add(first);
            bag.Add(second);
        });
        adder.Start();
        adder.Join();
    }
}

/// <summary>Hashes a string by its first letter, so "x" and "xx" share a bucket.</summary>
public sealed class FirstLetter : IEqualityComparer<string>
{
    public bool Equals(string? a, string? b) => a == b;
    public int GetHashCode(string s) => s[0];
}

/// <summary>An element with a display of its own.</summary>
[DebuggerDisplay("({X}, {Y})")]
public readonly struct Point(int x, int y)
{
    public int X { get; } = x;
    public int Y { get; } = y;
}
