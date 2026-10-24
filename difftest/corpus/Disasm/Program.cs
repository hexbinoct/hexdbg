using System.Runtime.CompilerServices;

namespace Disasm;

/// <summary>
/// The JIT's native code, as DAP's <c>disassemble</c>, instruction stepping and instruction
/// breakpoints see it (ROADMAP 4A, 4E). Neither oracle implements any of them, so no
/// scenario diffs this program: the engine tests (<c>hexdbg/crates/engine/tests/disasm.rs</c>)
/// and the VS Code smoke test drive it.
///
/// <c>Add</c> is called once before the loop so that it is jitted by the time the loop's
/// call is disassembled: a call to a method not yet compiled lands in the runtime's
/// prestub, and nothing names that. Run straight through it prints <c>total=9</c>.
/// </summary>
public static class Program
{
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static int Add(int a, int b)
    {
        return a + b;  // BREAK: add
    }

    public static int Main()
    {
        int total = Add(1, 2);
        for (int i = 0; i < 4; i++)
        {
            total = Add(total, i);  // BREAK: call
        }
        Console.WriteLine($"[disasm] total={total}");  // BREAK: done
        return 0;
    }
}
