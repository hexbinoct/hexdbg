using System.Collections.Concurrent;
using System.Diagnostics;
using System.Runtime.InteropServices;
using ClrDebug;

namespace Harness;

/// <summary>
/// Spike S0, C# arm. Starts the debuggee, attaches with ICorDebug, breaks at IL offset 0
/// of Debuggee.Program.Probe, and expands the argument's object graph.
///
/// Deliberately out of scope (ROADMAP 10.4): source-line breakpoints, PDB line mapping,
/// DAP, stepping, expression evaluation, and launch-under-debugger. We break by metadata
/// token, and we attach to an already-running process rather than launching it suspended —
/// the dbgshim launch handshake is not on the measured path.
/// </summary>
internal static class Program
{
    private const string TargetModule = "Debuggee.dll";
    private const string TargetType = "Debuggee.Program";
    private const string TargetMethod = "Probe";
    private const int WarmupHits = 5;

    private static readonly ManualResetEventSlim Finished = new(false);
    private static readonly List<(int Hit, double Ms, WalkResult Result)> Samples = [];

    // These MUST stay rooted. They are RCWs over COM objects that own the attach; if they
    // are collected the debugger silently detaches and no events are ever delivered.
    private static CorDebug? _corDebug;
    private static CorDebugProcess? _process;
    private static CorDebugManagedCallback? _callback;

    private static int _maxDepth = 64;
    private static bool _breakpointSet;

    // ICorDebug's stop-go model does not tolerate Continue() being called re-entrantly from
    // inside a managed callback. ClrDebug's e.Continue does exactly that. netcoredbg never
    // continues inline. We queue the controller and continue from a dedicated pump thread.
    private static readonly BlockingCollection<CorDebugController> ContinueQueue = new();

    private static int Main(string[] args)
    {
        var debuggee = args.Length > 0 ? args[0] : DefaultDebuggeePath();
        var depth = args.Length > 1 ? args[1] : "9";
        var iterations = args.Length > 2 ? args[2] : "25";
        var delayMs = args.Length > 3 ? args[3] : "3000";
        if (args.Length > 4) _maxDepth = int.Parse(args[4]);

        if (!File.Exists(debuggee))
        {
            Console.Error.WriteLine($"debuggee not found: {debuggee}");
            return 2;
        }

        var shimPath = ResolveDbgShim();
        if (shimPath is null)
        {
            Console.Error.WriteLine("dbgshim not found. It stopped shipping in the shared runtime after");
            Console.Error.WriteLine(".NET 6; add package Microsoft.Diagnostics.DbgShim.<rid>.");
            return 2;
        }

        Console.WriteLine($"harness   : {RuntimeInformation.FrameworkDescription} on {RuntimeInformation.RuntimeIdentifier}");
        Console.WriteLine($"dbgshim   : {shimPath}");
        Console.WriteLine($"debuggee  : {debuggee} depth={depth} iterations={iterations} delay={delayMs}ms");
        Console.WriteLine($"max depth : {_maxDepth}");
        Console.WriteLine();

        var shim = new DbgShim(NativeLibrary.Load(shimPath));

        var psi = new ProcessStartInfo(debuggee) { UseShellExecute = false };
        psi.ArgumentList.Add(depth);
        psi.ArgumentList.Add(iterations);
        psi.ArgumentList.Add(delayMs);
        using var child = Process.Start(psi)
            ?? throw new InvalidOperationException("failed to start debuggee");
        Console.WriteLine($"started pid {child.Id}");

        var coreclr = WaitForCoreClr(child, TimeSpan.FromSeconds(20));
        if (coreclr is null)
        {
            Console.Error.WriteLine("coreclr never loaded in the debuggee");
            try { child.Kill(); } catch { }
            return 3;
        }
        Console.WriteLine($"coreclr   : {coreclr}");

        var version = shim.CreateVersionStringFromModule(child.Id, coreclr);
        Console.WriteLine($"version   : {version}");

        _corDebug = shim.CreateDebuggingInterfaceFromVersion(version);
        _corDebug.Initialize();

        var pump = new Thread(() =>
        {
            foreach (var controller in ContinueQueue.GetConsumingEnumerable())
            {
                try { controller.Continue(false); }
                catch (Exception ex) { Console.Error.WriteLine($"continue failed: {ex.Message}"); }
            }
        }) { IsBackground = true, Name = "continue-pump" };
        pump.Start();

        _callback = new CorDebugManagedCallback();

        // Single dispatch point: guarantees the work for an event happens before that event
        // is continued, which separate OnAnyEvent/OnXxx subscriptions could not.
        _callback.OnAnyEvent += (_, e) =>
        {
            try
            {
                switch (e)
                {
                    case LoadModuleCorDebugManagedCallbackEventArgs lm: HandleLoadModule(lm); break;
                    case BreakpointCorDebugManagedCallbackEventArgs bp: HandleBreakpoint(bp); break;
                    case ExitProcessCorDebugManagedCallbackEventArgs: Finished.Set(); return;
                }
            }
            catch (Exception ex) { Console.Error.WriteLine($"handler failed: {ex.Message}"); }

            e.Continue = false;
            ContinueQueue.Add(e.Controller);
        };
        _corDebug.SetManagedHandler(_callback);

        _process = _corDebug.DebugActiveProcess(child.Id, win32Attach: false);
        Console.WriteLine($"attached to pid {child.Id}");

        if (!Finished.Wait(TimeSpan.FromMinutes(3)))
        {
            Console.Error.WriteLine("timed out");
            try { child.Kill(); } catch { }
            Report();
            return 3;
        }

        Report();
        return Samples.Count == 0 || Samples.Any(s => s.Result.Failures > 0) ? 1 : 0;
    }

