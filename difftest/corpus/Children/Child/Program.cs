namespace Child;

/// <summary>
/// The program <c>Parent</c> starts: a second .NET process, debugged in a session of its own
/// when the parent's launch asks for <c>autoAttachChildProcesses</c> (engine/tests/children.rs,
/// vscode-smoke). Its first statement is where a child caught at its runtime's startup can
/// still be stopped: nothing before it has run.
/// </summary>
public static class Program
{
    public static int Main(string[] args)
    {
        var who = args.Length > 0 ? args[0] : "alone"; // BREAK: child_first
        Console.WriteLine($"[child] started by {who}");
        var answer = who.Length + 1;
        return answer; // BREAK: child_last
    }
}
