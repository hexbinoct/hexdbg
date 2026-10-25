namespace HotLoop;

/// <summary>
/// A loop to time a debugger by (difftest/tools/bench_adapters.py): a conditional breakpoint
/// hit 10,000 times, and step-overs inside the loop.
/// </summary>
public static class Program
{
    public static int Main()
    {
        long total = 0;
        for (int i = 0; i < 10000; i++)
        {
            total += i; // BREAK: hot
        }
        System.Console.WriteLine($"[hotloop] total={total}");
        return 0;
    }
}
