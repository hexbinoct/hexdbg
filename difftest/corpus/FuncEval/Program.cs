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

    /// <summary>A row whose getter reads <c>Label</c>: before the initializer has run it reads
    /// null, and the getter's NullReferenceException is the default's, not the program's (the
    /// program would read "holder" and answer 6) -- offered under <c>onRequest</c>, never shown
    /// as a throw (EVALUATOR.md section 8 question 4, 2026-10-26).</summary>
    public int LabelLength => Label.Length;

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

/// <summary>
/// Func-eval's second slice, step 3 (EVALUATOR.md section 8 question 10): escalation. When
/// the interpreter refuses at a call it cannot make, the debugger makes the nearest
/// enclosing call whose receiver and arguments are all the program's own values instead.
/// Appended, so no line above moves. <c>holder.Field</c> is 3 at the stop.
/// </summary>
public static class Escalation
{
    /// <summary>A lock the interpreter cannot take on its own (<c>Monitor</c> is refused
    /// as a class): this whole method is made in the program instead. 3 + 1.</summary>
    public static int Locked(Holder holder)
    {
        lock (holder)
        {
            return holder.Field + 1;
        }
    }

    /// <summary>The nearest enclosing call, not the outermost: <c>Locked</c> is made and
    /// the multiplication here is interpreted. 40.</summary>
    public static int Outer(Holder holder) => Locked(holder) * 10;

    /// <summary>A frame the interpretation cannot hand to the program is passed over:
    /// <c>Through</c> takes a <c>Box</c> this method makes, which exists only in the
    /// interpreter, so the call made is this one. 3.</summary>
    public static int ViaBuilt(Holder holder) => Through(new Box(holder));

    private static int Through(Box box)
    {
        lock (box)
        {
            return box.Inner.Field;
        }
    }

    /// <summary>No enclosing call can be made: this one takes a lambda the expression
    /// wrote, which has no delegate in the program.</summary>
    public static int Apply(Holder holder, Func<Holder, int> read)
    {
        lock (holder)
        {
            return read(holder);
        }
    }

    /// <summary>A call the interpreter proves writes to the program: it reaches the store
    /// to <c>holder.Field</c> and is refused by name, never made.</summary>
    public static int Bump(Holder holder)
    {
        holder.Field = holder.Field + 1;
        return holder.Field;
    }

    /// <summary>A wait on another thread, behind a lock: the lock is the interpreter's
    /// wall, so this method is made in the program, and there <c>Task.Result</c> waits on
    /// a task that never completes -- announcing it with
    /// <c>Debugger.NotifyOfCrossThreadDependency</c> first.</summary>
    public static int ResultAfterLock(System.Threading.Tasks.Task<int> task)
    {
        lock (task)
        {
        }
        return task.Result;
    }
}

/// <summary>An object only the interpreter makes (<c>Escalation.ViaBuilt</c>).</summary>
public sealed class Box
{
    public readonly Holder Inner;

    public Box(Holder inner)
    {
        Inner = inner;
    }
}

/// <summary>Getters, on an object the program holds once its type initializer has run:
/// one that caches into its receiver (the shape of <c>Exception.Data</c> and
/// <c>Dictionary.Keys</c>, netcoredbg#238), and one behind a lock.</summary>
public sealed class Cache
{
    private string? _text;
    public int Seed = 7;

    /// <summary>Writes to the program: <c>_text</c> is stored on the first read.</summary>
    public string Text => _text ??= Seed.ToString();

    /// <summary>A getter the interpreter refuses at its lock, answered by making it. 7.</summary>
    public int Guarded
    {
        get
        {
            lock (this)
            {
                return Seed;
            }
        }
    }
}

public static class Cached
{
    public static readonly Cache Instance = new Cache();

    /// <summary>A task nothing will ever complete: its <c>Result</c> waits forever.</summary>
    public static readonly System.Threading.Tasks.Task<int> Never = new System.Threading.Tasks.TaskCompletionSource<int>().Task;

    static Cached()
    {
    }
}

