// The thread list at a stop: which threads a debugger reports and what it calls them.
//
// Three managed threads the program controls: the main thread, a worker it named, and a
// worker it did not. Both workers block on a managed wait until the main thread lets them
// go, so at `both_waiting` all three are alive and the workers are parked in a place a
// debugger can describe; at `after_join` both have exited. Whatever else the runtime keeps
// alive (a finalizer, a tiered-compilation worker) is part of the answer too, and is why
// the list is recorded rather than asserted.

namespace Threads;

class Program
{
    static readonly ManualResetEventSlim Gate = new(false);
    static readonly CountdownEvent Started = new(2);

    static void Main()
    {
        var named = new Thread(Wait) { Name = "worker-named" };
        var unnamed = new Thread(Wait);
        named.Start();
        unnamed.Start();
        Started.Wait();
        Console.WriteLine("both workers are waiting"); // BREAK: both_waiting
        Gate.Set();
        named.Join();
        unnamed.Join();
        Console.WriteLine("both workers have joined"); // BREAK: after_join
    }

    static void Wait()
    {
        Started.Signal();
        Gate.Wait();
    }
}
