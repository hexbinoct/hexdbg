using System;
using System.Collections.Generic;

namespace Basics;

/// <summary>
/// First corpus program. Deliberately small and deliberately boring: the point of the
/// opening scenario is to prove the harness captures and diffs faithfully, not to stress
/// the debuggers. ROADMAP 6.2 lists what the corpus grows into — generics, async state
/// machines, iterators, Span&lt;T&gt;, DebuggerDisplay, cyclic graphs, paging boundaries.
///
/// Breakpoints are placed by `// BREAK: name` markers, which scenarios refer to by name,
/// so editing this file cannot silently move a scenario's stop somewhere else.
/// </summary>
public sealed class Node
{
    public int Id;
    public string Name = "";
    public Node? Next;
}

public static class Program
{
    public static void Main()
    {
        var numbers = new[] { 3, 1, 4, 1, 5 };
        var names = new List<string> { "alpha", "beta" };
        var lookup = new Dictionary<string, int> { ["one"] = 1, ["two"] = 2 };
        var chain = new Node { Id = 1, Name = "head", Next = new Node { Id = 2, Name = "tail" } };
        var text = "hello";
        var flag = true;
        double ratio = 1.5;
        string? missing = null;

        Probe(numbers, names, lookup, chain, text, flag, ratio, missing);
    }

    private static void Probe(
        int[] numbers,
        List<string> names,
        Dictionary<string, int> lookup,
        Node chain,
        string text,
        bool flag,
        double ratio,
        string? missing)
    {
        var total = numbers.Length + names.Count + lookup.Count; // BREAK: probe
        System.Console.WriteLine($"[basics] total={total} chain={chain.Name} text={text} " +
                                 $"flag={flag} ratio={ratio} missing={missing ?? "(null)"}");
    }
}

/// <summary>
/// Members that exist for the engine's own tests and for nothing else — no scenario reads
/// them, and nothing here is reachable from <c>Main</c>, so adding to this file cannot move
/// a captured value or a captured line. They are appended rather than inserted for the same
/// reason: every existing line keeps its number.
///
/// That promise was broken once, by the commit that made it: it also added `using System;`
/// at line 1, which moved every line below it down by one. `Basics.Program.Probe` is line 47
/// in the archives taken before it and line 48 in the ones after, and a box whose corpus
/// binary predated the change bound `// BREAK: probe` to the *next* statement and read
/// `total` as 9 rather than 0. Nothing above this block may move again. Anything added here
/// goes below, and a new `using` goes nowhere -- spell the type out instead.
///
/// Each one reaches a path the M3c review found wrong on 2026-09-15, none of which any
/// corpus row reached — which is why they were wrong answers nobody had seen.
/// <c>hexdbg/crates/engine/tests/basics.rs</c> asserts what each must say.
/// </summary>
public enum Colour
{
    None = 0,
    Red = 1,
    Green = 2,
}

public interface ILabelled
{
    string Label { get; }
}

public sealed class Tag : ILabelled
{
    public string Label => "tag";
}

public static class Probes
{
    /// <summary>`box int32` in, `unbox.any Nullable&lt;int32&gt;` out. Must be true: the
    /// nullable holds a value, and the value is zero.</summary>
    public static bool ZeroThroughObjectHasValue => ((int?)(object)0).HasValue;

    /// <summary>`isinst` against an interface. The interface table is not read yet, so the
    /// only honest answers are "yes" or a refusal — never the silent `false` that sends a
    /// getter down the branch the program would not have taken.</summary>
    public static bool BoxedIsLabelled => Id<object>(0) is ILabelled;

    /// <summary>The positive half of the pair above, and the reason the negative one means
    /// anything: the same line, the same boxed int, against an interface it *does*
    /// implement. A `false` from a walk that can see no rows looks exactly like a `false`
    /// from a walk that saw them all, and only this one says which happened. `new Tag()`
    /// would have been the obvious spelling and is deliberately not used: allocating in the
    /// debuggee is the one thing this evaluator will not do.</summary>
    public static bool BoxedIsComparable => Id<object>(0) is IComparable;

    /// <summary>`initobj` on an enum through a generic, which is the one spelling C# does
    /// not fold to a constant. The zero of an enum has to be the underlying zero, or it
    /// compares equal to nothing the debuggee holds — not even the enum's own zero.</summary>
    public static bool ZeroColourIsNone => Zero<Colour>() == Colour.None;

    /// <summary>Unboxing is exact (III.4.32), so this raises rather than answering 5.</summary>
    public static long FiveAsLong => (long)(object)5;

    // No static *storage* anywhere in this class, deliberately. Nothing in `Main` touches
    // `Probes`, so the runtime never loads it, and a static field of an unloaded type reads
    // as the section 8 question 3 refusal rather than as a value — which would make every
    // assertion below pass for the wrong reason.
    private static T Zero<T>() => default!;

    private static T Id<T>(T value) => value;
}

/// <summary>
/// Throws the interpreter raises itself, for the response shape of a throw (`EVALUATOR.md`
/// section 8 question 4, built 2026-10-25): a null dereference and a division by zero inside
/// a getter. <c>hexdbg/crates/hexdbg/tests/throws.rs</c> reads them over DAP. Appended, like
/// <c>Probes</c>, and never touched by <c>Main</c>.
/// </summary>
public static class Raises
{
    /// <summary>`callvirt` on a null `this`: the program's NullReferenceException.</summary>
    public static int NullLength => Id<string>(null!).Length;

    /// <summary>`div` by a zero the compiler cannot see: the program's DivideByZeroException.</summary>
    public static int Quotient => 7 / Id(0);

    private static T Id<T>(T value) => value;
}
