namespace Collections;

/// <summary>
/// ROADMAP 6.2: the BCL collections, Span&lt;T&gt;, and large collections at paging
/// boundaries.
///
/// Two things here are deliberately awkward for a debugger. <c>Span&lt;T&gt;</c> and
/// <c>ReadOnlySpan&lt;T&gt;</c> are ref structs that live on the stack and cannot be
/// boxed, so an engine has to special-case them rather than treat them as objects. And the
/// 1,000-element list crosses whatever paging boundary an engine uses — the harness caps
/// its own expansion, so what is diffed is the first page plus the reported counts, which
/// is exactly where a paging bug would show.
/// </summary>
public static class Program
{
    public static void Main()
    {
        var list = new List<int>();
        for (var i = 0; i < 1000; i++)
        {
            list.Add(i);
        }

        var dictionary = new Dictionary<string, int> { ["a"] = 1, ["b"] = 2 };
        var set = new HashSet<string> { "x", "y" };
        var queue = new Queue<int>();
        queue.Enqueue(1);
        queue.Enqueue(2);

        var grid = new int[2, 3];
        grid[1, 2] = 9;
        var jagged = new[] { new[] { 1, 2 }, new[] { 3 } };
        var empty = Array.Empty<int>();

        Span<int> span = stackalloc int[4];
        span[0] = 7;
        span[3] = 11;
        ReadOnlySpan<char> chars = "hello".AsSpan();

        var many = new string[300];
        for (var i = 0; i < many.Length; i++)
        {
            many[i] = $"s{i}";
        }

        Console.WriteLine($"[collections] list={list.Count} dict={dictionary.Count} set={set.Count} " +
                          $"queue={queue.Count} grid={grid[1, 2]} jagged={jagged.Length} " +
                          $"empty={empty.Length} span={span[3]} chars={chars.Length} many={many.Length}"); // BREAK: collections
    }
}
