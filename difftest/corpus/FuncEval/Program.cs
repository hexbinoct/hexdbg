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

/// <summary>
/// Func-eval's second slice (EVALUATOR.md section 8 question 10): methods with no IL body,
/// which the interpreter cannot run and the debugger may make in the program instead, and
/// the replay that hands their answers back. Appended, so no line above moves: every name
/// is fully qualified rather than imported.
///
/// <c>libc</c> and <c>msvcrt</c> both export <c>abs</c> and <c>memset</c>; the runtime
/// maps <c>libc</c> to the platform's C library on Linux and macOS.
/// </summary>
public static unsafe class Calls
{
    [System.Runtime.InteropServices.DllImport("libc", EntryPoint = "abs")]
    private static extern int AbsUnix(int value);

    [System.Runtime.InteropServices.DllImport("msvcrt", EntryPoint = "abs")]
    private static extern int AbsWindows(int value);

    [System.Runtime.InteropServices.DllImport("libc", EntryPoint = "memset")]
    private static extern IntPtr MemsetUnix(int* destination, int value, nuint count);

    [System.Runtime.InteropServices.DllImport("msvcrt", EntryPoint = "memset")]
    private static extern IntPtr MemsetWindows(int* destination, int value, nuint count);

    /// <summary>No such library anywhere: calling it throws <c>DllNotFoundException</c>.</summary>
    [System.Runtime.InteropServices.DllImport("hexdbg_no_such_library")]
    private static extern int Absent();

    /// <summary>A P/Invoke with a primitive argument and a primitive result.</summary>
    public static int Abs(int value) => OperatingSystem.IsWindows() ? AbsWindows(value) : AbsUnix(value);

    /// <summary>Two calls in one evaluation: the replay answers the first from its memo
    /// while the second is made.</summary>
    public static int AbsSum(int a, int b) => Abs(a) + Abs(b);

    /// <summary>A P/Invoke that throws, under a <c>finally</c> the interpreter runs.</summary>
    public static int Throws()
    {
        try
        {
            return Absent();
        }
        finally
        {
            Thread.MemoryBarrier();
        }
    }

    /// <summary>A P/Invoke that throws under a <c>catch</c>: the program would handle it.</summary>
    public static int Caught()
    {
        try
        {
            return Absent();
        }
        catch (DllNotFoundException)
        {
            return -1;
        }
    }

    /// <summary>
    /// The replay's mismatch, on purpose. The first run reads <c>holder.Field</c> as 3 and
    /// asks for <c>memset</c> on it -- a native call handed a pointer into the holder, which
    /// the debugger must pin -- and that call zeroes the field. The replay then reads 0,
    /// takes the other branch, and its first call is <c>abs</c> where the memo's first is
    /// <c>memset</c>: answered from the memo, it would return <c>memset</c>'s result as
    /// <c>abs</c>'s. A replay is only an answer while the program is the one the first run
    /// read, and this one is not.
    /// </summary>
    public static int Mismatch(Holder holder)
    {
        if (holder.Field != 0)
        {
            fixed (int* field = &holder.Field)
            {
                if (OperatingSystem.IsWindows())
                {
                    MemsetWindows(field, 0, sizeof(int));
                }
                else
                {
                    MemsetUnix(field, 0, sizeof(int));
                }
            }
            return -1;
        }
        return Abs(-5);
    }
}
