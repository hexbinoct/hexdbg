# Upstream issue drafts, 2026-11-13

**Drafts only: nothing here has been filed, posted or sent** (the user's decision of
2026-10-31: drafted, not filed -- the user files them). Same form as
`upstream-drafts-2026-11-02.md`, one issue per cause. Not among netcoredbg #238 to #250
(`README.md`, "Reported upstream"). Before filing, re-run each repro on the then-current
netcoredbg release and search its tracker: **the tracker was not searched for these** (the
box that wrote them could read `raw.githubusercontent.com` and nothing else of GitHub: the
issue search and the API both answered 403).

Where hexdbg stands: unaffected by (f), (g) and (i) -- it prints the values below in full, as
sharpdbg's `variables` does ((f) on win-x64 and linux-x64, (g) on linux-x64). (h) is
netcoredbg's alone as a crash; what the other two arms answer for a pointer is given under it.
(i) is sharpdbg's, found with (f)'s program.

What (f) cost here, so a reader knows why it is worth filing: every `IntPtr` in the runtime's
own objects -- `Exception._ipForWatsonBuckets`, `RuntimeMethodHandle.m_handle`, a delegate's
`_methodPtr` -- is shown cut, and because those are per-process addresses the harness judged
them by path rule ("an address differs between runs"), which cannot tell a moved address from
a truncated one. On the win-x64 archive of 2026-11-13 netcoredbg shows 87 non-zero
pointer-sized values and every one is below 2^32; hexdbg (79), hexdbg-always (81) and
sharpdbg (82) show none below 2^32. `wip/pointer-rules-2026-11-13/README.md` has the counts.

---

## (f) netcoredbg -- `nint` / `nuint` (`IntPtr` / `UIntPtr`) values are printed from their low 32 bits on 64-bit targets

**Title:** A native-sized integer (`nint`, `nuint`, `IntPtr`, `UIntPtr`) is shown truncated to
32 bits on x64 and arm64: `PrintValue` reads `ELEMENT_TYPE_I` through `int*` and
`ELEMENT_TYPE_U` through `unsigned int*`

**Environment:** netcoredbg 3.2.0-1092 (`netcoredbg --version`: `3.2.0-1 (9744e1f, Release)`),
the release binaries for linux-x64 and win-x64; .NET SDK 10.0.402, runtimes 10.0.13 and 9.0.21
(linux-x64), 10.0.1 (win-x64). Measured 2026-11-13 through hexdbg's difftest client
(`DapClient`), `variables` and `evaluate` (`watch` context). The same low-32-bit values are in
this project's earlier osx-arm64 and linux-arm64 captures (on the Mac `0x0bcb3408` where the
other debuggers show addresses like `0x1095a3408`); not re-measured there for this draft.

**Repro:**

```csharp
public static class Program
{
    public static void Main()
    {
        nint wideNint = unchecked((nint)0x123456789ABC);
        nuint wideNuint = unchecked((nuint)0xFEDCBA9876543210);
        nint highBit = unchecked((nint)0x180000001);
        nint minusTwo = -2;
        long wideLong = 0x123456789ABC;
        Console.WriteLine($"{wideNint} {wideNuint} {highBit} {minusTwo} {wideLong}"); // breakpoint here
    }
}
```

At the breakpoint, list the locals (or evaluate each name).

**Expected:** what the program prints:
`20015998343868 18364758544493064720 6442450945 -2 20015998343868`.

**Actual** (identical on .NET 10 and .NET 9, in `variables` and in `evaluate`):

| local | value in the process | netcoredbg shows | which is |
|---|---|---|---|
| `wideNint` | 20015998343868 (`0x123456789ABC`) | `1450744508` | `0x56789ABC`, the low 32 bits |
| `wideNuint` | 18364758544493064720 (`0xFEDCBA9876543210`) | `1985229328` | `0x76543210`, the low 32 bits |
| `highBit` | 6442450945 (`0x180000001`) | `-2147483647` | `0x80000001` read as a signed `int` |
| `minusTwo` | -2 | `-2` | right, by sign extension of the low half |
| `wideLong` | 20015998343868 | `20015998343868` | right: `long` is not affected |

So `nint` is sign-extended from bit 31 and `nuint` is zero-extended from it; `long` and `ulong`
are whole. The same holds for a field of a struct or class, an array element (`nint[]`) and
`evaluate`: they share the printer. Evaluating a boxed `nint` (`object o = wideNint`) answers
`{IntPtr}` with no value at all.

