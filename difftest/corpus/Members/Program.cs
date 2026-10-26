// ROADMAP 4C / Phase 2: the other two presentation attributes, [DebuggerBrowsable] and
// [DebuggerTypeProxy] - which children a value has, rather than what its summary says.
//
// `corpus/Shapes` has one `Bag` carrying both and asks only whether an arm honours them;
// `corpus/ported/VSCodeTestVariables` has a struct with RootHidden and Never on properties
// that no scenario inspects. This program asks how, one local per shape, the way
// `corpus/Display` does for [DebuggerDisplay]. sharpdbg is again the only arm known to
// honour either, so it is the reference and netcoredbg is the control.
//
// The two attributes are not the same kind of work and the corpus keeps them apart:
//
// * Browsable is metadata plus presentation. Every field below is readable without a
//   func-eval, so an engine can honour it in Phase 2.
// * A TypeProxy's members are computed by user code - the debugger has to CONSTRUCT the
//   proxy (`new CountedProxy(counted)`) and read it - so honouring it at all needs
//   func-eval, which is Phase 3. The locals are here to measure the oracles and to hold
//   the judgement that says so.
//
// The trap this program exists to record: the C# compiler emits
// [DebuggerBrowsable(Never)] on the backing field of every auto-property. An engine that
// hides Never-marked fields without excluding compiler-generated backing fields deletes
// every auto-property from its own output. `Auto` below is the control for that.

using System.Diagnostics;

namespace Members;

// Never hides; Collapsed is the default and hides nothing; no attribute is the default.
public sealed class Fields
{
    public int Shown = 1;

    [DebuggerBrowsable(DebuggerBrowsableState.Never)]
    public int Hidden = 2;

    [DebuggerBrowsable(DebuggerBrowsableState.Collapsed)]
    public int Folded = 3;
}

// RootHidden on a field holding an array: the elements belong to the parent.
public sealed class LiftedArray
{
    public string Label = "arr";

    [DebuggerBrowsable(DebuggerBrowsableState.RootHidden)]
    public int[] Items = { 10, 20, 30 };
}

public sealed class Inner
{
    public int A = 4;
    public int B = 5;
}

// RootHidden on a field holding an object: that object's members belong to the parent.
public sealed class LiftedObject
{
    public string Label = "obj";

    [DebuggerBrowsable(DebuggerBrowsableState.RootHidden)]
    public Inner Part = new();
}

// RootHidden with nothing to lift: a scalar has no children, and a null has no members.
// Neither has an obviously right answer, which is why both are recorded rather than
// asserted. The ported VSCodeTestVariables does the scalar case too.
public sealed class LiftedNothing
{
    [DebuggerBrowsable(DebuggerBrowsableState.RootHidden)]
    public int Scalar = 6;

    [DebuggerBrowsable(DebuggerBrowsableState.RootHidden)]
    public Inner? Nothing = null;

    public int Tail = 7;
}

// Never on a base class's field, reached through the derived type's expansion.
public class BaseWithHidden
{
    [DebuggerBrowsable(DebuggerBrowsableState.Never)]
    public int BaseHidden = 8;

    public int BaseShown = 9;
}

public sealed class DerivedFields : BaseWithHidden
{
    public int Own = 10;
}

// Never on a static, which an engine reaches through its `Static members` node rather
// than the instance field list.
public sealed class Statics
{
    [DebuggerBrowsable(DebuggerBrowsableState.Never)]
    public static int HiddenStatic = 11;

    public static int ShownStatic = 12;

    public int Instance = 13;
}

// Browsable on properties. The attribute lands on the property, not on any field, so an
// engine that lists fields only has nothing to act on and an engine that lists properties
// does. Both a stored property and a computed one.
public sealed class Props
{
    [DebuggerBrowsable(DebuggerBrowsableState.Never)]
    public int NeverStored { get; } = 14;

    public int ShownStored { get; } = 15;

    [DebuggerBrowsable(DebuggerBrowsableState.Never)]
    public int NeverComputed => 16;
}

// The control for the trap: two ordinary auto-properties, whose backing fields the
// compiler marks [CompilerGenerated] AND [DebuggerBrowsable(Never)]. Both must still be
// visible, under the property's name, on every arm.
public sealed class Auto
{
    public int Value { get; } = 17;
    public string Text { get; } = "t";
}

// The second half of the trap, and the one with no obvious answer. A primary constructor
// captures its parameter in a compiler-generated field, `<seed>P`, which the compiler ALSO
// marks [DebuggerBrowsable(Never)] - but unlike an auto-property's backing field there is
// no property to show in its place, so honouring the attribute means the captured value is
// not reachable at all and `Captured` expands to `Plain` alone.
public sealed class Captured(int seed)
{
    public int Plain = 50;

