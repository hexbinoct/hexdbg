#nullable enable
using System;
using System.Runtime.CompilerServices;

namespace Extensions;

/// <summary>
/// Methods over <c>stackalloc</c> memory (IL <c>localloc</c>), called from the debugger: each
/// answers what it computed there, so a block modelled wrongly reads as a different value.
/// The first group is what the interpreter models exactly -- a read or a write of one number
/// at the width the instruction names, a pointer moved inside its block, two pointers into
/// one block compared and subtracted. The second group is what it must refuse rather than
/// guess: memory read before anything wrote it in a method that does not zero its locals, a
/// pointer that leaves its block or outlives its frame, a pointer used as a number, a struct
/// in the block.
///
/// This file is compiled twice, as <c>Params.cs</c> is: into this program, where
/// <c>engine/tests/stackalloc_calls.rs</c> evaluates the calls at <c>Main</c>'s stop, and by
/// <c>tools/compiler_sweep.py --set stack</c> beside the same expressions. Nothing in
/// <c>Main</c> calls these.
/// </summary>
public static unsafe class Stack
{
    // The header zeroes locals (C#'s default), so the elements nothing wrote read as 0.
    public static int Sum(int n)
    {
        int* p = stackalloc int[4];
        for (int i = 0; i < n && i < 4; i++) p[i] = i + 1;
        int sum = 0;
        for (int i = 0; i < 4; i++) sum += p[i];
        return sum;
    }

    // A pointer walked to one past the end, compared on the way, and the distance back.
    public static int Walk(int n)
    {
        byte* p = stackalloc byte[8];
        byte* end = p + 8;
        int count = 0;
        for (byte* q = p; q < end; q++) { *q = (byte)n; count += *q; }
        return count + (int)(end - p);
    }

    // One block read at two widths: the bytes of a long, little-endian.
    public static int Bytes()
    {
        long* p = stackalloc long[2];
        p[0] = 0x0102030405060708;
        byte* b = (byte*)p;
        return b[0] * 100 + b[7];
    }

    // Narrow stores truncate, narrow loads extend by their sign.
    public static int Narrow(int n)
    {
        sbyte* s = stackalloc sbyte[2];
        s[0] = (sbyte)n;
        ushort* u = stackalloc ushort[1];
        *u = (ushort)n;
        return s[0] * 100000 + *u;
    }

    public static double Doubles()
    {
        double* p = stackalloc double[2];
        p[0] = 1.5; p[1] = 2.25;
        float* f = stackalloc float[1];
        *f = 0.1f;
        return p[0] + p[1] + *f;
    }

    public static int Chars(string s)
    {
        char* p = stackalloc char[8];
        int n = 0;
        foreach (char c in s) if (n < 8) p[n++] = c;
        int sum = 0;
        for (char* q = p + n; q > p;) sum += *--q;
        return sum;
    }

    public static bool Flags()
    {
        bool* p = stackalloc bool[2];
        p[1] = true;
        return p[1] && !p[0];
    }

    public static long Longs(long a)
    {
        long* p = stackalloc long[3];
        p[2] = a; p[1] = p[2] * 2;
        nint* q = stackalloc nint[1];
        *q = (nint)p[1];
        return p[0] + p[1] + p[2] + *q;
    }

    // A block handed to another method, which fills it: the pointer is followed from the
    // callee while the caller's frame is alive.
    public static int Filled()
    {
        int* p = stackalloc int[3];
        Fill(p, 3, 5);
        return p[0] + p[1] + p[2];
    }

    static void Fill(int* at, int count, int value)
    {
        for (int i = 0; i < count; i++) at[i] = value + i;
    }

    // Written before it is read: the method does not zero its locals, and need not.
    [SkipLocalsInit]
    public static int Written()
    {
        int* p = stackalloc int[4];
        p[1] = 7;
        return p[1];
    }

    // ---- refused, each by name

    // Read before anything wrote it, in a method that does not zero its locals: whatever
    // the stack held.
    [SkipLocalsInit]
    public static int Unwritten()
    {
        int* p = stackalloc int[4];
        p[0] = 7;
        return p[1];
    }

    // Half written: two of the four bytes.
    [SkipLocalsInit]
    public static int HalfWritten()
    {
        int* p = stackalloc int[1];
        *(short*)p = 7;
        return *p;
    }

    // One past the end is a pointer; reading through it is not the block's memory.
    public static int Outside()
    {
        int* p = stackalloc int[4];
        return p[4];
    }

    // Before the start: the pointer has left its block.
    public static int Before()
    {
        int* p = stackalloc int[4];
        int* q = p - 1;
        return q[1];
    }

    // The pointer as a number.
    public static long Address()
    {
        int* p = stackalloc int[4];
        return (long)p;
    }

    public static bool Aligned()
    {
        int* p = stackalloc int[4];
        return ((nint)p & 3) == 0;
    }

    // A pointer that outlives the frame whose block it points into.
    public static int Dangling()
    {
        int* p = Leak();
        return *p;
    }

    static int* Leak()
    {
        int* p = stackalloc int[1];
        *p = 5;
        return p;
    }

    // Two blocks: which comes first is the stack's layout.
    public static bool Ordered()
    {
        int* p = stackalloc int[1];
        int* q = stackalloc int[1];
        return p < q;
    }

    // A struct in the block: its bytes are a layout.
    public static int Pair()
    {
        Two* p = stackalloc Two[1];
        p->A = 3; p->B = 4;
        return p->A + p->B;
    }

    struct Two { public int A; public int B; }

    // A span over the block, as CoreLib writes it (`Span<T>(void*, int)`).
    public static int Spanned()
    {
        Span<int> s = stackalloc int[3];
        s[0] = 1; s[2] = 5;
        int sum = 0;
        foreach (int x in s) sum += x;
        return sum;
    }
}