**Where it bites:** every pointer the runtime keeps in a managed field. On win-x64, at one
stop, `Exception._ipForWatsonBuckets` is `1563251774` (`0x5D2D543E`) where the field holds
`140726166574142` (`0x7FFD5D2D543E`); `RuntimeMethodHandle.m_handle` `1565299440` for
`140726168818416`; a delegate's `_methodPtr` `1565330864` for `140726168718768`. A user
comparing a handle from a log, or an `IntPtr` returned by a P/Invoke, against the debugger's
display sees a different number with no sign that it was cut.

**Source:** `src/debugger/valueprint.cpp`, `PrintValue`, at `9744e1f` (lines 842 to 848), and
unchanged on `master` as fetched 2026-11-13 (the file is byte-identical):

```cpp
    case ELEMENT_TYPE_I:
        ss << *(int*) &(rgbValue[0]);
        break;

    case ELEMENT_TYPE_U:
        ss << *(unsigned int*) &(rgbValue[0]);
        break;
```

`rgbValue` holds `cbSize` bytes from `ICorDebugGenericValue::GetValue`, eight on a 64-bit
target, and the two cases read four. The neighbouring `ELEMENT_TYPE_I8` / `U8` cases read
`__int64`. A fix in the same style: read `cbSize` bytes (`cbSize == 8 ? *(__int64*) : *(int*)`),
or `intptr_t` / `uintptr_t` when the debugger and the debuggee have the same bitness. The same
function's enum helper has the same cast for a native-int-backed enum (line 152,
`(ULONG64)(*((int*)data))`), which C# cannot declare.

**Searched:** not searched (see the top of this file).

---

## (g) netcoredbg -- an enum backed by `long` or `ulong` is named from the low 32 bits of its value

**Title:** `PrintEnumValue` reads a `long`/`ulong`-backed enum through `LONG*` / `ULONG*`
(32 bits): a member above 2^32 is shown as another member's name, a `[Flags]` bit above 2^32
is dropped

**Environment:** as (f); linux-x64 only (measured 2026-11-13, .NET 10.0.13).

**Repro:**

```csharp
public enum BigEnum : long { Low = 0x9ABC, Big = 0x100009ABC }
[Flags] public enum BigFlags : long { None = 0, LowBit = 1, HighBit = 0x100000000 }

public static class Program
{
    public static void Main()
    {
        var bigEnum = BigEnum.Big;
        var flags = BigFlags.HighBit;
        var both = BigFlags.HighBit | BigFlags.LowBit;
        Console.WriteLine($"{bigEnum} {flags} {both}"); // breakpoint here
    }
}
```

**Expected:** `Big`, `HighBit`, `LowBit | HighBit` -- what the program prints (`Big HighBit
LowBit, HighBit`), and what sharpdbg and hexdbg show.

**Actual:** `bigEnum` is shown as `Low`, `flags` as `None`, `both` as `LowBit`. Expanding each
shows `value__` right (`4295006908`, `4294967296`, `4294967297`): the field is read whole and
the name is chosen from half of it. A wrong member name is worse than a number: nothing on the
screen says it is not the value.

**Source:** `src/debugger/valueprint.cpp`, `PrintEnumValue`'s `getValue`, at `9744e1f` (lines
148 to 151), unchanged on `master` as fetched 2026-11-13:

```cpp
            case ELEMENT_TYPE_I8:
                return (ULONG64)(*((LONG*)data));
            case ELEMENT_TYPE_U8:
                return (ULONG64)(*((ULONG*)data));
```

`LONG` and `ULONG` are 32 bits in the Windows ABI and in the PAL's Windows types on Unix, so
both the value and every constant it is compared with lose their high half. `LONG64` /
`ULONG64` (or `__int64`, as `PrintValue` uses for the same element types) reads all of it. Read
on Windows by its types only; not run there.

**Searched:** not searched.

---

## (h) netcoredbg -- one pointer local takes the whole `variables` answer with it, and a `void*` ends the debugger

**Title:** A raw pointer or function pointer in scope makes `variables` fail for the whole
scope (`0x80131305`, `0x80131c4a`); a valid `void*` local makes netcoredbg exit

**Environment:** as (f); linux-x64 only (measured 2026-11-13, .NET 10.0.13). Compile with
`<AllowUnsafeBlocks>true</AllowUnsafeBlocks>`.

**Repro:** four methods, a breakpoint on each `WriteLine`, one debug session per method:

```csharp
public static unsafe class Program
{
    private static int Twice(int x) => x * 2;

    static void IntPointer()   { int target = 7; int* intPointer = &target;
                                 Console.WriteLine($"{(nint)intPointer}"); }
    static void VoidPointer()  { int target = 7; void* rawPointer = &target;
                                 Console.WriteLine($"{(nint)rawPointer}"); }
    static void BogusPointer() { int* bogus = (int*)0x123456789ABC;
                                 Console.WriteLine($"{(nint)bogus}"); }
    static void FnPointer()    { delegate*<int, int> fnPointer = &Twice;
                                 Console.WriteLine($"{(nint)fnPointer}"); }

    public static void Main() { IntPointer(); VoidPointer(); BogusPointer(); FnPointer(); }
}
```

**Expected:** each local listed with something for the pointer -- its address, as `0x...` --
and every other local in the scope listed whatever the pointer holds.

**Actual:**

| stop | `variables` for the Locals scope | `evaluate` of the pointer |
|---|---|---|
| `IntPointer` | `target` = 7; `intPointer` = `7`, type `int*` (the pointee, no address anywhere) | `7` |
| `VoidPointer` | **no response; the netcoredbg process exits** | (the adapter is gone) |
| `BogusPointer` | fails: `Failed command 'variables' : 0x80131305` -- no local is listed | `error: 0x80131305` |
| `FnPointer` | fails: `Failed command 'variables' : 0x80131c4a` -- no local is listed | `error: 0x80131c4a` |

`0x80131305` is `CORDBG_E_BAD_REFERENCE_VALUE` and `0x80131c4a` is the Debugging API's "does
not support dereferencing function pointers". In both failures the error of one local becomes
the answer for the scope, so a method with ten locals and one function pointer shows none.

**Source:** partly located. `PrintValue` (`src/debugger/valueprint.cpp`, line 705) starts with
`DereferenceAndUnboxValue`, which dereferences anything that answers
`ICorDebugReferenceValue` (line 41, `pReferenceValue->Dereference`) -- a pointer does -- so the
`ELEMENT_TYPE_PTR` (`"<pointer>"`) and `ELEMENT_TYPE_FNPTR` cases further down (lines 766 to
778) are not reached for these values: a valid `int*` prints its pointee, an invalid one or a
function pointer returns the failed `Dereference`, and the caller fails the request. The exit
on `void*` was not located (no core file was read; the adapter closes its pipe after the
`variables` request and before any response). The debuggee is left running, stopped, with no
debugger: three such `dotnet` processes were still there after the three runs that met it.

For comparison, on the same stops: sharpdbg 0.1.17 lists the other locals and puts the error
text in the pointer's own value (`A reference value was found to be bad during
dereferencing. (0x80131305)`, `The Debugging API doesn't support dereferencing function
pointers. (0x80131C4A)`), shows `intPointer` as `7` typed `int`, and for the `void*` answers
`Specified argument was out of the range of valid values. (Parameter 'corDebugValue')`; hexdbg
shows `0x00007ffdb32b627c` typed `int*`, the address for `void*` and for the bogus one, and
`{nint}` for the function pointer.

**Searched:** not searched.

---

## (i) sharpdbg -- evaluating a `nint` / `nuint` local fails with "Value does not fall within the expected range."

**Title:** `evaluate` of a native-sized integer local (`nint`, `nuint`) fails with
`ArgumentException` text; the same local is listed correctly by `variables`

**Environment:** sharpdbg 0.1.17, commit `293d77f` (2026-09-02); .NET SDK 10.0.402, runtime
10.0.13; linux-x64. Measured 2026-11-13 through hexdbg's difftest client (`DapClient`), `watch`
context.

**Repro:** the program of (f). At the breakpoint, list the locals, then evaluate `wideNint`,
`wideNuint`, `highBit`, `minusTwo`, `wideLong`.

**Expected:** `20015998343868`, `18364758544493064720`, `6442450945`, `-2`, `20015998343868`,
as its own `variables` answer shows them (typed `nint`, `nuint`, `nint`, `nint`, `long`).

**Actual:** `wideLong` answers. Each of the four native-sized ones answers
`error: Value does not fall within the expected range.` with `presentationHint.attributes:
["failedEvaluation"]` and no type -- `minusTwo` too, so it is the type and not the magnitude.
A field (`native.Signed`) and an array element (`nintArray[0]`) fail the same way; a boxed one
(`object boxedNint = wideNint`) answers `20015998343868`.

**Source:** not located. By its shape, the evaluator's path from an `ICorDebugValue` of
`ELEMENT_TYPE_I` / `ELEMENT_TYPE_U` to its own value type has no case for the two element
types that the variables listing does have.

**Searched:** not searched.