/// <summary>
/// Func-eval's second slice, step 4 (EVALUATOR.md section 8 question 10): rendering. A value's
/// presentation that needs code -- a <c>ToString()</c> override, a <c>[DebuggerDisplay]</c>
/// member with a body, a <c>[DebuggerTypeProxy]</c> -- is interpreted first, and a call is made
/// in the program only where that refuses. Appended, so no line above moves; reached through
/// <c>Rendering.Sample</c>, whose type initializer the program never runs.
/// </summary>
public static class Rendering
{
    public static readonly Shown Sample = new Shown();

    static Rendering()
    {
    }
}

/// <summary>One field per presentation, so expanding <c>Rendering.Sample</c> lists them all.</summary>
public sealed class Shown
{
    public Plain Plain = new Plain();
    public Locked Locked = new Locked(3);
    public Caching Caching = new Caching();
    public Summed Summed = new Summed();
    public Described Described = new Described();
    public Proxied Proxied = new Proxied();
    public Locked[] Many = MakeMany();

    /// <summary>More values that each need a call than one request's budget (64) makes.</summary>
    private static Locked[] MakeMany()
    {
        var many = new Locked[70];
        for (var i = 0; i < many.Length; i++)
        {
            many[i] = new Locked(i);
        }
        return many;
    }
}

/// <summary>A <c>ToString</c> the interpreter answers alone: no call. <c>{plain one}</c>.</summary>
public sealed class Plain
{
    public string Name = "one";

    public override string ToString() => "plain " + Name;
}

/// <summary>A <c>ToString</c> behind a lock the interpreter will not take alone: the whole
/// override is made in the program. <c>{locked 3}</c>.</summary>
public sealed class Locked
{
    public readonly int Number;

    public Locked(int number)
    {
        Number = number;
    }

    public override string ToString()
    {
        lock (this)
        {
            return "locked " + Number.ToString();
        }
    }
}

/// <summary>A <c>ToString</c> that writes to the program (it caches into <c>_text</c>): refused
/// by name, never made, in both modes that make calls.</summary>
public sealed class Caching
{
    private string? _text;

    public override string ToString() => _text ??= "cached";
}

/// <summary>A <c>[DebuggerDisplay]</c> whose member is a property with a body behind a lock.
/// <c>sum 42</c>.</summary>
[System.Diagnostics.DebuggerDisplay("sum {Sum}")]
public sealed class Summed
{
    public int A = 20;
    public int B = 22;

    public int Sum
    {
        get
        {
            lock (this)
            {
                return A + B;
            }
        }
    }
}

/// <summary>A <c>[DebuggerDisplay]</c> naming a method the interpreter answers alone.
/// <c>described one</c>.</summary>
[System.Diagnostics.DebuggerDisplay("{Describe(),nq}")]
public sealed class Described
{
    public string Name = "one";

    public string Describe() => "described " + Name;
}

/// <summary>A <c>[DebuggerTypeProxy]</c>: the expansion is the proxy's public members, made in
/// the program. <c>Doubled</c> 10, then <c>Raw View</c> with <c>Real</c> 5.</summary>
[System.Diagnostics.DebuggerTypeProxy(typeof(Proxied.View))]
public sealed class Proxied
{
    public int Real = 5;

    internal sealed class View
    {
        private readonly Proxied _proxied;

        public View(Proxied proxied)
        {
            _proxied = proxied;
        }

        public int Doubled => _proxied.Real * 2;
    }
}

/// <summary>
/// Func-eval's second slice, step 5 (EVALUATOR.md section 8 question 10): writes, and the
/// struct values a made call takes. Appended, so no line above moves; reached through
/// <c>Writes.Sample</c>, which a module initializer touches before <c>Main</c> runs, so it
/// reads the same in every mode -- <c>never</c> included, where a set must refuse with the
/// engine's old sentence rather than stop at a type initializer first.
/// </summary>
public static class Writes
{
    public static readonly Written Sample = new Written();

    /// <summary>A struct static: the runtime keeps it in a box, so it is a struct in place.</summary>
    public static Spot Origin = new Spot(5, 6);

