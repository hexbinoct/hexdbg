using System.Runtime.CompilerServices;

namespace Debuggee;

/// <summary>One node of the test graph. Deliberately mixes reference fields,
/// primitives, arrays and strings — the shapes a watch window actually walks.</summary>
public sealed class Node
{
    public int Id;
    public string Name = "";
    public double Score;
    public bool Active;
    public int[] Data = [];
    public string[] Tags = [];
    public Node? Left;
    public Node? Right;
}

public sealed class Workspace
{
    public string Title = "";
    public int Version;
    public Node? Root;
}

public static class Program
{
    /// <summary>Complete binary tree: 2^Depth - 1 Node objects. 9 => 511.</summary>
    public const int DefaultDepth = 9;

    /// <summary>Breakpoint hits. The harness measures each one; the first few are warmup.</summary>
    public const int DefaultIterations = 25;

    public static int Main(string[] args)
    {
        var depth = args.Length > 0 ? int.Parse(args[0]) : DefaultDepth;
        var iterations = args.Length > 1 ? int.Parse(args[1]) : DefaultIterations;

        var ws = new Workspace
        {
            Title = "spike-s0",
            Version = 1,
            Root = Build(1, depth),
        };

        var nodes = (1 << depth) - 1;
        Console.WriteLine($"[debuggee] pid={Environment.ProcessId} depth={depth} nodes={nodes} iterations={iterations}");
        Console.Out.Flush();

        // Give the harness time to attach. The spike measures graph expansion, not the
        // launch-under-debugger handshake (ROADMAP 10.4), so attach-to-running is fine.
        var delayMs = args.Length > 2 ? int.Parse(args[2]) : 3000;
        Thread.Sleep(delayMs);

        for (var i = 0; i < iterations; i++)
            Probe(ws, i);

        Console.WriteLine("[debuggee] done");
        return 0;
    }

    /// <summary>Breakpoint target. The harness breaks at IL offset 0 and walks <paramref name="ws"/>.
    /// NoInlining so the frame always exists; the body only has to keep the argument live.</summary>
    [MethodImpl(MethodImplOptions.NoInlining)]
    public static void Probe(Workspace ws, int iteration)
    {
        GC.KeepAlive(ws);
        GC.KeepAlive(iteration);
    }

    private static Node? Build(int id, int depth)
    {
        if (depth <= 0) return null;
        return new Node
        {
            Id = id,
            Name = $"node-{id}",
            Score = id * 1.5,
            Active = (id & 1) == 0,
            Data = [id, id * 2, id * 3, id * 4],
            Tags = [$"t{id}a", $"t{id}b", $"t{id}c"],
            Left = Build(id * 2, depth - 1),
            Right = Build(id * 2 + 1, depth - 1),
        };
    }
}
