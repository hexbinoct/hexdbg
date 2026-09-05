// ROADMAP 4C / Phase 2: [DebuggerDisplay], one shape per local.
//
// `corpus/Shapes` has one DebuggerDisplay type and asks only whether an engine honours the
// attribute at all. This program asks *how*: which expressions inside the braces an engine
// evaluates, what it does with the ones it cannot, how a string is quoted, what the format
// specifiers mean, whether the attribute is inherited, and whether a display is used for a
// child and inside another display.
//
// sharpdbg is the only arm known to honour the attribute, so it is the reference this is
// measured against; netcoredbg honours none of the three presentation attributes and is
// expected to render `{Ns.Type}` throughout, which makes it the control.
//
// Every field and auto-property here is readable without a func-eval, on purpose, except
// the three under "needs a call" — those separate "the engine has no DebuggerDisplay" from
// "the engine has one but cannot evaluate this fragment".

using System.Diagnostics;

namespace Display;

// The plain case: two auto-properties, one of them a string shown without quotes.
[DebuggerDisplay("{Amount} {Currency,nq}")]
public sealed class Money
{
    public Money(decimal amount, string currency) => (Amount, Currency) = (amount, currency);

    public decimal Amount { get; }
    public string Currency { get; }
}

// The same members with no `nq`: whether a string fragment keeps its quotes.
[DebuggerDisplay("{Amount} {Currency}")]
public sealed class QuotedMoney
{
    public QuotedMoney(decimal amount, string currency) => (Amount, Currency) = (amount, currency);

    public decimal Amount { get; }
    public string Currency { get; }
}

// A private field, and a member path through another object. `Next` is null on the tail,
// so `{Next._name}` also asks what an engine does with a member of null. Every fragment
// here is a field, so an engine with no func-eval can still render the whole string.
[DebuggerDisplay("{_name,nq} -> {Next._name,nq}")]
public sealed class Link
{
    private readonly string _name;

    public Link(string name, Link? next)
    {
        _name = name;
        Next = next;
    }

    public string Name => _name;
    public Link? Next { get; }
}

// Literal text with no braces at all, and escaped braces around a fragment.
[DebuggerDisplay("literal, no fragments")]
public sealed class Constant
{
    public int Ignored = 7;
}

[DebuggerDisplay("\\{{Value}\\}")]
public sealed class Braced
{
    public int Value = 3;
}

// An empty display string: the attribute is present and says nothing.
[DebuggerDisplay("")]
public sealed class Empty
{
    public int Value = 1;
}

// A fragment that names nothing. What an engine puts in its place is the interesting part.
[DebuggerDisplay("{NoSuchMember}")]
public sealed class Missing
{
    public int Value = 2;
}

// Needs a call: a computed property and a method. An engine with a working DebuggerDisplay
// but no func-eval can still do everything above and neither of these.
[DebuggerDisplay("{Sum}")]
public sealed class Summed
{
    public int A = 20;
    public int B = 22;
    public int Sum => A + B;
}

[DebuggerDisplay("{Describe()}")]
public sealed class Called
{
    public int Value = 5;

    public string Describe() => $"called {Value}";
}

// Inheritance: the attribute is Inherited = true, so `Derived` with none of its own shows
// the base's, and `Overriding` shows its own.
[DebuggerDisplay("base {Tag,nq}")]
public class Base
{
    public string Tag = "b";
}

public sealed class Derived : Base
{
    public int Extra = 9;
}

[DebuggerDisplay("derived {Extra}")]
public sealed class Overriding : Base
{
    public int Extra = 10;
}

// Name= and Type= alongside the display string: they name the name and type columns, and
// say nothing about the value.
[DebuggerDisplay("{Value}", Name = "renamed", Type = "RetypedThing")]
public sealed class Labelled
{
    public int Value = 11;
}

// A generic type, and a fragment holding a value whose own type has a display.
[DebuggerDisplay("box of {Value}")]
public sealed class Box<T>
{
    public Box(T value) => Value = value;

    public T Value { get; }
}

// Self-referential: `Other` points back, so an engine that formats a fragment by formatting
// its display recurses unless it stops.
[DebuggerDisplay("cycle {Other}")]
public sealed class Cycle
{
    public Cycle? Other;
}

// A struct, to check the attribute is read the same way off a value type, and a nested
// enum member inside the display.
public enum Level
{
    Low,
    High,
}

[DebuggerDisplay("{Level} at {Depth}")]
public struct Reading
{
    public Level Level;
    public int Depth;
}

public static class Program
{
    public static void Main()
    {
        var money = new Money(12.5m, "USD");
        var quoted = new QuotedMoney(12.5m, "USD");
        var link = new Link("head", new Link("tail", null));
        var constant = new Constant();
        var braced = new Braced();
        var empty = new Empty();
        var missing = new Missing();
        var computed = new Summed();
        var called = new Called();
        var derived = new Derived();
        var overriding = new Overriding();
        var labelled = new Labelled();
        var box = new Box<Money>(new Money(1m, "EUR"));
        var cycle = new Cycle();
        cycle.Other = cycle;
        var reading = new Reading { Level = Level.High, Depth = 4 };

        // An array and a list of displayed elements: a display has to reach a child too.
        var wallet = new[] { new Money(1m, "GBP"), new Money(2m, "JPY") };
        var boxes = new List<Money> { new Money(3m, "CHF") };

        Console.WriteLine($"[display] {money.Amount} {link.Name} {constant.Ignored} {braced.Value} " +
                          $"{empty.Value} {missing.Value} {computed.Sum} {called.Describe()} {derived.Extra} " +
                          $"{overriding.Extra} {labelled.Value} {box.Value.Amount} {cycle.Other!.GetHashCode()} " +
                          $"{reading.Depth} {quoted.Amount} {wallet.Length} {boxes.Count}");
        Console.WriteLine("[display] ready"); // BREAK: display
    }
}
