#nullable enable
using System;

namespace Extensions;

/// <summary>
/// An override declared by a class that derives from a <em>closed</em> generic base: the base
/// writes its parameter as <c>T</c>, the override as <c>int</c>, so the two signatures are
/// never the same bytes and are always the same slot. CoreLib's <c>SearchValues&lt;T&gt;</c>
/// is built this way (its base bodies throw <c>UnreachableException</c>), which is where a
/// dispatch that compared bytes was found (2026-11-13). Each base body answers a value no
/// override does, so a missed override reads as that value.
/// <c>engine/tests/stackalloc_calls.rs</c> evaluates these; nothing in <c>Main</c> calls them.
/// </summary>
public class Shelf<T>
{
    public virtual int Put(T item) => -1;
    public virtual int Put(T item, T other) => -2;
    public virtual int Pair<U>(T item, U other) => -3;
    public virtual int Plain(int n) => -4;
}

public class IntShelf : Shelf<int>
{
    public override int Put(int item) => item + 100;
    public override int Pair<U>(int item, U other) => item + 300;
    public override int Plain(int n) => n + 400;
}

// One more level, overriding what the level above overrode and what it did not.
public sealed class TopShelf : IntShelf
{
    public override int Put(int item) => item + 1000;
    public override int Put(int item, int other) => item + other + 2000;
}

public static class Shelves
{
    public static int Put(int n) { Shelf<int> s = new IntShelf(); return s.Put(n); }
    public static int PutTwo(int n) { Shelf<int> s = new IntShelf(); return s.Put(n, n); }
    public static int Pair(int n) { Shelf<int> s = new IntShelf(); return s.Pair(n, "x"); }
    public static int Plain(int n) { Shelf<int> s = new IntShelf(); return s.Plain(n); }
    public static int Top(int n) { Shelf<int> s = new TopShelf(); return s.Put(n) + s.Put(n, n); }
    public static int TopPair(int n) { Shelf<int> s = new TopShelf(); return s.Pair(n, 1.5); }
    public static int Base(int n) { var s = new Shelf<int>(); return s.Put(n); }
}
