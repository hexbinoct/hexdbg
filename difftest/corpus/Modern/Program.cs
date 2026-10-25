namespace Modern;

/// <summary>
/// Modern C# shapes whose debugging differs from the shapes the older corpus covers
/// (2026-10-25, the bug hunt in difftest/README.md "Modern C#"):
///
/// - a switch expression spanning lines, whose statement a breakpoint on its first line
///   must stop at, though every arm's point ends before the statement's does;
/// - a static and a capturing local function in one statement, for `stepInTargets`;
/// - an async chain whose continuations run inline inside the completion of the method
///   they awaited, so the frame below a resumed method is not its caller;
/// - an async iterator consumed by `await foreach`, where a value is handed over at a
///   `yield return` rather than at the method's end;
/// - with the argument `rethrown` only, an exception that faults a task and is rethrown by
///   `Main`'s await, unhandled.
///
/// Every await really suspends (`Task.Delay`), so where a continuation runs is the
/// runtime's choice, not a completed task's shortcut. The synchronous shapes run last, so a
/// scenario's stops at the async ones come first whichever of them an arm binds.
/// </summary>
public static class Program
{
    public static async Task Main(string[] args)
    {
        if (args is ["rethrown"])
        {
            await Faulting();                                        // BREAK: await_faulting
            return;
        }
        await Outer();                                               // BREAK: outer_call
        var sum = 0;                                                 // BREAK: before_stream
        await foreach (var v in Produce(3))                          // BREAK: consume_foreach
        {
            sum += v;                                                // BREAK: consume_body
        }
        var shape = Classify(new Point(2, 5));                       // BREAK: classify_call
        var total = Compute(4);                                      // BREAK: compute_call
        Console.WriteLine($"[modern] {shape} {total} {sum}");        // BREAK: done
    }

    static string Classify(object o)
    {
        var result = o switch                                        // BREAK: switch_statement
        {
            Point { X: 0, Y: 0 } => "origin",                        // BREAK: arm_origin
            Point { X: var x, Y: > 3 } when x > 0                    // BREAK: arm_when
                => $"tall {x}",                                      // BREAK: arm_tall
            Point p => $"point {p.X}",                               // BREAK: arm_point
            _ => "other",                                            // BREAK: arm_other
        };
        return result;                                               // BREAK: switch_return
    }

    static int Compute(int n)
    {
        var scaled = n * 3;                                          // BREAK: compute_scaled
        return Twice(scaled) + Offset(n);                            // BREAK: compute_return

        static int Twice(int v) => v * 2;                            // BREAK: local_twice
        int Offset(int m) => m + scaled;                             // BREAK: local_offset
    }

    static async Task Outer()
    {
        await Middle();                                              // BREAK: outer_await
        Console.WriteLine("[modern] outer");                         // BREAK: outer_after
    }                                                                // BREAK: outer_end

    static async Task Middle()
    {
        await Inner();                                               // BREAK: middle_await
        Console.WriteLine("[modern] middle");                        // BREAK: middle_after
    }                                                                // BREAK: middle_end

    static async Task Inner()
    {
        await Task.Delay(10);                                        // BREAK: inner_delay
        Console.WriteLine("[modern] inner");                         // BREAK: inner_after
    }                                                                // BREAK: inner_end

    /// Faults its task on a pool thread; `Main`'s await rethrows it through
    /// `ExceptionDispatchInfo`, unhandled, so the stop has no user frame (`modern.rs`).
    static async Task Faulting()
    {
        await Task.Delay(1);                                         // BREAK: faulting_delay
        Fail("from Faulting");                                       // BREAK: faulting_call
    }

    static void Fail(string message) => throw new InvalidOperationException(message); // BREAK: fail_throw

    static async IAsyncEnumerable<int> Produce(int n)
    {
        for (var i = 0; i < n; i++)                                  // BREAK: produce_for
        {
            await Task.Delay(5);                                     // BREAK: produce_delay
            var value = i * 10;                                      // BREAK: produce_value
            yield return value;                                      // BREAK: produce_yield
        }
    }                                                                // BREAK: produce_end
}

public record Point(int X, int Y);
