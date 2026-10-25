using System.Diagnostics;

namespace Agent;

/// <summary>
/// The agent surface (<c>ROADMAP.md</c> section 5, Phase 4): a frame rendered to a budget
/// (<c>Snapshot</c>) and a line traced to a table (<c>Trace</c>). Neither oracle has either
/// operation, so no scenario diffs this program: the engine tests
/// (<c>hexdbg/crates/engine/tests/agent.rs</c>) and the MCP front door's integration test
/// (<c>hexdbg/crates/hexdbg/tests/mcp.rs</c>) drive it.
///
/// Six orders go through <c>Price</c>; order <c>n</c> has <c>Total = n * 10</c> and a
/// customer of tier <c>n % 3</c>, whose discount is <c>tier * 0.05</c>. Run straight through
/// it prints <c>[agent] orders=6 sum=...</c>. <c>trace</c> is the line a trace collects at,
/// once per order; <c>snapshot</c> is a stop with an object graph three levels deep under
/// one local. Append only: the tests find lines by their markers.
/// </summary>
[DebuggerDisplay("Order {Id} for {Customer.Name}")]
public sealed class Order
{
    public int Id;
    public decimal Total;
    public Customer Customer = new();
    public List<Line> Lines = new();
}

public sealed class Customer
{
    public string Name = "";
    public int Tier;
    public Address Home = new();
}

public sealed class Address
{
    public string City = "";
    public string Zip = "";
}

public sealed class Line
{
    public string Sku = "";
    public int Quantity;
}

public static class Program
{
    public static int Main()
    {
        var orders = new List<Order>();
        for (var i = 1; i <= 6; i++)
        {
            orders.Add(Make(i));
        }
        decimal sum = 0;
        foreach (var order in orders)
        {
            sum += Price(order);
        }
        Console.WriteLine($"[agent] orders={orders.Count} sum={sum}");
        return 0;
    }

    private static Order Make(int id)
    {
        var order = new Order
        {
            Id = id,
            Total = id * 10m,
            Customer = new Customer { Name = "c" + id, Tier = id % 3, Home = new Address { City = "City" + id, Zip = "1000" + id } },
        };
        for (var n = 0; n < id; n++)
        {
            order.Lines.Add(new Line { Sku = "sku" + n, Quantity = n + 1 });
        }
        return order;
    }

    private static decimal Price(Order order)
    {
        var discount = order.Customer.Tier * 0.05m;
        var charged = order.Total * (1 - discount);          // BREAK: trace
        return charged;                                      // BREAK: snapshot
    }
}