    /// <summary>A struct with a <c>[DebuggerTypeProxy]</c>: the proxy is constructed with the
    /// struct in place. <c>Doubled</c> 14, then <c>Raw View</c> with <c>Raw</c> 7.</summary>
    public static Gauge Level = new Gauge(7);

    /// <summary>Structs in an array: an interpreted <c>ldelem</c> reads a copy of one.</summary>
    public static Spot[] Spots = { new Spot(1, 2), new Spot(3, 4) };

    /// <summary>A struct *copy* passed to a call the interpreter cannot make alone: the
    /// lambda makes this frame one no call can stand in for, and <c>Format</c> takes the
    /// lock, so <c>Format</c> is made with the copy boxed in the program.
    /// <c>Pick(Spots, i =&gt; i == 1)</c> is <c>"[(3,4)]"</c>.</summary>
    public static string Pick(Spot[] spots, Func<int, bool> keep)
    {
        for (var i = 0; i < spots.Length; i++)
        {
            if (keep(i))
            {
                return Format(spots[i]);
            }
        }
        return "none";
    }

    private static string Format(Spot spot)
    {
        lock (Sample)
        {
            return "[" + spot.ToString() + "]";
        }
    }

    /// <summary>A delegate the program holds: its <c>Method</c> reaches CoreLib's
    /// <c>RuntimeMethodHandleInternal</c> struct copies, which a call with no IL body is never
    /// handed boxed (measured: an FCall answered garbage), so it stops at
    /// <c>GetMethodImpl</c>'s store, refused by name, and the program lives on.</summary>
    public static Func<int, int> Doubler = x => x * 2;

    private static int _scaled;

    /// <summary>A static property with a setter that does more than store: 4 reads back 8.</summary>
    public static int Scaled
    {
        get => _scaled;
        set => _scaled = value * 2;
    }

    /// <summary>Not <c>beforefieldinit</c>, so <c>Touch</c> runs the initializer.</summary>
    static Writes()
    {
    }

    internal static void Touch()
    {
    }
}

internal static class WritesInitializer
{
    [ModuleInitializer]
    internal static void Initialize() => Writes.Touch();
}

public sealed class Written
{
    /// <summary>A string field: assigning a literal makes a new string in the program.</summary>
    public string Text = "before";

    private string _name = "unnamed";

    /// <summary>A setter with a body the program can see ran: <c>"x"</c> reads back
    /// <c>"set x"</c>.</summary>
    public string Name
    {
        get => _name;
        set => _name = "set " + value;
    }

    private int _count = 1;

    /// <summary>A setter that throws for a negative value, having written nothing.</summary>
    public int Count
    {
        get => _count;
        set
        {
            if (value < 0)
            {
                throw new ArgumentOutOfRangeException(nameof(value), "no negative counts");
            }
            _count = value;
        }
    }

    /// <summary>A struct field: in place inside this object.</summary>
    public Spot Spot = new Spot(1, 2);
}

[System.Diagnostics.DebuggerTypeProxy(typeof(Gauge.View))]
public struct Gauge
{
    public int Raw;

    public Gauge(int raw)
    {
        Raw = raw;
    }

    internal sealed class View
    {
        public View(Gauge gauge)
        {
            Doubled = gauge.Raw * 2;
        }

        public int Doubled { get; }
    }
}

/// <summary>A struct whose presentation and members need calls the interpreter cannot make
/// alone: its <c>ToString</c> is an interpolation (<c>(1,2)</c>, like <c>Generics.Point</c>).</summary>
public struct Spot
{
    private int _x;
    public int Y;

    public Spot(int x, int y)
    {
        _x = x;
        Y = y;
    }

    /// <summary>A setter on a struct: run on the struct in place, it changes the program's
    /// struct (3 reads back 30).</summary>
    public int X
    {
        get => _x;
        set => _x = value * 10;
    }

    public override string ToString() => $"({_x},{Y})";

    /// <summary>A struct receiver and a string argument, behind a lock the interpreter will
    /// not take alone: the whole call is made in the program. <c>Origin.Describe("at")</c> is
    /// <c>"at (5,6)"</c>.</summary>
    public string Describe(string prefix)
    {
        lock (Writes.Sample)
        {
            return prefix + " " + ToString();
        }
    }
}

