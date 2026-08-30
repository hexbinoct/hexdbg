namespace Generics;

/// <summary>
/// ROADMAP 6.2: generics and nested generics, nullable value/reference types, tuples.
/// Generic type-name rendering is one of the most visible places debuggers disagree, and
/// per ROADMAP 5 it is exactly what an agent reads — an agent shown a raw mangled generic
/// name instead of a readable one is reasoning over garbage.
/// </summary>
public struct Point
{
    public int X;
    public int Y;

    public override string ToString() => $"({X},{Y})";
}

public sealed class Box<T>
{
    public T? Value;
    public string Label = "";
}

public sealed class Pair<TKey, TValue>
{
    public TKey? Key;
    public TValue? Value;
}

public static class Program
{
    public static void Main()
    {
        var boxInt = new Box<int> { Value = 42, Label = "int" };
        var boxText = new Box<string> { Value = "hi", Label = "string" };
        var nested = new Box<Box<int>> { Value = boxInt, Label = "nested" };
        var deep = new Box<Pair<string, List<int>>>
        {
            Label = "deep",
            Value = new Pair<string, List<int>> { Key = "k", Value = new List<int> { 1, 2, 3 } },
        };

        int? someInt = 7;
        int? noneInt = null;
        string? noneText = null;

        var point = new Point { X = 2, Y = 3 };
        var named = (Id: 1, Name: "one", Where: point);
        var plain = (10, "ten");

        Sink(boxInt, boxText, nested, deep, someInt, noneInt, noneText, point, named, plain); // BREAK: generics
    }

    private static void Sink(params object?[] values) =>
        Console.WriteLine($"[generics] {values.Length} values");
}
