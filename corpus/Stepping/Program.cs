namespace Stepping;

/// <summary>
/// Where a step lands. This is the surface the variables tree cannot reach: two debuggers
/// can agree about the value of every local and still disagree about whether stepping into
/// `box.Value` enters the property getter, whether stepping over an `await` resumes in the
/// user's method or in the generated state machine, and whether a `foreach` steps into
/// MoveNext or straight to the loop body.
///
/// Every call site a step script starts from is marked, and so is every line a step is
/// expected to be able to land on -- the harness names a landing by its marker, so the diff
/// says which arm went where rather than quoting a line number that an edit would move.
///
/// The scripts are deliberately short and start from several breakpoints rather than
/// running one long chain from the first. Steps are diffed positionally, because the order
/// is the answer; one early disagreement in a long chain would therefore shift every
/// landing after it and report a cascade instead of a cause.
/// </summary>
public static class Program
{
    public static async Task Main()
    {
        var box = new Box(7);
        var total = 0;

        total += Add(2, 3);                                  // BREAK: call_add
        total += box.Value;                                  // BREAK: read_property
        total += Local(4);                                   // BREAK: call_local
        total += await DelayedAsync(5);                      // BREAK: call_async

        var seen = 0;                                        // BREAK: before_loop
        foreach (var n in Counter(2))                        // BREAK: foreach_header
        {
            seen += n;                                       // BREAK: loop_body
        }

        Func<int, int> twice = v => v * 2;                   // BREAK: lambda_body
        total += twice(6);                                   // BREAK: call_lambda

        Console.WriteLine($"[stepping] total={total} seen={seen}");  // BREAK: done

        int Local(int value)
        {
            var doubled = value * 2;                         // BREAK: inside_local
            return doubled;                                  // BREAK: local_return
        }
    }

    private static int Add(int a, int b)
    {
        var sum = a + b;                                     // BREAK: inside_add
        return sum;                                          // BREAK: add_return
    }

    private static async Task<int> DelayedAsync(int value)
    {
        await Task.Yield();                                  // BREAK: inside_async
        return value + 1;                                    // BREAK: async_return
    }

    private static IEnumerable<int> Counter(int upto)
    {
        for (var i = 1; i <= upto; i++)
        {
            yield return i;                                  // BREAK: inside_iterator
        }
    }

    private sealed class Box(int seed)
    {
        // An expression-bodied property: stepping into `box.Value` either enters this line
        // or steps over it, and which one a debugger does is a policy decision (just-my-code
        // filtering) rather than a bug on either side.
        public int Value => seed + 1;                        // BREAK: inside_property
    }
}
