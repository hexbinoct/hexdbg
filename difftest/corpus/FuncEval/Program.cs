using System;
using System.Runtime.CompilerServices;
using System.Threading;

namespace FuncEval;

/// <summary>
/// The func-eval setting's first consumer, a static whose type initializer has not run
/// (EVALUATOR.md section 8 question 3, decided 2026-10-19), and the things that can go
/// wrong while the debugger runs one.
///
/// Every type below declares an explicit static constructor, so none is
/// <c>beforefieldinit</c> and none can have been initialised early; and every read of one
/// that the program makes itself is out of line, after the stop, so the JIT has not even
/// loaded the type when <c>Main</c> stops (with the read written in <c>Main</c>, compiling
/// <c>Main</c> loads it: measured on <c>comparer</c>, 2026-10-04). Two exceptions, on
/// purpose: <c>Main</c> names <c>Later</c>, so it is loaded and not initialised, and
/// <c>Holder</c> has an instance at the stop and no explicit static constructor.
///
/// Each initializer prints, so a test can tell from the program's own output whether the
/// debugger ran it. <c>Probe</c> is the type of the user's Visual Studio measurement, plus
/// a finalizer that prints: the object a debugger allocates to force the initializer must
/// never be finalized (both oracles call <c>GC.SuppressFinalize</c> on it).
/// </summary>
public static class Program
{
    public static void Main()
    {
        var worker = new Thread(Worker.Run) { IsBackground = true, Name = "worker" };
        worker.Start();
        while (!Worker.Started)
        {
            Thread.Sleep(1);
        }
        var local = 1;
        var holder = new Holder();
        Console.WriteLine($"[funceval] stop local={local} holder={holder.Field}"); // BREAK: funceval
        Console.WriteLine($"[funceval] later={Later.Value}");
        ReadAfterTheStop();
        GC.Collect();
        GC.WaitForPendingFinalizers();
        Console.WriteLine("[funceval] done");
    }

    // Out of line, so that the types it names are not loaded when `Main` is compiled.
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static void ReadAfterTheStop()
    {
        Console.WriteLine($"[funceval] after probe={Probe.Answer} trapped={Trapped.Value} waiter={Waiter.Value}");
    }
}

public class Probe
{
    public static int Answer = Compute();

    static Probe()
    {
    }

    private static int Compute()
    {
        Console.WriteLine("[funceval] Probe initializer ran");
        return 42;
    }

    ~Probe()
    {
        Console.WriteLine("[funceval] Probe finalizer ran");
    }
}

/// <summary>Named in <c>Main</c> after the stop: loaded by the JIT, not initialised.</summary>
public static class Later
{
    public static int Value = Compute();

    static Later()
    {
    }

    private static int Compute()
    {
        Console.WriteLine("[funceval] Later initializer ran");
        return 7;
    }
}

/// <summary>An instance exists at the stop; its type's statics are another matter. No
/// explicit static constructor, so the type is <c>beforefieldinit</c> and making an
/// instance does not have to run the initializer of <c>Label</c>.</summary>
public class Holder
{
    public static string Label = MakeLabel();
    public int Field = 3;

    public Holder()
    {
    }

    private static string MakeLabel()
    {
        Console.WriteLine("[funceval] Holder initializer ran");
        return "holder";
    }
}

public static class Throws
{
    public static int Value = Fail();

    static Throws()
    {
    }

    private static int Fail() => throw new InvalidOperationException("the initializer refused");
}

/// <summary>Never finishes, and blocks in the runtime while it waits.</summary>
public static class Slow
{
    public static int Value = Forever();

    static Slow()
    {
    }

    private static int Forever()
    {
        while (true)
        {
            Thread.Sleep(10);
        }
    }
}

/// <summary>Never finishes, and never leaves managed code.</summary>
public static class Spin
{
    public static long Value = Loop();

    static Spin()
    {
    }

    private static long Loop()
    {
        long n = 0;
        while (n >= 0)
        {
            n = (n + 1) & 0x3FFF_FFFF;
        }
        return n;
    }
}

/// <summary>A breakpoint inside an initializer the debugger runs.</summary>
public static class Trapped
{
    public static int Value = Compute();

    static Trapped()
    {
    }

    private static int Compute()
    {
        var seven = 7; // BREAK: inside_initializer
        return seven * 6;
    }
}

/// <summary>An initializer that takes a while: long enough to see whether another thread
/// runs during the evaluation.</summary>
public static class Waiter
{
    public static int Value = Nap();

    static Waiter()
    {
    }

    private static int Nap()
    {
        Thread.Sleep(300);
        return 1;
    }
}

/// <summary>Another thread, counting, for the measurement of what other threads do while
/// the debugger runs code on the stopped one.</summary>
public static class Worker
{
    public static long Ticks;
    public static volatile bool Started;

    public static void Run()
    {
        Started = true;
        while (true)
        {
            Interlocked.Increment(ref Ticks);
            Thread.Sleep(1);
        }
    }
}
