namespace Terminal;

/// <summary>
/// A program that reads its console: what <c>console: "integratedTerminal"</c> is for
/// (DAP <c>runInTerminal</c>; vscode-smoke session 9 and engine/tests/terminal.rs). Under the
/// default internal console its stdin is a pipe nobody writes to and the read answers null.
/// </summary>
public static class Program
{
    public static int Main()
    {
        Console.WriteLine("[terminal] name?");
        var line = Console.ReadLine();
        var name = line ?? "(end of input)";
        Console.WriteLine($"[terminal] hello {name}"); // BREAK: read
        return name.Length;
    }
}
