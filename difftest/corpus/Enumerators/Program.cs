using System;
using System.Collections;
using System.Collections.Generic;

namespace Enumerators;

/// <summary>
/// Enumerators seen through the non-generic <c>IEnumerator</c>, whose <c>Current</c> is an
/// <c>object</c>: the getter boxes the element, so an evaluation of <c>e.Current</c> ends at a
/// box the interpretation made, holding an <c>int</c>
/// (hexdbg/crates/engine/tests/enumerators.rs). One a struct enumerator the program boxed, one
/// a compiler-generated iterator.
/// </summary>
public static class Program
{
    public static int Main()
    {
        var list = new List<int> { 4, 5 };
        IEnumerator boxed = list.GetEnumerator();
        boxed.MoveNext();
        IEnumerator iterator = Counter(7).GetEnumerator();
        iterator.MoveNext();
        Console.WriteLine($"[enumerators] {boxed.Current} {iterator.Current}"); // BREAK: current
        return 0;
    }

    private static IEnumerable<int> Counter(int start)
    {
        yield return start;
        yield return start + 1;
    }
}
