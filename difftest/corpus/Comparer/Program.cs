using System;
using System.Collections.Generic;

namespace Comparer;

/// <summary>
/// One question, asked twice: does a <c>Dictionary&lt;int, string&gt;</c> indexer answer once
/// the program itself has touched <c>EqualityComparer&lt;int&gt;.Default</c>?
///
/// <c>nc-evalarraysindexers</c> asks <c>dictis[...]</c> after nothing but <c>Add</c> has run,
/// and three platforms answer three ways (NEXT.md item 16): Windows evaluates the indexer;
/// the Mac refuses at the comparer's static (a bare <c>E_FAIL</c>, or
/// <c>CORDBG_E_STATIC_VAR_NOT_AVAILABLE</c> with every method JIT-compiled); Linux refuses with
/// <c>CORDBG_E_CLASS_NOT_LOADED</c>. 16b showed the precompiled CoreLib image is not why
/// Windows differs. Whatever the cause, the evaluator can only read a static the runtime has
/// allocated and initialised, so this program makes the comparer live by its own hand
/// between two stops: <c>before</c> is the ported test's state, <c>after</c> is the same
/// dictionary once the program has read <c>Default</c>. If both Unix boxes answer at
/// <c>after</c>, a Unix user gets the indexer in any program that has used the comparer itself.
///
/// Built with <c>Add</c>, as the ported test does, not an initializer, so the dictionary's
/// own insert path is the only one that has run at <c>before</c>, and nothing in <c>Main</c>
/// names the comparer type.
/// </summary>
public static class Program
{
    public static void Main()
    {
        var dict = new Dictionary<int, string>();
        dict.Add(0, "zero");
        dict.Add(1, "one");
        dict.Add(2, "two");
        dict.Add(3, "three");
        dict.Add(4, "four");

        var count = dict.Count; // BREAK: before
        var same = TouchComparer(count);
        Console.WriteLine($"[comparer] count={count} same={same} two={dict[2]}"); // BREAK: after
    }

    // Out of line on purpose. With `EqualityComparer<int>.Default` written in `Main`, the
    // JIT loads the type when it compiles `Main`, before the first statement runs, and
    // `before` reads a loaded-but-uninitialised static (CORDBG_E_STATIC_VAR_NOT_AVAILABLE
    // on the Mac) rather than the ported test's never-loaded one. Measured 2026-10-04.
    private static bool TouchComparer(int count) => EqualityComparer<int>.Default.Equals(count, 5);
}
