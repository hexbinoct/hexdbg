using System.Collections;
using System.Reflection.Metadata;
using System.Runtime.Intrinsics;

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
/// <item><see cref="Ledger"/> answers structs from behind a <c>lock</c>, which the interpreter
/// does not take, so each getter is made whole in the program and its answer is a struct: a
/// <c>KeyValuePair&lt;string, int&gt;</c>, a struct of the program's own with a string and a
/// nested struct in it, an <c>int?</c> with a value and one without; and a <c>ReadOnlySpan&lt;int&gt;</c> (a ref struct) and a
/// <c>Vector128&lt;int&gt;</c> (a hardware vector), which stay refused (2026-11-02).</item>
/// <item><see cref="Tally"/> is <see cref="Rounds"/> over <c>KeyValuePair&lt;string, int&gt;</c>:
/// <c>tally.Last().Key</c> makes <c>Enumerable.Last</c> whole, which returns a struct -- the shape
/// of Kestrel's <c>Request.Headers.Last().Key</c> (2026-11-02).</item>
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
        var ledger = new Ledger();
        var tally = new Tally("ann", "bob", "cy");
        var linqAny = numbers.Any();
        var firstAge = ages.Where(kv => kv.Value > 30).Select(kv => kv.Key).First();
        // One local of each primitive type, for `tools/compiler_sweep.py --set locals`: the
        // compiler's rules for operands that are not constants (no constant conversion; the
        // runtime's unchecked arithmetic, its DivideByZeroException).
        sbyte vsb = -3; byte vb = 200; short vs = -300; ushort vus = 60000; int vi = -7; uint vu = 7;
        long vl = -9; ulong vul = 9; char vc = 'c'; float vf = 1.5f; double vd = 2.25; decimal vm = 3.5m;
        bool vt = true; int vz = 0; int vmax = int.MaxValue; int? vni = null; int? vsi = 7; double? vnd = null;
        GC.KeepAlive(new object[] { vsb, vb, vs, vus, vi, vu, vl, vul, vc, vf, vd, vm, vt, vz, vmax, vni, vsi, vnd });
        // Collections the program holds, for `--set params` (Params.cs): a `params` method
        // handed one of these is called in its normal form.
        int[] pints = [4, 5, 6]; string[] pwords = ["a", "b", "c"]; object?[] pobjects = [1, "two", null];
        int[]? pnone = null; var basket = new Basket(10); object pboxed = pwords;
        // Boxes whose values are zero: a box is never null, whatever it holds.
        object?[] pzeros = [0, false, 0.0, null, 'z'];
        GC.KeepAlive(new object?[] { pints, pwords, pobjects, pnone, basket, pboxed, pzeros });
        Console.WriteLine($"[extensions] {linqAny} {firstAge} {metadataType} {Untyped.Any(numbers)} {countdown.GetHashCode() != 0} {rounds.Enumerations} {ledger.Reads} {tally.Enumerations}"); // BREAK: main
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

/// <summary>Answers from behind a <c>lock</c> (<c>Monitor</c>, which an evaluation does not
/// take on its own), so every getter is made whole in the program; each answer is a struct.
/// <see cref="Reads"/> counts the getters run.</summary>
public sealed class Ledger
{
    private readonly object _gate = new();
    private readonly int[] _scores = { 31, 42, 27 };
    private int _reads;

    public int Reads => _reads;

    /// <summary>An <c>int?</c> with no lock: interpreted, not made -- beside
    /// <see cref="Found"/> and <see cref="Missing"/>, which are made, for <c>??</c>.</summary>
    public int? Peek(int i) => i < _scores.Length ? _scores[i] : null;

    public KeyValuePair<string, int> Best()
    {
        lock (_gate)
        {
            _reads++;
            return new KeyValuePair<string, int>("bob", _scores[1]);
        }
    }

    public Mark Top
    {
        get
        {
            lock (_gate)
            {
                _reads++;
                return new Mark("bob", _scores[1], new Spot(3, 4));
            }
        }
    }

    public ReadOnlySpan<int> Window()
    {
        lock (_gate)
        {
            _reads++;
            return _scores;
        }
    }

    public int? Found()
    {
        lock (_gate)
        {
            _reads++;
            return _scores[2];
        }
    }

    public int? Missing()
    {
        lock (_gate)
        {
            _reads++;
            return null;
        }
    }

    public Vector128<int> Lanes()
    {
        lock (_gate)
        {
            _reads++;
            return Vector128.Create(_scores[0], _scores[1], _scores[2], 0);
        }
    }
}

/// <summary>A struct of the program's own: a reference, a number and a nested struct.</summary>
public readonly struct Mark
{
    public Mark(string label, int score, Spot at)
    {
        Label = label;
        Score = score;
        At = at;
    }

    public string Label { get; }

    public int Score { get; }

    public Spot At { get; }
}

public readonly struct Spot
{
    public Spot(int x, int y)
    {
        X = x;
        Y = y;
    }

    public int X { get; }

    public int Y { get; }
}

/// <summary><see cref="Rounds"/> over pairs: a fresh <see cref="Cursor"/> per enumeration from a
/// <c>GetEnumerator</c> that counts them (a store), so <c>Enumerable.Last</c> over it is made
/// whole, and returns a <c>KeyValuePair&lt;string, int&gt;</c>.</summary>
public sealed class Tally : IEnumerable<KeyValuePair<string, int>>
{
    private readonly string[] _names;
    private int _enumerations;

    public Tally(params string[] names) => _names = names;

    public int Enumerations => _enumerations;

    public IEnumerator<KeyValuePair<string, int>> GetEnumerator()
    {
        _enumerations++;
        return new Cursor(_names);
    }

    IEnumerator IEnumerable.GetEnumerator() => GetEnumerator();
}

/// <summary>An enumerator whose <c>MoveNext</c> stores into itself, as <see cref="Ticker"/>'s
/// does: the pair is a name and its position, counted from 1.</summary>
public sealed class Cursor : IEnumerator<KeyValuePair<string, int>>
{
    private readonly string[] _names;
    private int _at;
    private KeyValuePair<string, int> _current;

    public Cursor(string[] names) => _names = names;

    public KeyValuePair<string, int> Current => _current;

    object IEnumerator.Current => _current;

    public bool MoveNext()
    {
        if (_at == _names.Length)
        {
            _current = default;
            return false;
        }
        _current = new KeyValuePair<string, int>(_names[_at], _at + 1);
        _at++;
        return true;
    }

    public void Reset() => throw new NotSupportedException();

    public void Dispose()
    {
    }
}
