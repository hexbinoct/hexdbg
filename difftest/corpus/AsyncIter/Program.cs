namespace AsyncIter;

/// <summary>
/// ROADMAP 6.2: async/await state machines and iterators. Both compile into generated
/// state-machine types, so what a debugger shows at a breakpoint inside one is a real
/// differentiator — locals may be hoisted into fields, and the "current" frame may be a
/// MoveNext() the user never wrote.
///
/// The iterator breakpoint is hit three times, which is why this scenario declares more
/// stops than breakpoints: the harness captures each hit separately, so state carried
/// across iterations is diffed too.
/// </summary>
public static class Program
{
    public static async Task Main()
    {
        var collected = new List<int>();
        foreach (var value in Counter(3))
        {
            collected.Add(value);
        }

        var sum = await AddAsync(2, 3, collected);
        Console.WriteLine($"[asynciter] sum={sum} collected={collected.Count}");
    }

    private static IEnumerable<int> Counter(int upto)
    {
        var running = 0;
        for (var i = 1; i <= upto; i++)
        {
            running += i;
            var label = $"step-{i}";
            Console.WriteLine($"[asynciter] {label} running={running}"); // BREAK: iterator
            yield return running;
        }
    }

    private static async Task<int> AddAsync(int a, int b, List<int> collected)
    {
        var before = a + b;
        await Task.Yield();
        var after = before + collected.Count;
        Console.WriteLine($"[asynciter] before={before} after={after}"); // BREAK: after_await
        return after;
    }
}
