using System.Diagnostics;

namespace Shapes;

/// <summary>
/// ROADMAP 6.2: records, structs, and the debugger presentation attributes.
///
/// This is the corpus program that targets ROADMAP 4C / Phase 2 directly.
/// <c>DebuggerDisplay</c> is called out there as the single best visible-quality return in
/// the project and the precondition for the agent surface being useful at all, so whether
/// an engine honours these attributes is a first-class thing to diff.
/// </summary>
[DebuggerDisplay("{Amount} {Currency,nq}")]
public readonly record struct Money(decimal Amount, string Currency);

public record Person(string First, string Last)
{
    public int Age { get; init; }
    public string Full => $"{First} {Last}";
}

[DebuggerTypeProxy(typeof(BagProxy))]
public sealed class Bag
{
    [DebuggerBrowsable(DebuggerBrowsableState.Never)]
    public int[] Hidden = { 1, 2, 3 };

    public int Count => Hidden.Length;

    internal sealed class BagProxy
    {
        private readonly Bag _bag;

        public BagProxy(Bag bag) => _bag = bag;

        public int Total
        {
            get
            {
                var total = 0;
                foreach (var value in _bag.Hidden)
                {
                    total += value;
                }
                return total;
            }
        }
    }
}

public struct Mutable
{
    public int A;
    public string B;
}

public static class Program
{
    public static void Main()
    {
        var money = new Money(12.5m, "USD");
        var person = new Person("Ada", "Lovelace") { Age = 36 };
        var bag = new Bag();
        var mutable = new Mutable { A = 1, B = "b" };
        var boxed = (object)mutable;

        // Pointer-sized integers whose value does not fit in 32 bits, and a long beside them as
        // the control: a debugger that reads a native int as an int shows the low half
        // (0x56789ABC, 0x76543210, and 0x80000001 with its sign) and still shows the long whole.
        // Declared last so the locals above keep their slots.
        nint wideNint = unchecked((nint)0x123456789ABC);
        nuint wideNuint = unchecked((nuint)0xFEDCBA9876543210);
        nint highBit = unchecked((nint)0x180000001);
        long wideLong = 0x123456789ABC;
        _ = (wideNint, wideNuint, highBit, wideLong);

        Console.WriteLine($"[shapes] {money} {person.Full} {bag.Count} {mutable.A} {boxed}"); // BREAK: shapes
    }
}