/// <summary>
/// Breakpoint conditions and logpoints that make calls (EVALUATOR.md section 8 question 10,
/// decided by the user 2026-10-20: a condition is the user's own request, and a logpoint's
/// holes follow it). Appended, so no line above moves. It runs only when the launch sets
/// <c>FUNCEVAL_CONDITIONS=1</c>, on a thread of its own a module initializer starts (so every
/// other test's program is the one it was): run inside the module initializer itself, the two
/// threads below deadlocked against it -- no other thread runs the module's code until its
/// initializer has returned.
/// </summary>
public static class Conditions
{
    private static readonly object Gate = new object();

    /// <summary>A getter that writes (<c>Text</c> caches into <c>_text</c>) and one behind a
    /// lock (<c>Guarded</c>, 7).</summary>
    public static readonly Cache Cached = new Cache();

    public static int Passes;

    /// <summary>Whether <c>i</c> is a multiple of <c>n</c>, behind a lock the interpreter will
    /// not take alone: a condition naming it makes this call in the program.</summary>
    public static bool Every(int i, int n)
    {
        lock (Gate)
        {
            return i % n == 0;
        }
    }

    /// <summary>A condition that does not finish in time: it waits behind the lock, ten
    /// milliseconds at a time (an abort is taken between two sleeps; one long sleep outlived
    /// both aborts on this runtime, measured 2026-10-20).</summary>
    public static bool Slow(int milliseconds)
    {
        lock (Gate)
        {
            var end = Environment.TickCount64 + milliseconds;
            while (Environment.TickCount64 < end)
            {
                Thread.Sleep(10);
            }
            return true;
        }
    }

    /// <summary>A call a step goes over, with a conditioned breakpoint inside.</summary>
    private static int Negate(int n)
    {
        return -n; // BREAK: condinner
    }

    internal static void Run()
    {
        for (var i = 0; i < 100; i++)
        {
            Passes = i; // BREAK: condloop
        }
        Passes = -1; // BREAK: condonce
        Passes = -2; // BREAK: condlog
        Passes = Negate(3); // BREAK: condstep
        Passes = -3; // BREAK: condslow
        // Two threads released together onto one conditioned line, three hits each where
        // the condition holds and three where it does not.
        var start = new ManualResetEventSlim(false);
        var threads = new Thread[2];
        for (var t = 0; t < threads.Length; t++)
        {
            threads[t] = new Thread(() =>
            {
                start.Wait();
                for (var k = 0; k < 6; k++)
                {
                    Interlocked.Increment(ref Passes); // BREAK: condthreads
                }
            }) { Name = "cond-" + t };
            threads[t].Start();
        }
        Thread.Sleep(100);
        start.Set();
        foreach (var thread in threads)
        {
            thread.Join();
        }
        Console.WriteLine($"[conditions] done passes={Passes} text={Cached.Text}"); // BREAK: conddone
    }
}

internal static class ConditionsInitializer
{
    [ModuleInitializer]
    internal static void Initialize()
    {
        if (Environment.GetEnvironmentVariable("FUNCEVAL_CONDITIONS") == "1")
        {
            new Thread(Conditions.Run) { Name = "conditions" }.Start();
        }
    }
}

/// <summary>
/// Virtual dispatch and value types, as the interpreter got them wrong until 2026-10-20
/// (EVALUATOR.md section 8 question 10, "Built ... the bugs the two slices found").
/// Appended, so no line above moves; reached through a module initializer, as
/// <c>Writes</c> is, so every mode reads the same statics.
///
/// <c>KindOf(Polygonal)</c> is "polygon": <c>Polygon</c>'s <c>sealed override</c> (which the
/// walk skipped, reading <c>mdFinal</c> as <c>mdNewSlot</c>, and answered the base's
/// "shape"); <c>KindOf(Hidden)</c> is "shape": <c>Hider</c>'s <c>new virtual</c> starts a slot
/// of its own, which <c>HiderLeaf</c> overrides, and a call through <c>Shape</c> reaches
/// neither; <c>Made(Making)</c> is "covariant", a C# 9 covariant return (an override by
/// <c>MethodImpl</c>). A listing of <c>Polygonal</c> runs the base rows' getters virtually:
/// <c>Sides (FuncEval.Shape)</c> is 4, not the base's <c>NotImplementedException</c>.
/// <c>Flags(2)</c> is 21: an array of an enum named by a <c>TypeDef</c>, which was an array of
/// null references. <c>Same(a, b)</c> reaches <c>ValueType.Equals</c> through
/// <c>constrained.</c> on a struct that does not override it (III.2.1: boxed), and
/// <c>HashOfBoxed()</c> <c>ValueType.GetHashCode</c> on a box, which the walk never reached.
/// </summary>
public class Shape
{
    public virtual int Sides => throw new NotImplementedException();
    public virtual string Kind => "shape";
}

