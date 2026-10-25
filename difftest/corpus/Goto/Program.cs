namespace Goto;

/// <summary>
/// Set next statement (DAP <c>gotoTargets</c> / <c>goto</c>, ICorDebug <c>SetIP</c>). Neither
/// oracle implements it (netcoredbg does not advertise <c>supportsGotoTargetsRequest</c>;
/// sharpdbg sets it false), so no scenario diffs this program: the engine tests
/// (<c>hexdbg/crates/engine/tests/goto.rs</c>) and the VS Code smoke test drive it, and the
/// line it prints is the program's own account of what ran.
///
/// Run straight through it prints <c>skipped=101 repeated=211 guarded=12</c>. Each method
/// is a place a jump changes that answer: <c>Skip</c> jumps over <c>value = 100</c>,
/// <c>Repeat</c> jumps back over <c>count += 1</c> and runs it twice, and <c>Guarded</c> is
/// where the runtime refuses (into a catch, into a finally, out of a handler, on an
/// exception). <c>repeat_loop</c> is a line of six statements and <c>repeat_lambda</c> a
/// line two methods share; <c>skipped</c> is assigned mid-statement after a step out of
/// <c>Skip</c>, which is where a jump comes with the runtime's advisory.
/// </summary>
public static class Program
{
    public static int Main()
    {
        var skipped = Skip();
        var repeated = Repeat();
        var guarded = Guarded();
        Console.WriteLine(
            $"[goto] skipped={skipped} repeated={repeated} guarded={guarded}");  // BREAK: done
        return 0;
    }

    private static int Skip()
    {
        var value = 1;                                       // BREAK: skip_start
        value = 100;                                         // BREAK: skip_over
        value += 1;                                          // BREAK: skip_land

        return value;                                        // BREAK: skip_return
    }

    private static int Repeat()
    {
        var count = 0;
        count += 1;                                          // BREAK: repeat_add
        count += 10;                                         // BREAK: repeat_after
        for (var i = 0; i < 2; i++) { count += 100; }        // BREAK: repeat_loop
        var doubled = new[] { count }.Select(n => n * 2).Sum();  // BREAK: repeat_lambda
        return doubled / 2;                                  // BREAK: repeat_return
    }

    private static int Guarded()
    {
        var state = 0;
        try
        {
            state = 1;                                       // BREAK: in_try
            if (state == 1)
            {
                throw new InvalidOperationException("goto");
            }
        }
        catch (InvalidOperationException)
        {
            state = 2;                                       // BREAK: in_catch
        }
        finally
        {
            state += 10;                                     // BREAK: in_finally
        }
        return state;                                        // BREAK: guarded_return
    }
}
