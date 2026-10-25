using System;
using System.Threading;
using System.Threading.Tasks;

namespace AsyncVoid;

/// <summary>
/// An exception escaping an <c>async void</c> method. Roslyn wraps the body of its
/// <c>MoveNext</c> in a catch that hands the exception to the builder, which rethrows it where
/// nothing catches it (here the thread pool, so the process dies of it). That catch is in user
/// code, so a just-my-code debugger would call the exception handled; the PDB records its offset
/// (async void only) so a debugger can tell it apart -- hexdbg/crates/engine/tests/async_void.rs.
/// With the argument <c>handled</c> the method catches its own exception: no user-unhandled stop.
/// </summary>
public static class Program
{
    public static int Main(string[] args)
    {
        if (args.Length > 0 && args[0] == "handled")
        {
            using var done = new ManualResetEventSlim();
            Handled(done);
            done.Wait();
            Console.WriteLine("[asyncvoid] handled");
            return 0;
        }
        Fire(); // BREAK: fire
        Thread.Sleep(10000);
        return 0;
    }

    private static async void Fire()
    {
        await Task.Yield();
        throw new InvalidOperationException("from async void"); // BREAK: throw
    }

    private static async void Handled(ManualResetEventSlim done)
    {
        await Task.Yield();
        try
        {
            throw new InvalidOperationException("caught inside"); // BREAK: caught
        }
        catch (InvalidOperationException)
        {
        }
        done.Set();
    }
}
