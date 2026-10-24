// The second document: a frame in it sits under one in Program.cs.

namespace SourceLinked;

static class Helper
{
    public static int Sum(int n)
    {
        var sum = 0;
        for (var i = 1; i <= n; i++)
            sum += i;
        return sum; // BREAK: summed
    }
}
