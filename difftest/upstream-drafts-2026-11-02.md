# Upstream issue draft, 2026-11-02

**A draft only: nothing here has been filed, posted or sent** (the user's decision of
2026-10-31: drafted, not filed -- the user files them). Same form as
`upstream-drafts-2026-10-31.md`. Before filing, re-run the repro on the then-current sharpdbg
release and search its tracker; this one was not searched for (the box that found it could
reach GitHub only to read files).

Where hexdbg stands: unaffected -- it answers all four rows below (3, 3, 4, 5). The Mac's
Jellyfin measurement (NEXT.md, 2026-11-01, item 6) first saw it as sharpdbg's answer to
`HttpContext.Request.Headers.Count`; `difftest/tools/bench_web.py` reproduces it without
Jellyfin, and the program below narrows it to its cause's shape.

---

## (e) sharpdbg -- a property of a generic interface, implemented explicitly, throws `TypeLoadException` when read through the interface

**Title:** Evaluating `x.Count` where `x` is declared as a constructed generic interface
(`IGen<string>`) and the property is an explicit interface implementation throws
`System.TypeLoadException`; a non-generic interface works

**Environment:** sharpdbg 0.1.17, commit `293d77f` (2026-09-02); .NET SDK 10.0.402, runtime
10.0.13; linux-x64. Measured 2026-11-02 through hexdbg's difftest client (`DapClient`), `repl`
context.

**Repro:**

```csharp
public interface IHas<T> { int Count { get; } }
public interface IMore : IHas<KeyValuePair<string, int>> { }
public sealed class Bag : IMore { int IHas<KeyValuePair<string, int>>.Count => 3; }
public interface IPlain { int Count { get; } }
public sealed class Box : IPlain { int IPlain.Count => 4; }
public interface IGen<T> { int Count { get; } }
public sealed class Gen : IGen<string> { int IGen<string>.Count => 5; }

public static class Program
{
    public static void Main()
    {
        IMore more = new Bag();
        IHas<KeyValuePair<string, int>> has = new Bag();
        IPlain plain = new Box();
        IGen<string> gen = new Gen();
        Console.WriteLine($"{more.Count} {has.Count} {plain.Count} {gen.Count}"); // breakpoint here
    }
}
```

At the breakpoint, evaluate `more.Count`, `has.Count`, `plain.Count`, `gen.Count`.

**Expected:** `3`, `3`, `4`, `5` -- what the program prints (and what C# compiles each to: a
`callvirt` on the interface's `get_Count`).

**Actual:** `plain.Count` answers `4`; the other three fail with `Evaluation threw
System.TypeLoadException`. The non-generic interface works and every generic one fails, through
an inherited interface (`IMore`) or not.

**Where it bites:** every ASP.NET Core request's headers. `HttpRequest.Headers` is an
`IHeaderDictionary`, Kestrel's `HttpRequestHeaders` implements `ICollection<KeyValuePair<string,
StringValues>>.Count` explicitly, and `Request.Headers.Count` throws the same exception
(`Request.Headers.ContentLength`, a class property, answers).

**Source:** not located. By its shape, the interface method's declaring type is built without
the interface's type arguments (or with the receiver's instead) before the call is made; the
non-generic case needs none.

**Searched:** not searched (see the top of this file).
