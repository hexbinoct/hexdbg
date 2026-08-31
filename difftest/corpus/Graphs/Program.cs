namespace Graphs;

/// <summary>
/// ROADMAP 6.2: deep and cyclic object graphs, and exceptions in flight.
///
/// The cycle is the point. A debugger that expands a self-referencing graph without a
/// depth or visited guard hangs or explodes, and the harness itself has to be
/// depth-limited for the same reason — <c>variables_depth</c> in the scenario is what
/// stops the capture, not anything the debugger does.
///
/// The exception breakpoint sits inside a catch block, so the caught exception is a live
/// local. Exception rendering is its own gap (ROADMAP 4C mentions <c>$exception</c>).
/// </summary>
public sealed class Node
{
    public int Id;
    public string Name = "";
    public Node? Next;
    public Node? Self;
    public List<Node> Peers = new();
}

public static class Program
{
    public static void Main()
    {
        var head = Build(1, 12)!;

        var cyclic = new Node { Id = 100, Name = "cyclic" };
        cyclic.Self = cyclic;
        cyclic.Next = new Node { Id = 101, Name = "second" };
        cyclic.Next.Next = cyclic;
        cyclic.Peers.Add(cyclic);
        cyclic.Peers.Add(cyclic.Next);

        try
        {
            Boom(head.Id);
        }
        catch (InvalidOperationException error)
        {
            var depth = Depth(head);
            Console.WriteLine($"[graphs] depth={depth} cyclic={cyclic.Id} caught={error.Message}"); // BREAK: caught
        }
    }

    private static Node? Build(int id, int remaining) =>
        remaining <= 0
            ? null
            : new Node { Id = id, Name = $"n{id}", Next = Build(id + 1, remaining - 1) };

    private static int Depth(Node? node) => node is null ? 0 : 1 + Depth(node.Next);

    private static void Boom(int id) =>
        throw new InvalidOperationException($"boom from node {id}");
}
