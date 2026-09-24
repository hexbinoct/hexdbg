namespace Smoke;

/// <summary>
/// The VS Code smoke test's debuggee: one straight road past every stop the test makes, in
/// order. Each <c>// SMOKE:</c> marker names a line the test finds by text, so the program
/// can be edited without renumbering anything.
/// </summary>
public static class Program
{
    static long spins;

    public static int Main()
    {
        var total = 0;
        for (var i = 0; i < 5; i++)
        {
            total += Square(i); // SMOKE: conditional
        }

        var answer = Twice(total); // SMOKE: step-in
        Console.WriteLine($"[smoke] total={total} answer={answer}");

        try
        {
            Thrower();
        }
        catch (InvalidOperationException)
        {
            // Handled: only an "all exceptions" filter stops for it.
        }

        Spin();
        Console.WriteLine($"[smoke] spun {spins > 0}");
        return 0;
    }

    static int Square(int x) => x * x;

    static int Twice(int x)
    {
        var doubled = x * 2; // SMOKE: inside-twice
        return doubled;
    }

    static void Thrower() => throw new InvalidOperationException("smoke");

    /// <summary>Runs until the debugger pauses it and clears <c>keepGoing</c>.</summary>
    static void Spin()
    {
        var keepGoing = true;
        while (keepGoing)
        {
            spins++;
        }
    }
}