    public int Doubled => seed * 2;
}

// A proxy whose members are computed properties: the ordinary shape, and the one that
// needs the proxy constructed and its getters run.
[DebuggerTypeProxy(typeof(CountedProxy))]
public sealed class Counted
{
    public int[] Raw = { 1, 2, 3, 4 };

    internal sealed class CountedProxy
    {
        private readonly Counted _counted;

        public CountedProxy(Counted counted) => _counted = counted;

        public int Count => _counted.Raw.Length;
        public int First => _counted.Raw[0];
    }
}

// A proxy exposing a FIELD it filled in its constructor. Reading the member needs no
// getter, but the proxy still has to be constructed, so this is not the easier case it
// looks like - which is the point of having it.
[DebuggerTypeProxy(typeof(FieldProxy))]
public sealed class Fielded
{
    public int Real = 20;

    internal sealed class FieldProxy
    {
        public int Doubled;

        public FieldProxy(Fielded fielded) => Doubled = fielded.Real * 2;
    }
}

// A proxy whose constructor throws: what an arm shows when the presentation itself fails.
[DebuggerTypeProxy(typeof(AngryProxy))]
public sealed class Angry
{
    public int X = 30;

    internal sealed class AngryProxy
    {
        public AngryProxy(Angry angry) => throw new InvalidOperationException("proxy refused");

        public int Y => 0;
    }
}

// Both attributes at once, and Browsable inside the proxy: Never on a proxy member.
[DebuggerTypeProxy(typeof(MixedProxy))]
[DebuggerDisplay("mixed {Real}")]
public sealed class Mixed
{
    [DebuggerBrowsable(DebuggerBrowsableState.Never)]
    public int Real = 40;

    public int Also = 41;

    internal sealed class MixedProxy
    {
        private readonly Mixed _mixed;

        public MixedProxy(Mixed mixed) => _mixed = mixed;

        [DebuggerBrowsable(DebuggerBrowsableState.Never)]
        public int HiddenOnProxy => _mixed.Real;

        public int Sum => _mixed.Real + _mixed.Also;
    }
}

// Getters that throw, listed as rows when the object is expanded (EVALUATOR.md section 8
// question 4, 2026-10-26): Visual Studio shows such a row as "'raised.Getters.Refused' threw
// an exception of type '...'", typed and expandable to the exception. `Refused` throws an
// exception it constructs; `Quotient` divides by a zero the compiler cannot see, which the
// runtime raises itself; `Loaded` calls a P/Invoke whose library does not exist, so the
// exception is one the program raises in a call a debugger has to make in it.
public sealed class Raising
{
    public int Kept = 60;
    public int Zero = 0;

    public int Refused => throw new InvalidOperationException("getter refused");
    public int Quotient => Kept / Zero;
    public int Loaded => Missing();

    [System.Runtime.InteropServices.DllImport("hexdbg-no-such-library")]
    private static extern int Missing();
}

// The local that holds it, one level up: at the scenario's variables depth the throwing rows
// are captured with their shape (value, type, whether they expand) and the exceptions' own
// members are not -- an exception's fields are the exception scenarios' subject, not this one's.
public sealed class Raised
{
    public Raising Getters = new();
}

public static class Program
{
    public static void Main()
    {
        var fields = new Fields();
        var liftedArray = new LiftedArray();
        var liftedObject = new LiftedObject();
        var liftedNothing = new LiftedNothing();
        var derived = new DerivedFields();
        var statics = new Statics();
        var props = new Props();
        var auto = new Auto();
        var captured = new Captured(7);
        var counted = new Counted();
        var fielded = new Fielded();
        var angry = new Angry();
        var mixed = new Mixed();
        // A CoreLib type whose proxy is the whole reason to want the attribute.
        var lazy = new Lazy<int>(() => 99);
        _ = lazy.Value;
        // Last, so every local above keeps its index in the captured paths.
        var raised = new Raised();

        Console.WriteLine($"[members] {fields.Shown} {liftedArray.Label} {liftedObject.Label} " +
                          $"{liftedNothing.Tail} {derived.Own} {statics.Instance} {props.ShownStored} " +
                          $"{auto.Value}{auto.Text} {captured.Doubled} {counted.Raw.Length} {fielded.Real} {angry.X} " +
                          $"{mixed.Also} {lazy.Value} {Statics.ShownStatic} {Statics.HiddenStatic}");
        Console.WriteLine("[members] ready"); // BREAK: members
    }
}
