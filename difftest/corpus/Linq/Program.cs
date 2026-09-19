namespace Linq;

/// <summary>
/// M5's LINQ half. Two things about this program are the whole reason it exists.
///
/// <para><b>It uses LINQ, and that is not decoration.</b> Measured 2026-09-19: in a program
/// that never calls a LINQ operator, <c>System.Linq.dll</c> is never loaded, so no arm can
/// resolve <c>Where</c> at all — sharpdbg's Roslyn says "are you missing an assembly
/// reference?" and hexdbg's extension-method scan, which walks every loaded module, has
/// nothing to find. A debugger cannot make an assembly load without running code. So the
/// only way to ask a LINQ question of a debugger is to ask it of a program that already
/// answers one.</para>
///
/// <para><b>Every answer is also a local, and that is this file's real contribution.</b>
/// Neither oracle can be trusted here — netcoredbg cannot parse a lambda and sharpdbg
/// evaluates one by loading a compiled assembly into the debuggee — so the suite would be
/// diffing two debuggers with no third opinion. Computing each answer in the program turns
/// the expected value into ordinary data that all four arms read identically at the stop.
/// <c>evaluate("nums.Count(n =&gt; n &gt; 3)")</c> is then checked against a number the
/// <em>program</em> produced, which is a better oracle than any debugger in the suite.</para>
/// </summary>
public static class Program
{
    public static void Main()
    {
        var nums = new List<int> { 5, 3, 9, 1, 7 };
        var words = new[] { "delta", "al", "charlie", "bo" };

        // Eager operators: they enumerate the source and allocate nothing, which is why the
        // design reaches them first. Each one is the expected value for the expression that
        // spells it, and the name says which.
        var anyOver8 = nums.Any(n => n > 8);
        var allOver0 = nums.All(n => n > 0);
        var countOver3 = nums.Count(n => n > 3);
        var firstOver4 = nums.First(n => n > 4);
        var lastOver4 = nums.Last(n => n > 4);
        var sumAll = nums.Sum();
        var maxAll = nums.Max();
        var minAll = nums.Min();
        var contains9 = nums.Contains(9);
        var elementAt2 = nums.ElementAt(2);
        var countNoPredicate = nums.Count();
        var longestWord = words.Max(w => w.Length);
        var shortWords = words.Count(w => w.Length < 3);

        // Lazy operators: each allocates an iterator, and a terminal operator allocates or
        // enumerates one. They are here to be refused with a sentence that names the
        // allocation, until the evaluator-owned heap question is answered.
        var whereCount = nums.Where(n => n > 3).Count();
        var selectSum = nums.Select(n => n * 2).Sum();
        var orderedFirst = nums.OrderBy(n => n).First();
        var takenSum = nums.Take(2).Sum();

        Console.WriteLine($"[linq] any={anyOver8} all={allOver0} count={countOver3} " +
                          $"first={firstOver4} last={lastOver4} sum={sumAll} max={maxAll} " +
                          $"min={minAll} has9={contains9} at2={elementAt2} n={countNoPredicate} " +
                          $"longest={longestWord} short={shortWords} " +
                          $"where={whereCount} select={selectSum} ordered={orderedFirst} " +
                          $"take={takenSum}"); // BREAK: linq
    }
}
