using System.Collections.Generic;

namespace ExtensionScopes.Inner;

/// <summary>A file that does not import <c>System.Linq</c>.</summary>
public static class NoLinq
{
    public static int Probe(List<int> numbers)
    {
        var sum = numbers.Sum();
        var twice = numbers.Count.Twice();
        return sum + twice; // BREAK: inner
    }
}
