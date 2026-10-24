using System.Diagnostics;

namespace Parent;

/// <summary>
/// A program that starts another .NET program (<c>Child</c>, built beside it) and waits for
/// it: what <c>autoAttachChildProcesses</c> is for (engine/tests/children.rs, vscode-smoke).
/// The child runs as <c>dotnet Child.dll</c>, the shape <c>dotnet run</c> and test hosts use.
/// <c>Parent other.dll args...</c> starts another program with those arguments instead.
/// </summary>
public static class Program
{
    public static int Main(string[] args)
    {
        var child = args.Length > 0 ? args[0] : Path.Combine(AppContext.BaseDirectory, "Child.dll");
        var start = new ProcessStartInfo(Host()) { UseShellExecute = false };
        start.ArgumentList.Add(child);
        foreach (var arg in args.Length > 1 ? args[1..] : ["parent"])
        {
            start.ArgumentList.Add(arg);
        }
        Console.WriteLine($"[parent] starting {Path.GetFileName(child)}");
        using var process = Process.Start(start)!;
        process.WaitForExit();
        var code = process.ExitCode;
        Console.WriteLine($"[parent] child exited with {code}"); // BREAK: parent_waited
        return code;
    }

    /// <summary>The <c>dotnet</c> this program runs under, or the one on PATH under an apphost.</summary>
    static string Host()
    {
        var self = Environment.ProcessPath;
        return self is not null && Path.GetFileNameWithoutExtension(self) == "dotnet" ? self : "dotnet";
    }
}
