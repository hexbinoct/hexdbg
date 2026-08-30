using System.Diagnostics;
using System.Runtime.InteropServices;
using ClrDebug;

namespace Harness;

/// <summary>
/// Spike S0, C# arm. Launches the debuggee suspended, attaches via dbgshim, breaks at
/// IL offset 0 of Debuggee.Program.Probe, and expands the argument's object graph.
///
/// Deliberately out of scope (ROADMAP 10.4): source-line breakpoints, PDB line mapping,
/// DAP, stepping, expression evaluation. We break by metadata token instead.
/// </summary>
internal static class Program
{
    private const string TargetModule = "Debuggee.dll";
    private const string TargetType = "Debuggee.Program";
    private const string TargetMethod = "Probe";
    private const int WarmupHits = 5;

    private static readonly ManualResetEventSlim Finished = new(false);
    private static readonly List<(int Hit, double Ms, WalkResult Result)> Samples = [];

    // The runtime holds this delegate across a native boundary; it must not be collected.
    private static RuntimeStartupCallback? _startupCallback;
    private static CorDebugManagedCallback? _callback;

    // These MUST stay rooted. They are RCWs over COM objects that own the attach; if they
    // are collected the debugger silently detaches and either no events arrive at all or
    // the debuggee dies during startup. Cost us four runs to find.
    private static CorDebug? _corDebug;
    private static CorDebugProcess? _process;
    private static int _maxDepth = 64;
    private static int _pid;
    private static bool _breakpointSet;

    private static int Main(string[] args)
    {
        var debuggee = args.Length > 0 ? args[0] : DefaultDebuggeePath();
        var depth = args.Length > 1 ? args[1] : "9";
        var iterations = args.Length > 2 ? args[2] : "25";
        if (args.Length > 3) _maxDepth = int.Parse(args[3]);

        if (!File.Exists(debuggee))
        {
            Console.Error.WriteLine($"debuggee not found: {debuggee}");
            Console.Error.WriteLine("build it first:  dotnet build src/Debuggee");
            return 2;
        }

        var shimPath = ResolveDbgShim();
        if (shimPath is null)
        {
            Console.Error.WriteLine("dbgshim not found. It stopped shipping in the shared runtime after .NET 6;");
            Console.Error.WriteLine("add package Microsoft.Diagnostics.DbgShim.win-x64.");
            return 2;
        }

        Console.WriteLine($"harness   : {RuntimeInformation.FrameworkDescription} on {RuntimeInformation.RuntimeIdentifier}");
        Console.WriteLine($"dbgshim   : {shimPath}");
        Console.WriteLine($"debuggee  : {debuggee} {depth} {iterations}");
        Console.WriteLine($"max depth : {_maxDepth}");
        Console.WriteLine();

        var shim = new DbgShim(NativeLibrary.Load(shimPath));

        var commandLine = $"\"{debuggee}\" {depth} {iterations}";
        var launch = shim.CreateProcessForLaunch(commandLine, bSuspendProcess: true,
            lpEnvironment: IntPtr.Zero, lpCurrentDirectory: Path.GetDirectoryName(debuggee));
        Console.WriteLine($"launched pid {launch.ProcessId} (suspended)");

        _pid = launch.ProcessId;
        _startupCallback = OnRuntimeStarted;
        var token = Extensions.RegisterForRuntimeStartup(shim, launch.ProcessId, _startupCallback, IntPtr.Zero);

        shim.ResumeProcess(launch.ResumeHandle);
        shim.CloseResumeHandle(launch.ResumeHandle);

        if (!Finished.Wait(TimeSpan.FromMinutes(3)))
        {
            Console.Error.WriteLine("timed out waiting for the debuggee to finish");
            return 3;
        }

        shim.UnregisterForRuntimeStartup(token);
        Report();
        return Samples.Any(s => s.Result.Failures > 0) ? 1 : 0;
    }

    private static void OnRuntimeStarted(CorDebug corDebug, IntPtr parameter, HRESULT hr)
    {
        if (hr != HRESULT.S_OK)
        {
            Console.Error.WriteLine($"runtime startup callback failed: {hr}");
            Finished.Set();
            return;
        }

        _corDebug = corDebug;
        // NOTE: no Initialize() here. The ICorDebug from RegisterForRuntimeStartup is already
        // initialized; calling Initialize() again tears the target down during attach.

        _callback = new CorDebugManagedCallback();

        // ClrDebug applies Continue after the handlers return, and it defaults to false.
        // Without this the debuggee freezes on the very first event (CreateProcess),
        // before any module ever loads.
        _callback.OnAnyEvent += (_, e) => { Console.WriteLine($"  [event] {e.Kind}"); e.Continue = true; };

        _callback.OnLoadModule += HandleLoadModule;
        _callback.OnBreakpoint += HandleBreakpoint;
        _callback.OnExitProcess += (_, _) => Finished.Set();

        corDebug.SetManagedHandler(_callback);

        // RegisterForRuntimeStartup hands back an ICorDebug bound to the runtime, but the
        // debugger is not actually attached until DebugActiveProcess. Without this no
        // managed callbacks are ever delivered and the debuggee just runs to completion.
        _process = corDebug.DebugActiveProcess(_pid, win32Attach: false);
        Console.WriteLine($"attached to pid {_pid}, waiting for module load");
    }

    private static void HandleLoadModule(object? sender, LoadModuleCorDebugManagedCallbackEventArgs e)
    {
        if (_breakpointSet) return;

        string? name;
        try { name = e.Module.Name; }
        catch (Exception ex) { Console.WriteLine($"  module: <Name threw: {ex.GetType().Name}: {ex.Message}>"); return; }
        Console.WriteLine($"  module: {name}");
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
            Console.WriteLine($"breakpoint armed at {TargetType}.{TargetMethod} (token 0x{method.Value:X8})");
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

    private static void HandleBreakpoint(object? sender, BreakpointCorDebugManagedCallbackEventArgs e)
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
            Console.Error.WriteLine($"walk failed: {ex}");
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
            Console.WriteLine("WARNING        : field reads failed — this measurement is not valid (ROADMAP 10.6.3)");
        Console.WriteLine("========================================================================");
    }

    private static string DefaultDebuggeePath()
    {
        var root = Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", ".."));
        return Path.Combine(root, "src", "Debuggee", "bin", "Debug", "net10.0", "Debuggee.exe");
    }

    private static string? ResolveDbgShim()
    {
        var rid = RuntimeInformation.RuntimeIdentifier;
        var name = OperatingSystem.IsWindows() ? "dbgshim.dll"
                 : OperatingSystem.IsMacOS() ? "libdbgshim.dylib"
                 : "libdbgshim.so";

        var candidates = new[]
        {
            Path.Combine(AppContext.BaseDirectory, name),
            Path.Combine(AppContext.BaseDirectory, "runtimes", rid, "native", name),
        };

        foreach (var c in candidates)
            if (File.Exists(c)) return c;

        var cache = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                                 ".nuget", "packages", $"microsoft.diagnostics.dbgshim.{rid}");
        if (Directory.Exists(cache))
            return Directory.EnumerateFiles(cache, name, SearchOption.AllDirectories).FirstOrDefault();

        return null;
    }
}
