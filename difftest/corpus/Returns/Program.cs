namespace Returns;

/// <summary>
/// What the calls of a stepped-over statement returned (Visual Studio's "<c>Square</c>
/// returned" rows in Autos; hexdbg's <c>Locals</c>, ROADMAP §4C). Neither oracle reports a
/// return value, so no scenario diffs this program: the engine test
/// (<c>hexdbg/crates/engine/tests/step_returns.rs</c>) steps over the marked lines and checks
/// the values the source fixes, and the line it prints is the program's own account.
///
/// Run straight through it prints <c>x=33 label=33! fact=24 caught=2 total=40</c>.
/// <c>two_calls</c> returns 25 then 8; <c>void_call</c> returns nothing; <c>string_call</c>
/// returns an object; <c>recurse</c> is stepped over in the frame where <c>n</c> is 3, and the
/// deeper frames return through the same return address first; <c>loop_line</c> runs twice
/// and is where a breakpoint inside a callee interrupts the step; <c>throwing</c> throws out
/// of a callee into a handler in the same frame.
/// </summary>
public static class Program
{
    public static int Main()
    {
        var a = 5;
        var b = 4;
        var x = Square(a) + Twice(b);                        // BREAK: two_calls
        Log(x);                                              // BREAK: void_call
        var label = Describe(x);                             // BREAK: string_call
        var fact = Fact(4);                                  // BREAK: call_fact
        var total = 0;
        for (var i = 1; i <= 2; i++)
        {
            total += Square(i) + Inner(i);                   // BREAK: loop_line
        }
        var caught = 0;
        try
        {
            caught = Square(1) + Throws(a);                  // BREAK: throwing
        }
        catch (InvalidOperationException)
        {
            caught += 2;                                     // BREAK: in_catch
        }
        total += Twice(15);                                  // BREAK: after_loop
        Console.WriteLine($"[returns] x={x} label={label} fact={fact} caught={caught} total={total}");  // BREAK: done
        return 0;
    }

    private static int Square(int v) => v * v;

    private static int Twice(int v) => v * 2;

    private static void Log(int v) => Console.WriteLine($"[returns] log {v}");

    private static string Describe(int v) => v + "!";

    private static int Fact(int n)
    {
        if (n <= 1)
        {
            return 1;
        }
        var below = Fact(n - 1);                             // BREAK: recurse
        return n * below;
    }

    private static int Inner(int v)
    {
        var r = v + 1;                                       // BREAK: inside_inner
        return r;
    }

    private static int Throws(int v)
    {
        if (v > 0)
        {
            throw new InvalidOperationException("returns");
        }
        return v;
    }
}
