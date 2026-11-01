// Members inherited from a base class in ANOTHER assembly, read inside the derived class and
// through an instance of it. Found 2026-11-01 on Jellyfin: every property of ASP.NET's
// ControllerBase (Request, HttpContext, ModelState, ...) was refused inside a controller,
// because the property search walked `extends` only while it named a TypeDef of the same
// module. Here the bases are CoreLib's: InvalidOperationException (a TypeRef, through
// System.Runtime) and List<string> (a generic base, a TypeSpec). Used by the engine's live
// tests only (crates/engine/tests/inherited_members.rs), not by a difftest scenario.

namespace BaseTypes;

public sealed class Failure : InvalidOperationException
{
    public Failure(string message) : base(message) { }

    public int Code => 7;

    public static int Seven => 3 + 4;

    public string Probe()
    {
        var local = 1;
        return Message + local; // BREAK: inside_exception
    }
}

public sealed class Names : List<string>
{
    public string Probe()
    {
        var local = 2;
        return Count.ToString() + local; // BREAK: inside_list
    }
}

public static class Program
{
    public static void Main()
    {
        var failure = new Failure("no route");
        var names = new Names { "a", "b", "c" };
        Console.WriteLine(failure.Probe());
        Console.WriteLine(names.Probe());
        Console.WriteLine(failure.Message.Length + names.Count); // BREAK: main
    }
}
