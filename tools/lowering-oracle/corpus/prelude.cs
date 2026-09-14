// The context every corpus snippet is spliced into, at the /*SNIPPET*/ marker below.
//
// This file is DATA, not part of the tool's build (see LoweringOracle.csproj): Roslyn reads
// it at run time, splices one line of corpus in, and compiles the result in memory. Nothing
// here ever runs.
//
// WHAT BELONGS HERE. Every name a corpus line wants to use. `dict["c"]` is a whole corpus
// entry, so `dict` is declared here; `span[i]` needs `span` and `i`. Keep the declarations
// close to what the difftest corpus actually contains -- the point of the tool is to predict
// what the debuggee's IL looks like, and a shape no debuggee has is a shape no binder needs.
//
// TWO RULES, both learned the hard way by the first run of the tool.
//
//   * Keep `Run` a plain, synchronous, non-generic method. Lowering happens per method:
//     make `Run` async and EVERY entry comes back as a state machine, answering a question
//     about `Run` rather than about the snippet.
//   * Every local declared here is in scope for every snippet, so an unused one costs
//     nothing but a warning, and the tool reports errors only. Add freely.

using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;

public struct Point
{
    public int X;
    public int Y;
    public override string ToString() => $"({X},{Y})";
}

public class Person
{
    public int Id;
    public string First = "Ada";
    public string Last = "Lovelace";
    public string Name = "";
    public string Full => $"{First} {Last}";
    public Person Manager;
}

// A user-declared indexer, so an indexer question can be asked about a type the corpus owns
// as well as about Dictionary and List. Two of them, to ask what overload resolution does.
public class Bag
{
    private readonly int[] items = new int[8];
    public int this[int i] { get => items[i]; set => items[i] = value; }
    public int this[string key] => key.Length;
    public int Count => items.Length;
    public static Bag operator +(Bag a, int b) => a;
}

public static class Ext
{
    public static int WordCount(this string s, int min) => s.Length + min;
}

public class Probe
{
    public static void Run()
    {
        int i = 1;
        int j = 2;
        int[] arr = new int[4];
        int[][] jagged = new int[2][];
        int[,] grid = new int[2, 3];
        string s = "hello world";
        object o = 1;
        decimal d = 1.0M;
        double f = 1.5;
        int? n = null;
        bool b = true;

        Dictionary<string, int> dict = new Dictionary<string, int>();
        List<int> list = new List<int>();
        List<Person> people = new List<Person>();
        IEnumerable<Person> query = people;
        Span<int> span = arr.AsSpan();

        Person p = new Person();
        Person maybe = null;
        Point pt = default;
        Bag bag = new Bag();

        /*SNIPPET*/
    }
}
