// How a type is spelled in this tool's output.
//
// The vocabulary is hexdbg's, not ILDasm's: `int`, `string`, `Dictionary<string,int>`,
// `Point[]`, `int&`. The output is read beside the engine's own refusal messages and triage
// notes -- NEXT.md records that this engine spells a constructed generic `CHILDOFMY<int>`
// where `Type.ToString()` spells it ``CHILDOFMY`1[System.Int32]`` -- and one vocabulary
// across both is worth more than matching a disassembler nobody here runs.
//
// Namespaces are dropped for types the BCL makes ambient (`List<T>`, `Span<T>`) and kept
// otherwise, on the same principle: a name a reader would have to strip is noise, and a name
// two types could share is ambiguity. See `Ambient`.

using System.Collections.Immutable;
using System.Reflection.Metadata;

namespace LoweringOracle;

internal sealed class TypeNames : ISignatureTypeProvider<string, object?>
{
    private readonly MetadataReader _reader;

    public TypeNames(MetadataReader reader) => _reader = reader;

    /// <summary>Namespaces dropped from a rendered name. Everything else keeps its own.</summary>
    private static readonly HashSet<string> Ambient = new()
    {
        "System",
        "System.Collections.Generic",
        "System.Collections",
        "System.Linq",
        "System.Text",
        "System.Runtime.CompilerServices",
    };

    /// <summary>Full BCL names C# has a keyword for. `box System.Int32` reads as `box int`.</summary>
    private static readonly Dictionary<string, string> Keywords = new()
    {
        ["System.Boolean"] = "bool",
        ["System.Byte"] = "byte",
        ["System.SByte"] = "sbyte",
        ["System.Char"] = "char",
        ["System.Int16"] = "short",
        ["System.UInt16"] = "ushort",
        ["System.Int32"] = "int",
        ["System.UInt32"] = "uint",
        ["System.Int64"] = "long",
        ["System.UInt64"] = "ulong",
        ["System.Single"] = "float",
        ["System.Double"] = "double",
        ["System.Decimal"] = "decimal",
        ["System.String"] = "string",
        ["System.Object"] = "object",
        ["System.IntPtr"] = "nint",
        ["System.UIntPtr"] = "nuint",
        ["System.Void"] = "void",
    };

    public string OfDefinition(TypeDefinitionHandle handle)
    {
        TypeDefinition type = _reader.GetTypeDefinition(handle);
        string name = Strip(_reader.GetString(type.Name));
        if (type.IsNested)
        {
            return $"{OfDefinition(type.GetDeclaringType())}.{name}";
        }
        return Qualify(_reader.GetString(type.Namespace), name);
    }

    public string OfReference(TypeReferenceHandle handle)
    {
        TypeReference type = _reader.GetTypeReference(handle);
        string name = Strip(_reader.GetString(type.Name));
        // A nested type's resolution scope is its enclosing type, not an assembly.
        if (type.ResolutionScope.Kind == HandleKind.TypeReference)
        {
            return $"{OfReference((TypeReferenceHandle)type.ResolutionScope)}.{name}";
        }
        return Qualify(_reader.GetString(type.Namespace), name);
    }

    private static string Qualify(string ns, string name)
    {
        if (ns.Length == 0)
        {
            return name;
        }
        string full = $"{ns}.{name}";
        if (Keywords.TryGetValue(full, out string? keyword))
        {
            return keyword;
        }
        return Ambient.Contains(ns) ? name : full;
    }

    /// <summary>`Dictionary`2` -> `Dictionary`. Arity is carried by the argument list.</summary>
    private static string Strip(string name)
    {
        int tick = name.LastIndexOf('`');
        return tick < 0 ? name : name[..tick];
    }

    public string GetPrimitiveType(PrimitiveTypeCode code) => code switch
    {
        PrimitiveTypeCode.Boolean => "bool",
        PrimitiveTypeCode.Byte => "byte",
        PrimitiveTypeCode.SByte => "sbyte",
        PrimitiveTypeCode.Char => "char",
        PrimitiveTypeCode.Int16 => "short",
        PrimitiveTypeCode.UInt16 => "ushort",
        PrimitiveTypeCode.Int32 => "int",
        PrimitiveTypeCode.UInt32 => "uint",
        PrimitiveTypeCode.Int64 => "long",
        PrimitiveTypeCode.UInt64 => "ulong",
        PrimitiveTypeCode.Single => "float",
        PrimitiveTypeCode.Double => "double",
        PrimitiveTypeCode.String => "string",
        PrimitiveTypeCode.Object => "object",
        PrimitiveTypeCode.IntPtr => "nint",
        PrimitiveTypeCode.UIntPtr => "nuint",
        PrimitiveTypeCode.Void => "void",
        PrimitiveTypeCode.TypedReference => "typedref",
        _ => code.ToString(),
    };

    public string GetTypeFromDefinition(MetadataReader reader, TypeDefinitionHandle handle, byte rawTypeKind)
        => OfDefinition(handle);

    public string GetTypeFromReference(MetadataReader reader, TypeReferenceHandle handle, byte rawTypeKind)
        => OfReference(handle);

    public string GetTypeFromSpecification(
        MetadataReader reader, object? genericContext, TypeSpecificationHandle handle, byte rawTypeKind)
        => reader.GetTypeSpecification(handle).DecodeSignature(this, genericContext);

    public string GetSZArrayType(string elementType) => elementType + "[]";

    public string GetArrayType(string elementType, ArrayShape shape)
        => elementType + "[" + new string(',', Math.Max(shape.Rank - 1, 0)) + "]";

    public string GetByReferenceType(string elementType) => elementType + "&";

    public string GetPointerType(string elementType) => elementType + "*";

    public string GetGenericInstantiation(string genericType, ImmutableArray<string> typeArguments)
        => $"{genericType}<{string.Join(",", typeArguments)}>";

    // The engine's own spelling for an open parameter, as in ECMA-335: `!0` a type's, `!!0`
    // a method's. A lowering answer that says `!!0` is telling you the instantiation is
    // somewhere else, which is exactly M3b's question.
    public string GetGenericTypeParameter(object? genericContext, int index) => "!" + index;

    public string GetGenericMethodParameter(object? genericContext, int index) => "!!" + index;

    // Custom modifiers (`modreq`/`modopt`) are dropped. They matter to overload resolution
    // and not to "what does this construct lower to"; if one ever does, it belongs in the
    // entry that needs it rather than on every line of every entry.
    public string GetModifiedType(string modifier, string unmodifiedType, bool isRequired) => unmodifiedType;

    public string GetPinnedType(string elementType) => elementType + " pinned";

    public string GetFunctionPointerType(MethodSignature<string> signature)
        => $"delegate*<{string.Join(",", signature.ParameterTypes.Append(signature.ReturnType))}>";

    public string GetTypeFromSerializedName(string name) => name;

    public PrimitiveTypeCode GetUnderlyingEnumType(string type) => PrimitiveTypeCode.Int32;

    public bool IsSystemType(string type) => type is "Type" or "System.Type";
}
