namespace Smoke;

/// <summary>
/// The VS Code smoke test's debuggee: one straight road past every stop the test makes, in
/// order. Each <c>// SMOKE:</c> marker names a line the test finds by text, so the program
/// can be edited without renumbering anything.
///
/// <para>Run with <c>more</c> it takes a second road (session 3), for the surfaces the first
/// one does not touch: a function breakpoint, <c>setExpression</c>, two threads stopping at the
/// same breakpoint, a step over an <c>await</c>, and a restart. Run with <c>attach</c> it waits
/// for a debugger to attach and then passes one breakpoint (session 4).</para>
/// </summary>
public static class Program
{
    static long spins;

    public static int Main(string[] args)
    {
        if (args.Length > 0 && args[0] == "more")
        {
            return Awaiting().GetAwaiter().GetResult();
        }
        if (args.Length > 0 && args[0] == "attach")
        {
            return Attached();
        }

        var total = 0;
        for (var i = 0; i < 5; i++)
        {
            total += Square(i); // SMOKE: conditional
        }

        // A second loop for the gates that do not stop every time: a logpoint on the
        // first line, a hit-count breakpoint on the second, six iterations each.
        var product = 1;
        var steps = 0;
        for (var j = 1; j <= 6; j++)
        {
            product *= j; // SMOKE: logpoint
            steps++; // SMOKE: hit-count
        }

        var answer = Twice(total); // SMOKE: step-in
        Console.WriteLine($"[smoke] total={total} answer={answer} product={product} steps={steps}");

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

    static async Task<int> More()
    {
        // A function breakpoint stops on Describe's first line; setExpression there moves n
        // from 7 to 8, which the program prints.
        var label = Describe(7);
        Console.WriteLine($"[smoke] {label}");

        // Two threads released together onto one breakpoint: two stops, one per thread.
        using var gate = new Barrier(2);
        var seen = new int[2];
        var workers = new[] { 0, 1 }.Select(k => new Thread(() => Worker(gate, k, seen)) { Name = $"worker-{k}" }).ToArray();
        foreach (var w in workers) w.Start();
        foreach (var w in workers) w.Join();
        Console.WriteLine($"[smoke] workers {seen[0]} {seen[1]}");

        // A step over an await lands on the next line of this method, not in the runtime.
        var before = 1;
        await Task.Delay(50); // SMOKE: await
        var after = before + 1; // SMOKE: after-await
        Console.WriteLine($"[smoke] async {after}");
        return 0;
    }

    /// <summary>More's awaiting caller. Once More's await has resumed on a pool thread this
    /// method is on no stack: the stack trace lists it below the physical frames as an
    /// <c>[Async]</c> frame, at its await, with its hoisted local readable.</summary>
    static async Task<int> Awaiting()
    {
        var caller = "awaiting";
        var code = await More(); // SMOKE: awaits-more
        Console.WriteLine($"[smoke] {caller} {code}");
        return code;
    }

    static string Describe(int n)
    {
        var text = $"n={n}"; // SMOKE: describe
        return text;
    }

    static void Worker(Barrier gate, int k, int[] seen)
    {
        gate.SignalAndWait();
        seen[k] = (k + 1) * 10; // SMOKE: worker
    }

    /// <summary>Waits for a debugger, then passes one line for it to stop on.</summary>
    static int Attached()
    {
        Console.WriteLine($"[smoke] pid {Environment.ProcessId}");
        var waited = 0;
        while (!System.Diagnostics.Debugger.IsAttached && waited < 600)
        {
            Thread.Sleep(50);
            waited++;
        }
        var attached = System.Diagnostics.Debugger.IsAttached; // SMOKE: attached
        Console.WriteLine($"[smoke] attached {attached}");
        return attached ? 0 : 3;
    }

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
