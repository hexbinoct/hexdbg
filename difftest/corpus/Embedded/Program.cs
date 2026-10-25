// A program whose source the debugger can read only from its PDB: Embedded.csproj embeds
// every source and maps the build directory to /_/Embedded, which exists nowhere. The
// module list, the loaded sources and the `source` request are what it is for.

namespace Embedded;

static class Program
{
    static int Main()
    {
        var total = Helper.Sum(3);
        Console.WriteLine($"total={total}"); // BREAK: printed
        return 0;
    }
}
