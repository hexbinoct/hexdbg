using System.Runtime.InteropServices;
using ClrDebug;

namespace Harness;

/// <summary>Result of one full expansion of a value graph.</summary>
public sealed class WalkResult
{
    public long Values;      // every ICorDebugValue visited
    public long Objects;     // object/valuetype instances expanded
    public long Fields;      // field reads
    public long Elements;    // array element reads
    public long Strings;     // string materialisations
    public long Nulls;
    public long DepthCapped;
    public long Failures;    // reads that threw — must be 0 for a valid measurement
    public long Checksum;    // order-sensitive; both language arms must agree

    public override string ToString() =>
        $"values={Values} objects={Objects} fields={Fields} elements={Elements} " +
        $"strings={Strings} nulls={Nulls} capped={DepthCapped} failures={Failures} checksum=0x{Checksum:X16}";
}

/// <summary>
/// Expands an ICorDebugValue graph the way a watch window would. This is the measured
/// operation for spike S0 — it is deliberately FFI-saturated: every field read, every
/// array element, every dereference is a cross-process call into mscordbi.
/// </summary>
public sealed class Walker(int maxDepth)
{
    private readonly Dictionary<long, MetaDataImport> _metadata = [];

    public WalkResult Walk(CorDebugValue root)
    {
        var r = new WalkResult();
        Visit(root, 0, r);
        return r;
    }

    private void Visit(CorDebugValue? value, int depth, WalkResult r)
    {
        if (value is null) return;
        r.Values++;

        if (depth >= maxDepth) { r.DepthCapped++; return; }

        try
        {
            var type = value.Type;

            // Follow references to the thing they point at.
            if (IsReference(type))
            {
                var reference = value.As<CorDebugReferenceValue>();
                if (reference.IsNull) { r.Nulls++; return; }
                value = reference.Dereference();
                type = value.Type;
            }

            switch (type)
            {
                case CorElementType.String:
                {
                    var s = value.As<CorDebugStringValue>();
                    var len = s.Length;
                    if (len > 0) _ = s.GetString(len + 1);
                    r.Strings++;
                    Mix(r, len);
                    return;
                }

                case CorElementType.SZArray:
                case CorElementType.Array:
                {
                    var array = value.As<CorDebugArrayValue>();
                    var count = array.Count;
                    Mix(r, count);
                    for (var i = 0; i < count; i++)
                    {
                        r.Elements++;
                        Visit(array.GetElementAtPosition(i), depth + 1, r);
                    }
                    return;
                }

                case CorElementType.Class:
                case CorElementType.Object:
                case CorElementType.ValueType:
                {
                    var obj = value.As<CorDebugObjectValue>();
                    var cls = obj.Class;
                    r.Objects++;

                    var import = MetadataFor(cls.Module);
                    foreach (var field in import.EnumFields(cls.Token))
                    {
                        CorDebugValue fieldValue;
                        try
                        {
                            fieldValue = obj.GetFieldValue(cls.Raw, field);
                        }
                        catch
                        {
                            // Statics and literals are not readable without a frame context.
                            // Counted, never silently dropped — see rule §8.1.
                            r.Failures++;
                            continue;
                        }

                        r.Fields++;
                        Mix(r, (int)field);
                        Visit(fieldValue, depth + 1, r);
                    }
                    return;
                }

                default:
                {
                    if (!IsPrimitive(type)) return;
                    var generic = value.As<CorDebugGenericValue>();
                    var size = value.Size;
                    if (size is <= 0 or > 8) return;
                    Span<byte> buf = stackalloc byte[8];
                    unsafe
                    {
                        fixed (byte* p = buf) generic.GetValue((IntPtr)p);
                    }
                    Mix(r, MemoryMarshal.Read<long>(buf));
                    return;
                }
            }
        }
        catch
        {
            r.Failures++;
        }
    }

    private MetaDataImport MetadataFor(CorDebugModule module)
    {
        var key = module.BaseAddress;
        if (_metadata.TryGetValue(key, out var cached)) return cached;
        var import = module.GetMetaDataInterface<MetaDataImport>();
        _metadata[key] = import;
        return import;
    }

    /// <summary>Order-sensitive checksum so the C# and Rust arms can be proved to have
    /// walked the same graph in the same order. A fast arm that skipped nodes is not a result.</summary>
    private static void Mix(WalkResult r, long v) =>
        r.Checksum = unchecked(r.Checksum * 1099511628211L ^ v);

    private static bool IsReference(CorElementType t) => t is
        CorElementType.Class or CorElementType.Object or CorElementType.String or
        CorElementType.SZArray or CorElementType.Array or CorElementType.ByRef;

    private static bool IsPrimitive(CorElementType t) => t is
        CorElementType.Boolean or CorElementType.Char or
        CorElementType.I1 or CorElementType.U1 or CorElementType.I2 or CorElementType.U2 or
        CorElementType.I4 or CorElementType.U4 or CorElementType.I8 or CorElementType.U8 or
        CorElementType.R4 or CorElementType.R8 or CorElementType.I or CorElementType.U;
}
