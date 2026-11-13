#nullable enable
using System;
using System.Collections.Generic;
using System.Linq;

namespace Extensions;

/// <summary>
/// Methods with a <c>params</c> parameter, called from the debugger in both forms (C# section
/// 12.6.4.2): the <em>normal</em> form hands over the collection itself
/// (<c>Gather.Count(pints)</c>, <c>Gather.Count(null)</c>); the <em>expanded</em> form gathers
/// the arguments into one (<c>Gather.Count(1, 2, 3)</c>, <c>Gather.Count()</c>), and applies
/// only where the normal form does not. Each overload set below is one rule of overload
/// resolution, and each method answers which overload ran and what it was handed, so a wrong
/// pick or a wrong gathering reads as a different value.
///
/// This file is compiled twice: into this program, where
/// <c>engine/tests/params_calls.rs</c> evaluates the calls at <c>Main</c>'s stop, and by
/// <c>tools/compiler_sweep.py --set params</c> beside the same expressions, so the C#
/// compiler's answer for each is measured and not remembered. Nothing in <c>Main</c> calls
/// these; the methods' bodies are loops and tests the interpreter runs without the program.
/// </summary>
public static class Gather
{
    // One method, both forms. -1 for a null array: `Count(null)` is the normal form.
    public static int Count(params int[] xs) => xs == null ? -1 : xs.Length;

    public static int Sum(params int[] xs)
    {
        int sum = 0;
        for (int i = 0; i < xs.Length; i++) sum += xs[i];
        return sum;
    }

    public static long Total(params long[] xs)
    {
        long sum = 0;
        for (int i = 0; i < xs.Length; i++) sum += xs[i];
        return sum;
    }

    public static int Bytes(params byte[] xs)
    {
        int sum = 0;
        for (int i = 0; i < xs.Length; i++) sum += xs[i];
        return sum;
    }

    // `params object[]`: an `int[]` is one element (no conversion to `object[]`), a `string[]`
    // is the array itself (array covariance: the normal form applies).
    public static int Objects(params object?[] xs) => xs == null ? -1 : xs.Length;

    public static string Kind(params object?[] xs)
    {
        if (xs == null) return "no array";
        if (xs.Length == 0) return "empty";
        return KindOf(xs[0]);
    }

    // No `params` here: what the first element is, by type tests on a value that may be the
    // program's own (a string, an array) or the evaluation's (a box, a string it built).
    public static string KindOf(object? first)
    {
        if (first == null) return "null";
        if (first is int) return "int";
        if (first is long) return "long";
        if (first is double) return "double";
        if (first is string) return "string";
        if (first is int[]) return "int[]";
        if (first is string[]) return "string[]";
        return "other";
    }

    // The elements that are not null, and the first as text: a box is never null, whatever
    // it holds (`0`, `false`, `0.0`). `?.` and `is not null` compile to a branch on the
    // reference itself, with no `ldnull` to compare against.
    public static int Present(params object?[] xs)
    {
        int n = 0;
        foreach (object? x in xs) if (x is not null) n++;
        return n;
    }

    public static string FirstText(params object?[] xs) => xs[0]?.ToString() ?? "null";

    public static int Words(string separator, params string[] xs) => separator.Length * 100 + xs.Length;

    // A non-params overload that is better: the normal form wins where the parameter lists
    // these arguments meet are the same.
    public static string Pick(int a) => "one";
    public static string Pick(params int[] xs) => "params " + xs.Length;

    // ...and one that is not: `Wide(1)` is the expanded form, whose `int` is an identity
    // conversion where `object` is a boxing one.
    public static string Wide(object o) => "object";
    public static string Wide(params int[] xs) => "params " + xs.Length;

    public static string Tell(string format, object? a) => "one";
    public static string Tell(string format, params object?[] xs) => xs == null ? "params null" : "params " + xs.Length;

    // Two expanded forms: the one that declares more parameters.
    public static string More(params int[] xs) => "all " + xs.Length;
    public static string More(int first, params int[] xs) => "first+" + xs.Length;

    // Two expanded forms of different element types: the better conversions decide, and
    // with no argument nothing does.
    public static string Mixed(params int[] xs) => "int " + xs.Length;
    public static string Mixed(params long[] xs) => "long " + xs.Length;

    public static int Len<T>(params T[] xs) => xs.Length;

    public static int After<T>(T first, params T[] xs) => xs.Length;

    // C# 13: a `params` span. The compiler gathers into storage of its own and hands the
    // method a span over it.
    public static int Ros(params ReadOnlySpan<int> xs)
    {
        int sum = 0;
        for (int i = 0; i < xs.Length; i++) sum += xs[i];
        return xs.Length * 1000 + sum;
    }

    public static int Spans(params Span<int> xs)
    {
        int sum = 0;
        for (int i = 0; i < xs.Length; i++) sum += xs[i];
        return xs.Length * 1000 + sum;
    }

    public static int Chars(params ReadOnlySpan<char> xs) => xs.Length;

    public static int RosObjects(params ReadOnlySpan<object?> xs) => xs.Length;

    // C# 13 prefers the span of two expanded forms; an array argument is the array overload's
    // normal form.
    public static string Both(params int[] xs) => "array " + xs.Length;
    public static string Both(params ReadOnlySpan<int> xs) => "span " + xs.Length;

    public static string BothObjects(params object?[] xs) => "array " + xs.Length;
    public static string BothObjects(params ReadOnlySpan<object?> xs) => "span " + xs.Length;

    public static string Three(params int[] xs) => "array " + xs.Length;
    public static string Three(params Span<int> xs) => "span " + xs.Length;
    public static string Three(params ReadOnlySpan<int> xs) => "readonly span " + xs.Length;

    // C# 13 also gathers into other collection types, by calls the compiler writes.
    public static int Listed(params IEnumerable<int> xs) => xs.Count();

    // An extension method's receiver is its first argument; the rest are gathered.
    public static int Extra(this string s, params int[] xs) => s.Length * 100 + xs.Length;
}

/// <summary>An instance method with a <c>params</c> parameter, and a type that converts to an
/// array: handed to <c>params int[]</c> it is the normal form, converted.</summary>
public sealed class Basket
{
    private readonly int _base;

    public Basket(int start) => _base = start;

    public int Add(params int[] xs)
    {
        int sum = _base;
        for (int i = 0; i < xs.Length; i++) sum += xs[i];
        return sum;
    }

    // Behind a lock, which the interpreter does not take: the whole call is made in the
    // program, and what it is handed has to exist there.
    private readonly object _gate = new();

    public int Locked(params int[] xs)
    {
        lock (_gate) return xs.Length;
    }

    public int LockedSpan(params ReadOnlySpan<int> xs)
    {
        lock (_gate) return xs.Length;
    }

    public static implicit operator int[](Basket b) => new[] { b._base, b._base };
}
