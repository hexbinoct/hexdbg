using System.Collections.Generic;

namespace Basics;

/// <summary>
/// First corpus program. Deliberately small and deliberately boring: the point of the
/// opening scenario is to prove the harness captures and diffs faithfully, not to stress
/// the debuggers. ROADMAP 6.2 lists what the corpus grows into — generics, async state
/// machines, iterators, Span&lt;T&gt;, DebuggerDisplay, cyclic graphs, paging boundaries.
///
/// The breakpoint line is asserted by scenarios/basics.json. If you edit this file above
/// the Probe body, update that line number or the scenario will stop somewhere else and
/// the diff will be meaningless rather than empty.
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
        var total = numbers.Length + names.Count + lookup.Count;
        System.Console.WriteLine($"[basics] total={total} chain={chain.Name} text={text} " +
                                 $"flag={flag} ratio={ratio} missing={missing ?? "(null)"}");
    }
}