public class Polygon : Shape
{
    public sealed override string Kind => "polygon";
}

public sealed class Square : Polygon
{
    public override int Sides => 4;
}

public class Hider : Shape
{
    public new virtual string Kind => "hider";
}

public sealed class HiderLeaf : Hider
{
    public override string Kind => "leaf";
}

public class Maker
{
    public virtual object Make() => "maker";
}

public sealed class Covariant : Maker
{
    public override string Make() => "covariant";
}

public struct KeyStruct
{
    public int Value;

    public KeyStruct(int value) => Value = value;
}

public enum Hue
{
    Red = 1,
    Green = 2,
}

public static class Dispatch
{
    public static Shape Polygonal = new Square();
    public static Shape Hidden = new HiderLeaf();
    public static Maker Making = new Covariant();
    public static KeyStruct[] Keys = { new KeyStruct(7), new KeyStruct(7), new KeyStruct(8) };
    public static object Boxed = new KeyStruct(7);
    public static int BoxedHash = Boxed.GetHashCode();

    /// <summary>Explicit, so the type is not <c>beforefieldinit</c> and <c>Touch</c> runs it.</summary>
    static Dispatch()
    {
    }

    public static string KindOf(Shape shape) => shape.Kind;

    public static int SidesOf(Shape shape) => shape.Sides;

    public static object Made(Maker maker) => maker.Make();

    public static bool Same(KeyStruct a, KeyStruct b) => System.Collections.Generic.EqualityComparer<KeyStruct>.Default.Equals(a, b);

    public static int HashOfBoxed() => Boxed.GetHashCode();

    public static int Flags(int n)
    {
        var flags = new Hue[n];
        flags[0] |= Hue.Red;
        flags[n - 1] |= Hue.Green;
        return (int)flags[0] + (int)flags[n - 1] * 10;
    }

    internal static void Touch()
    {
    }
}

internal static class DispatchInitializer
{
    [ModuleInitializer]
    internal static void Initialize() => Dispatch.Touch();
}

/// <summary>
/// <c>[DebuggerDisplay]</c> fragments with arguments or operators (EVALUATOR.md section 8
/// question 10, "Built 2026-10-24 ... display fragments"): a fragment that is not a member
/// path is a C# expression, evaluated with the value as <c>this</c> under step 4's rules.
/// Appended, so no line above moves; reached through <c>Fragments.Sample</c>, which a module
/// initializer touches before <c>Main</c> runs, as <c>Writes.Sample</c> is, so every mode --
/// <c>never</c> included -- lists the same values.
/// </summary>
public static class Fragments
{
    public static readonly Fragmented Sample = new Fragmented();

    /// <summary>Explicit, so the type is not <c>beforefieldinit</c> and <c>Touch</c> runs it.</summary>
    static Fragments()
    {
    }

    internal static void Touch()
    {
    }
}

internal static class FragmentsInitializer
{
    [ModuleInitializer]
    internal static void Initialize() => Fragments.Touch();
}

/// <summary>One field per shape, so expanding <c>Fragments.Sample</c> lists them all.</summary>
public sealed class Fragmented
{
    public Indexed Indexed = new Indexed();
    public Operators Operators = new Operators();
    public Argued Argued = new Argued();
    public LockedArgument Locked = new LockedArgument();
    public Throwing Throwing = new Throwing();
    public Bumping Bumping = new Bumping();
    public Pair Pair = new Pair(3, 4);
    public Scoped Scoped = new Scoped();
}

