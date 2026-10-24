namespace Preloaded;

/// <summary>
/// <c>EqualityComparer&lt;int&gt;</c> loaded but never initialised by the time of the stop:
/// what <c>Main</c> runs first loads the type without reading its static (the JIT devirtualizes
/// <c>EqualityComparer&lt;TKey&gt;.Default</c>), so the type initializer has not run and
/// <c>&lt;Default&gt;k__BackingField</c> reads null. An interpreted <c>small[1]</c> dereferences
/// that null; under <c>onRequest</c> the answer is one initializer away, not "the call threw"
/// (engine/tests/preloaded.rs). <c>comparer</c>'s corpus is the other case, the type not loaded.
/// Measured from a scratch program on 2026-10-24 and kept as it was, not minimised.
/// </summary>
public static class Program
{
    public static int Main()
    {
        var big = Enumerable.Range(0, 200_000).ToList();
        var dict = Enumerable.Range(0, 50_000).ToDictionary(i => i, i => i.ToString());
        var people = Enumerable.Range(0, 5_000).Select(i => new Person { Name = "p" + i, Age = i % 90 }).ToArray();
        var small = new Dictionary<int, string> { [1] = "one", [2] = "two" };
        var total = Deep(800, big, dict, people) + small.Count; // BREAK: loaded
        return total % 100;
    }

    static int Deep(int n, List<int> big, Dictionary<int, string> dict, Person[] people)
    {
        if (n == 0)
        {
            return big.Count + dict.Count + people.Length;
        }
        return Deep(n - 1, big, dict, people) + 1;
    }
}

public class Person
{
    public string Name { get; set; }
    public int Age { get; set; }
}
