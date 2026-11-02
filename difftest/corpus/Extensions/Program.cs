using System.Collections;
using System.Reflection.Metadata;

namespace Extensions;

/// <summary>
/// Extension-method calls as C# binds them, for the engine's own tests
/// (<c>engine/tests/extension_calls.rs</c>; no scenario reads this program). Found on Jellyfin,
/// 2026-11-01, where <c>Request.Headers.Any()</c> was refused as ambiguous and
/// <c>Request.Headers.Last().Key</c> answered null:
/// <list type="bullet">
/// <item>LINQ over a <c>Dictionary</c> infers <c>TSource</c> as a constructed
/// <c>KeyValuePair&lt;string, int&gt;</c>.</item>
/// <item><see cref="Untyped.Any"/>, public, takes the non-generic <c>IEnumerable</c>, and is in
/// this namespace: C# searches the frame's namespace before the imported ones and takes the
/// first set with an applicable method, so <c>numbers.Any()</c> below compiles to
/// <c>Untyped.Any</c>, not LINQ's <c>Any&lt;T&gt;</c> (the built IL, 2026-11-02; this said the
/// opposite until then, and both answer <c>true</c>).</item>
/// <item><c>System.Reflection.Metadata</c> is loaded, and its <em>internal</em>
/// <c>EnumerableExtensions.Select</c> has LINQ's exact signature: inaccessible here, so not
/// a candidate.</item>
/// <item><see cref="Countdown"/> hands out one enumerator the program holds, whose
/// <c>MoveNext</c> writes to it: an evaluation that makes it in the program and then reads
/// <c>Current</c> again on a replay would read what a later call left there.</item>
/// <item><see cref="Rounds"/> counts down the same way, but hands out a fresh
/// <see cref="Ticker"/> per enumeration and counts its enumerations in itself -- a store, so
/// its <c>GetEnumerator</c> is made in the program, as Kestrel's <c>GetEnumeratorFast</c> is
/// (it writes the headers' enumerator cache). On a stale read the frame that took the
/// collection is made whole (2026-11-02); its <c>Enumerations</c> says how many times the
/// program enumerated it.</item>
/// </list>
/// </summary>
public static class Program
{
    public static void Main()
    {
        var ages = new Dictionary<string, int> { ["ann"] = 31, ["bob"] = 42, ["cy"] = 27 };
        var numbers = new List<int> { 4, 8, 15 };
        var metadataType = typeof(MetadataReader).Name;
        var countdown = new Countdown(3);
        var rounds = new Rounds(3);
        var linqAny = numbers.Any();
        var firstAge = ages.Where(kv => kv.Value > 30).Select(kv => kv.Key).First();
        Console.WriteLine($"[extensions] {linqAny} {firstAge} {metadataType} {Untyped.Any(numbers)} {countdown.GetHashCode() != 0} {rounds.Enumerations}"); // BREAK: main
    }
}

/// <summary>A non-generic <c>Any</c> of the program's own, public and in scope.</summary>
public static class Untyped
{
    public static bool Any(this IEnumerable source) => source.GetEnumerator().MoveNext();
}

/// <summary>Counts down from <c>from</c> to 1 -- once: every enumeration is the same
/// <see cref="Ticker"/>, an object the program holds.</summary>
public sealed class Countdown : IEnumerable<int>
{
    private readonly Ticker _ticker;

    public Countdown(int from) => _ticker = new Ticker(from);

    public IEnumerator<int> GetEnumerator() => _ticker;

    IEnumerator IEnumerable.GetEnumerator() => _ticker;
}

/// <summary>Counts down from <c>from</c> to 1, every time: each enumeration is a new
/// <see cref="Ticker"/>, and <see cref="Enumerations"/> counts them -- a store into the
/// collection, so an evaluation makes <c>GetEnumerator</c> in the program.</summary>
public sealed class Rounds : IEnumerable<int>
{
    private readonly int _from;
    private int _enumerations;

    public Rounds(int from) => _from = from;

    public int Enumerations => _enumerations;

    public IEnumerator<int> GetEnumerator()
    {
        _enumerations++;
        return new Ticker(_from);
    }

    IEnumerator IEnumerable.GetEnumerator() => GetEnumerator();
}

/// <summary>An enumerator whose <c>MoveNext</c> stores into itself, and clears
/// <see cref="Current"/> at the end, as <c>Dictionary</c>'s and Kestrel's do.</summary>
public sealed class Ticker : IEnumerator<int>
{
    private int _left;
    private int _current;

    public Ticker(int from) => _left = from;

    public int Current => _current;

    object IEnumerator.Current => _current;

    public bool MoveNext()
    {
        if (_left == 0)
        {
            _current = 0;
            return false;
        }
        _current = _left--;
        return true;
    }

    public void Reset() => throw new NotSupportedException();

    public void Dispose()
    {
    }
}