/// <summary>Indexes, interpreted alone: <c>first 4, last 6, b</c>.</summary>
[System.Diagnostics.DebuggerDisplay("first {Items[0]}, last {this.Items[Items.Length - 1]}, {Names[1],nq}")]
public sealed class Indexed
{
    public int[] Items = { 4, 5, 6 };
    public System.Collections.Generic.List<string> Names = new System.Collections.Generic.List<string> { "a", "b" };
}

/// <summary>Operators, one over a property with a body, interpreted alone:
/// <c>7 false less</c>.</summary>
[System.Diagnostics.DebuggerDisplay("{Count + 1} {A == B} {A < B ? \"less\" : \"more\",nq}")]
public sealed class Operators
{
    public int A = 2;
    public int B = 3;

    public int Count => A * B;
}

/// <summary>A call with an argument, interpreted alone: <c>picked second</c>.</summary>
[System.Diagnostics.DebuggerDisplay("picked {Pick(1),nq}")]
public sealed class Argued
{
    public string First = "first";
    public string Second = "second";

    public string Pick(int i) => i == 0 ? First : Second;
}

/// <summary>A call with an argument behind a lock the interpreter will not take alone: made
/// in the program. <c>sum 10</c>.</summary>
[System.Diagnostics.DebuggerDisplay("sum {Add(3)}")]
public sealed class LockedArgument
{
    public int Base = 7;

    public int Add(int more)
    {
        lock (this)
        {
            return Base + more;
        }
    }
}

/// <summary>A fragment that throws: the error takes its place, and the rest renders.</summary>
[System.Diagnostics.DebuggerDisplay("ok {Divide(0)} {Base}")]
public sealed class Throwing
{
    public int Base = 5;

    public int Divide(int by) => Base / by;
}

/// <summary>A call that writes to the program (it adds to <c>Count</c>): offered saying so
/// under <c>onRequest</c>, made under <c>always</c>.</summary>
[System.Diagnostics.DebuggerDisplay("bumped {Bump(2)}")]
public sealed class Bumping
{
    public int Count;

    public int Bump(int by) => Count += by;
}

/// <summary>A struct, held in place in its owner: <c>this</c> is that struct. <c>7</c>.</summary>
[System.Diagnostics.DebuggerDisplay("{X + Y}")]
public struct Pair
{
    public int X;
    public int Y;

    public Pair(int x, int y)
    {
        X = x;
        Y = y;
    }
}

/// <summary>A fragment naming <c>Main</c>'s local <c>local</c>: not in a display's scope, which
/// is the type's, so the evaluation refuses and the display falls back to
/// <c>{FuncEval.Scoped}</c> in every mode.</summary>
[System.Diagnostics.DebuggerDisplay("{Value + local}")]
public sealed class Scoped
{
    public int Value = 1;
}

/// <summary>
/// A static property whose getter computes a string, at the root of a chain: a member after
/// it is read from the computed value, never dropped (2026-10-24; a member after a computed
/// *instance* property was dropped, <c>Polygonal.Kind.Length</c> answering "polygon").
/// Appended, so no line above moves.
/// </summary>
public static class StaticChains
{
    public static string Word = "abc";

    public static string Computed => Word + "de";
}

/// <summary>
/// Step into a chosen call of a statement (DAP <c>stepInTargets</c>, 2026-10-24): three calls
/// on one line, two of them to the same method, and a call the statement never makes. Runs
/// only when the launch sets <c>FUNCEVAL_STEPTARGETS=1</c>, on a thread a module initializer
/// starts, as <c>Conditions</c> does. Appended, so no line above moves.
/// </summary>
public static class StepTargets
{
    public static int Result;

    public static int Inner(int n)
    {
        return n + 1; // BREAK: target_inner
    }

    public static int Outer(int a, int b)
    {
        return a * b; // BREAK: target_outer
    }

    public static int Never(int n)
    {
        return n - 1; // BREAK: target_never
    }

