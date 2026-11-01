using System;
using System.Collections.Generic;

namespace Generated;

/// <summary>
/// Objects whose types the C# compiler wrote, or whose fields it named, expanded in the
/// variables tree: which of their `&lt;`-named fields a reader is shown
/// (hexdbg/crates/engine/tests/generated_names.rs). Roslyn names every field it invents with a
/// leading `&lt;` (GeneratedNames.cs) so no source identifier can collide with it; a debugger
/// decides which of them are bookkeeping and which stand for something the user wrote.
/// </summary>
public static class Program
{
    public static int Main()
    {
        var owner = new Owner(5);
        IEnumerator<int> iterator = owner.Count(3).GetEnumerator();
        iterator.MoveNext();
        iterator.MoveNext();
        Func<int, int> closure = owner.Adder(10);
        Func<int, int> stateless = n => n * 2;
        var anonymous = new { Name = "pair", Count = 2 };
        var point = new Point(1, 2);
        var auto = new Auto { Value = 7 };
        Auto.Shared = 9;
        var seeded = new Seeded(4);
        var buffer = new Buffer();
        buffer.Fill();
        Console.WriteLine($"[generated] {iterator.Current} {closure(1)} {stateless(1)} {anonymous.Name} {point.X} {auto.Value} {seeded.Doubled} {buffer.First}"); // BREAK: expanded
        return 0;
    }
}

public sealed class Owner(int bias)
{
    public int Bias = bias;

    /// A struct a getter makes: read by interpreting the getter, it is a copy the evaluation
    /// holds (hexdbg's `StructCopy`), and its `<factor>P` is a compiler-named field of a copy.
    public Scaled Scale => new Scaled(Bias);

    /// An instance iterator: its state machine holds `<>4__this`, the parameter `limit`
    /// twice (`limit` and `<>3__limit`), a hoisted local `<i>5__1`, and the lowering's own
    /// `<>1__state`, `<>2__current` and `<>l__initialThreadId`.
    public IEnumerable<int> Count(int limit)
    {
        for (var i = 0; i < limit; i++)
        {
            yield return i + Bias;
        }
    }

    /// A lambda capturing a parameter, a local of an outer scope and `this`: the display
    /// class holds `step` and `<>4__this`, and the inner scope's holds `offset` and
    /// `CS$<>8__locals1`, the link to the outer one.
    public Func<int, int> Adder(int step)
    {
        Func<int, int> made;
        {
            var offset = 1;
            made = n => n + step + offset + Bias;
        }
        return made;
    }
}

/// A positional record: `X` and `Y` are auto-properties over `<X>k__BackingField` and
/// `<Y>k__BackingField`, and the compiler adds `EqualityContract`, a property with no field.
public record Point(int X, int Y);

public sealed class Auto
{
    public int Value { get; set; }
    public static int Shared { get; set; }
}

/// A primary constructor's parameter captured by a member: stored in `<seed>P`, which the
/// compiler marks `[DebuggerBrowsable(Never)]`.
public sealed class Seeded(int seed)
{
    public int Doubled => seed * 2;
}

/// The same capture in a struct: `<factor>P`.
public readonly struct Scaled(int factor)
{
    public int Twice => factor * 2;
}

/// A fixed-size buffer: the field is `Data`, of a compiler-made struct type
/// `<Data>e__FixedBuffer` whose one field is `FixedElementField`. The field's own name is the
/// user's.
public unsafe struct Buffer
{
    public fixed int Data[4];

    public int First => Data[0];

    public void Fill()
    {
        for (var i = 0; i < 4; i++)
        {
            Data[i] = i + 1;
        }
    }
}