    /// <summary>The runtime has to be up before ICorDebug can attach. Poll the child's
    /// module list rather than guessing a sleep duration.</summary>
    private static string? WaitForCoreClr(Process child, TimeSpan timeout)
    {
        var sw = Stopwatch.StartNew();
        while (sw.Elapsed < timeout)
        {
            if (child.HasExited) return null;
            try
            {
                child.Refresh();
                foreach (ProcessModule m in child.Modules)
                    if (string.Equals(m.ModuleName, "coreclr.dll", StringComparison.OrdinalIgnoreCase))
                        return m.FileName;
            }
            catch
            {
                // Module list is not readable while the process is still initialising.
            }
            Thread.Sleep(25);
        }
        return null;
    }

    private static void HandleLoadModule(LoadModuleCorDebugManagedCallbackEventArgs e)
    {
        if (_breakpointSet) return;

        string? name;
        try { name = e.Module.Name; } catch { return; }
        if (name is null || !name.EndsWith(TargetModule, StringComparison.OrdinalIgnoreCase)) return;

        try
        {
            var import = e.Module.GetMetaDataInterface<MetaDataImport>();
            var typeDef = import.FindTypeDefByName(TargetType, default);
            var method = import.EnumMethodsWithName(typeDef, TargetMethod).FirstOrDefault();

            var function = e.Module.GetFunctionFromToken(method);
            var breakpoint = function.CreateBreakpoint();   // IL offset 0
            breakpoint.Activate(true);

            _breakpointSet = true;
            Console.WriteLine($"breakpoint armed at {TargetType}.{TargetMethod}");
            Console.WriteLine();
            Console.WriteLine("  hit      ms      values   objects    fields  elements   strings  failures");
            Console.WriteLine("  ---  ------  ----------  --------  --------  --------  --------  --------");
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine($"failed to arm breakpoint: {ex.Message}");
            Finished.Set();
        }
    }

    private static void HandleBreakpoint(BreakpointCorDebugManagedCallbackEventArgs e)
    {
        try
        {
            var frame = e.Thread.ActiveFrame;
            var il = frame as CorDebugILFrame ?? new CorDebugILFrame((ICorDebugILFrame)frame.Raw);

            var arguments = il.Arguments;
            if (arguments.Length == 0) { Console.Error.WriteLine("no arguments on frame"); return; }

            var walker = new Walker(_maxDepth);
            var sw = Stopwatch.StartNew();
            var result = walker.Walk(arguments[0]);   // Workspace ws
            sw.Stop();

            var hit = Samples.Count;
            Samples.Add((hit, sw.Elapsed.TotalMilliseconds, result));

            var tag = hit < WarmupHits ? "w" : " ";
            Console.WriteLine($"  {hit,3}{tag} {sw.Elapsed.TotalMilliseconds,6:F1}  {result.Values,10:N0}  " +
                              $"{result.Objects,8:N0}  {result.Fields,8:N0}  {result.Elements,8:N0}  " +
                              $"{result.Strings,8:N0}  {result.Failures,8:N0}");
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine($"walk failed: {ex.Message}");
        }
    }

    private static void Report()
    {
        Console.WriteLine();
        if (Samples.Count == 0) { Console.Error.WriteLine("no samples collected"); return; }

        var measured = Samples.Skip(WarmupHits).Select(s => s.Ms).OrderBy(x => x).ToArray();
        if (measured.Length == 0) measured = Samples.Select(s => s.Ms).OrderBy(x => x).ToArray();

        var median = measured[measured.Length / 2];
        var p95 = measured[Math.Min(measured.Length - 1, (int)(measured.Length * 0.95))];
        var checksums = Samples.Select(s => s.Result.Checksum).Distinct().ToArray();
        var peakRss = Process.GetCurrentProcess().PeakWorkingSet64;

        Console.WriteLine("============================== S0 / C# arm ==============================");
        Console.WriteLine($"samples        : {measured.Length} measured ({WarmupHits} warmup discarded)");
        Console.WriteLine($"median         : {median:F1} ms");
        Console.WriteLine($"p95            : {p95:F1} ms");
        Console.WriteLine($"min / max      : {measured[0]:F1} / {measured[^1]:F1} ms");
        Console.WriteLine($"peak RSS       : {peakRss / 1024.0 / 1024.0:F1} MB");
        Console.WriteLine($"graph          : {Samples[0].Result}");
        Console.WriteLine($"checksum stable: {(checksums.Length == 1 ? "yes" : $"NO — {checksums.Length} distinct values")}");
        if (Samples.Any(s => s.Result.Failures > 0))
            Console.WriteLine("WARNING        : field reads failed — measurement invalid (ROADMAP 10.6.3)");
        Console.WriteLine("========================================================================");
    }

    private static string DefaultDebuggeePath()
    {
        var root = Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", "..", ".."));
        return Path.Combine(root, "src", "Debuggee", "bin", "Debug", "net10.0", "Debuggee.exe");
    }

    private static string? ResolveDbgShim()
    {
        var rid = RuntimeInformation.RuntimeIdentifier;
        var name = OperatingSystem.IsWindows() ? "dbgshim.dll"
                 : OperatingSystem.IsMacOS() ? "libdbgshim.dylib"
                 : "libdbgshim.so";

        foreach (var c in new[]
        {
            Path.Combine(AppContext.BaseDirectory, name),
            Path.Combine(AppContext.BaseDirectory, "runtimes", rid, "native", name),
        })
            if (File.Exists(c)) return c;

        var cache = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                                 ".nuget", "packages", $"microsoft.diagnostics.dbgshim.{rid}");
        return Directory.Exists(cache)
            ? Directory.EnumerateFiles(cache, name, SearchOption.AllDirectories).FirstOrDefault()
            : null;
    }
}
