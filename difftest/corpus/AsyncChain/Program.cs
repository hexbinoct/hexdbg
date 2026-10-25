namespace AsyncChain;

/// <summary>
/// ROADMAP 4E: async causality chains. The stop at `inner` is inside an async method whose
/// continuation resumed on a pool thread after a real yield, so its three awaiting callers
/// (Middle, Outer, Main) are nowhere on the physical stack: they are suspended state
/// machines on the heap, each registered as the continuation of the task below it.
///
/// The delay before `inner` is what makes the chain deterministic in practice: every
/// caller registers its continuation the moment the callee hands back an incomplete task,
/// microseconds after the call, and the stop comes 200 ms later. (`asynciter`'s stop
/// after `Task.Yield` races Main's registration, and the oracles' captures show both.)
///
/// The awaits Outer and Middle are suspended on are not their first: Outer's is the third
/// (after one in a `try` and one in its `finally`), Middle's the second, so the line each
/// shows says the state number was mapped to the right await. The stop at `fanned` has
/// one awaiting caller, Main, through `Task.WhenAll`'s promise.
/// </summary>
public static class Program
{
    public static async Task Main()
    {
        var label = "chain";
        var total = await Outer(4); // BREAK: main_await
        var fanned = await Task.WhenAll(Fanned(1), Fanned(2)); // BREAK: fan_await
        Console.WriteLine($"[asyncchain] {label} total={total} fanned={fanned.Sum()}");
    }

    private static async Task<int> Outer(int seed)
    {
        var outerLocal = seed * 10;
        try
        {
            await Task.Delay(1);
        }
        finally
        {
            await Task.Delay(1);
        }
        var result = await Middle(outerLocal); // BREAK: outer_await
        return result + outerLocal;
    }

    private static async Task<int> Middle(int value)
    {
        var middleLocal = value + 2;
        await Task.Yield();
        var inner = await Inner(middleLocal); // BREAK: middle_await
        return inner * middleLocal;
    }

    private static async Task<int> Inner(int input)
    {
        var innerLocal = input + 3;
        await Task.Delay(200);
        Console.WriteLine($"[asyncchain] inner={innerLocal} thread={Environment.CurrentManagedThreadId}"); // BREAK: inner
        return innerLocal;
    }

    /// Awaited through `Task.WhenAll`: its task's continuation is the combinator's promise,
    /// itself a task, whose continuation is Main.
    private static async Task<int> Fanned(int n)
    {
        await Task.Delay(100 * n);
        return n * 100; // BREAK: fanned
    }
}