    internal static void Run()
    {
        Result = Outer(Inner(1), Inner(2)); // BREAK: targets
        Result = Result > 100 ? Never(Result) : Result; // BREAK: targets_cond
        Result += 1; // BREAK: targets_after
    }
}

internal static class StepTargetsInitializer
{
    [ModuleInitializer]
    internal static void Initialize()
    {
        if (Environment.GetEnvironmentVariable("FUNCEVAL_STEPTARGETS") == "1")
        {
            new Thread(StepTargets.Run) { Name = "steptargets" }.Start();
        }
    }
}

/// <summary>
/// A <c>[DebuggerDisplay]</c> member path that runs through a computed value
/// (<c>{Full.Length}</c>, <c>Full</c> a property that concatenates) and a specifier after a
/// space (<c>{Full, nq}</c>): <c>12 Ada Lovelace</c> where code may run, the type under
/// <c>never</c> (2026-10-24; both abandoned the display before). Appended, so no line above
/// moves; touched by a module initializer, as <c>Fragments.Sample</c> is.
/// </summary>
[System.Diagnostics.DebuggerDisplay("{Full.Length} {Full, nq}")]
public sealed class Named
{
    public string First = "Ada";
    public string Last = "Lovelace";

    public string Full => First + " " + Last;
}

public static class Paths
{
    public static readonly Named Sample = new Named();
}

internal static class PathsInitializer
{
    [ModuleInitializer]
    internal static void Initialize()
    {
        _ = Paths.Sample;
    }
}

/// <summary>
/// A struct copy the evaluation holds, put to use (EVALUATOR.md section 8 question 10, "Built
/// 2026-10-24 ... a copy's properties, its ToString, a call on it"): <c>Copies.Prices["tea"]</c>
/// is a <c>Money</c> the interpreted indexer copies out of an entry, which nothing in the
/// program holds. Its properties, its <c>ToString</c>, its indexer and its methods run against
/// the copy, and it is passed on as an argument. Appended, so no line above moves; touched by a
/// module initializer, as <c>Fragments</c> is, so every mode lists the same values.
/// </summary>
public static class Copies
{
    public static readonly System.Collections.Generic.Dictionary<string, Money> Prices = new System.Collections.Generic.Dictionary<string, Money>
    {
        ["tea"] = new Money(3, "EUR"),
        ["cake"] = new Money(5, "EUR"),
    };

    /// <summary>A class whose property returns a copy with no call: listed implicitly, so its
    /// rows follow the mode.</summary>
    public static readonly Wallet Purse = new Wallet();

    /// <summary>Explicit, so the type is not <c>beforefieldinit</c> and <c>Touch</c> runs it.</summary>
    static Copies()
    {
    }

    internal static void Touch()
    {
    }

    public static int Total(Money a, Money b) => a.Amount + b.Amount;
}

public sealed class Wallet
{
    private readonly Money _cash = new Money(7, "EUR");

    /// <summary>A copy of <c>_cash</c>, read by the interpreted getter: <c>{7 EUR}</c>.</summary>
    public Money Cash => _cash;
}

internal static class CopiesInitializer
{
    [ModuleInitializer]
    internal static void Initialize() => Copies.Touch();
}

/// <summary>No <c>[DebuggerDisplay]</c>: its <c>ToString</c> override is its presentation,
/// <c>{3 EUR}</c>, interpreted alone.</summary>
public readonly struct Money
{
    public Money(int amount, string currency)
    {
        Amount = amount;
        Currency = currency;
    }

    public int Amount { get; }

    public string Currency { get; }

    /// <summary>A property with a body, interpreted against the copy: <c>6</c>.</summary>
    public int Doubled => Amount * 2;

    /// <summary>Behind a lock the interpreter will not take alone: made in the program, with the
    /// copy boxed as its receiver. <c>103</c>.</summary>
    public int Locked
    {
        get
        {
            lock (Copies.Prices)
            {
                return Amount + 100;
            }
        }
    }

    public int this[int times] => Amount * times;

    public Money Plus(int more) => new Money(Amount + more, Currency);

    public override string ToString() => Amount.ToString() + " " + Currency;
}
