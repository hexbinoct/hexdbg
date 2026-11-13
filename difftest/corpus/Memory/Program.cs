namespace Memory;

/// <summary>
/// A value's bytes (DAP <c>readMemory</c> / <c>writeMemory</c> and the <c>memoryReference</c>
/// a variable carries; ICorDebug <c>ReadMemory</c> / <c>WriteMemory</c>). Neither oracle
/// implements them (netcoredbg and sharpdbg advertise neither capability, measured
/// 2026-10-24), so no scenario diffs this program: <c>hexdbg/crates/engine/tests/memory.rs</c>
/// and the VS Code smoke test drive it, and the line it prints is the program's own account
/// of what was written.
///
/// One local per kind of memory reference: an array's elements (<c>numbers</c>, an empty one,
/// one of references, one of structs), a string's characters, an object's start, a box, a
/// struct's home with and without a reference in it, a primitive's and an enum's home, a
/// pointer's pointee, null; <c>by_ref</c> is a <c>ref</c> parameter, whose reference is the
/// home of the local it refers to.
///
/// Run straight through it prints
/// <c>[memory] numbers=1,2,3 count=16909060 point=1,2 holder=7 shade=258 text=hi points=5 tagged=4 boxed=42 none=0 words=2 pointed=True</c>.
/// </summary>
public struct Point
{
    public int X;
    public int Y;
}

public struct Tagged
{
    public int Id;
    public string Tag;
}

public enum Shade : short
{
    Light = 1,
    Dark = 0x0102,
}

public sealed class Holder
{
    public int Count = 7;
    public long Wide = 0x1122334455667788;
    public string Label = "holder";
}

public static class Program
{
    private static int Twice(int x) => x * 2;

    public static unsafe int Main()
    {
        int[] numbers = { 1, 2, 3 };
        string text = "hi";
        int[] none = new int[0];
        string[] words = { "a", "b" };
        Point[] points = { new Point { X = 5, Y = 6 } };
        var point = new Point { X = 1, Y = 2 };
        var tagged = new Tagged { Id = 4, Tag = "t" };
        var holder = new Holder();
        int count = 0x01020304;
        Shade shade = Shade.Dark;
        object boxed = 42;
        string? nothing = null;
        int* pointer = &count;
        delegate*<int, int> entry = &Twice;
        Bump(ref count);
        Console.WriteLine(
            $"[memory] numbers={string.Join(",", numbers)} count={count} point={point.X},{point.Y} holder={holder.Count} shade={(short)shade} text={text} points={points[0].X} tagged={tagged.Id} boxed={boxed} none={none.Length} words={words.Length} pointed={pointer == &count} twice={entry(21)}{nothing}");  // BREAK: look
        return 0;
    }

    private static void Bump(ref int value)
    {
        value += 0;                                          // BREAK: by_ref
    }
}
