// A program whose source the debugger can read only through its PDB's SourceLink map:
// SourceLinked.csproj maps the build directory to /_/SourceLinked, which exists nowhere,
// and links /_/SourceLinked/* to a loopback server the engine's test runs.

namespace SourceLinked;

static class Program
{
    static int Main()
    {
        var total = Unpublished.Twice(Helper.Sum(4)) / 2;
        Console.WriteLine($"total={total}"); // BREAK: printed
        return 0;
    }
}
