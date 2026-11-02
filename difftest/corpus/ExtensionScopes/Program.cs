using System;
using System.Collections.Generic;
using System.Linq;
using static ExtensionScopes.Imported.Shouting;

namespace ExtensionScopes;

/// <summary>
/// Which extension methods are in scope, as C# decides it (§12.8.10.3), for the engine's own
/// tests (<c>engine/tests/extension_scopes.rs</c>; no scenario reads this program). The
/// compiler searches one set at a time, innermost first, and takes the first set in which a
/// method applies: the frame's namespace, then the <c>using</c>s of its declaration, then
/// each enclosing namespace, then the file's <c>using</c>s and the project's
/// <c>global using</c>s. A namespace nobody imports contributes nothing.
/// <list type="bullet">
/// <item><see cref="Local.Sum"/> has <c>Enumerable.Sum(IEnumerable&lt;int&gt;)</c>'s exact
/// signature, and is in this namespace: <c>numbers.Sum()</c> is <c>Local.Sum</c>, never
/// ambiguous, because LINQ's set is never reached.</item>
/// <item><c>using static Shouting</c> brings in <c>Shouting</c>'s extensions;
/// <c>Whispering</c>, in the same namespace and not imported, is not in scope.</item>
/// <item><see cref="Inner.NoLinq"/>'s file imports no <c>System.Linq</c>: there
/// <c>numbers.Max()</c> does not compile, <c>numbers.Sum()</c> is still <c>Local.Sum</c>
/// (an enclosing namespace), and <c>Twice</c> comes in through the global using.</item>
/// </list>
/// </summary>
public static class Program
{
    public static void Main()
    {
        var numbers = new List<int> { 4, 8, 15 };
        var localSum = numbers.Sum();
        var linqMax = numbers.Max();
        var shouted = numbers.Shout();
        var whispered = Imported.Whispering.Whisper(numbers);
        var inner = Inner.NoLinq.Probe(numbers);
        Console.WriteLine($"[extension-scopes] {localSum} {linqMax} {shouted} {whispered} {inner}"); // BREAK: main
    }
}

/// <summary>LINQ's <c>Sum</c> signature, answering -1 so a test can tell which one ran.</summary>
public static class Local
{
    public static int Sum(this IEnumerable<int> source) => -1;
}
