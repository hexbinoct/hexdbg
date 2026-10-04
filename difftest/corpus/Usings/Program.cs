using Sys = System;
using M = System.Math;
using static System.Math;
using Usings.Left;
using Usings.Right;

namespace Usings
{
    // A using inside a namespace declaration: an import scope of its own, inner to the file's.
    using Inner = System.Math;

    /// <summary>
    /// How a type name is looked up through the file's `using` directives -- the PDB's
    /// ImportScope table -- which is how C# finds every framework type the program does not
    /// spell out: a type alias (`M.Max`), a namespace alias (`Sys.Math.Max`), an alias in a
    /// namespace declaration's own scope (`Inner.Abs`), `using static` members by simple
    /// name (`PI`, `Max(3, 7)`), and the one C# refuses, a name two imported namespaces both
    /// supply (`Thing`, CS0104). Plus two statics of framework types: `DateTime.MaxValue`,
    /// which the program reads itself before the stop, and `TimeSpan.MaxValue`, which nothing
    /// in it touches.
    /// </summary>
    public static class Program
    {
        public static void Main()
        {
            var radius = 2.0;
            var area = PI * radius * radius;
            var biggest = Max(3, 7);
            var aliased = M.Max(4, 9);
            var touched = DateTime.MaxValue;
            Console.WriteLine($"[usings] area={area} biggest={biggest} aliased={aliased} year={touched.Year}"); // BREAK: usings
        }
    }
}

namespace Usings.Left
{
    public static class Thing
    {
        public const int Value = 1;
    }
}

namespace Usings.Right
{
    public static class Thing
    {
        public const int Value = 2;
    }
}
