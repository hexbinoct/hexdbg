// IL out. A method body's bytes, rendered as one string per instruction, with every
// metadata token resolved to a name.
//
// THE OPCODE TABLE IS NOT TYPED BY HAND. `System.Reflection.Emit.OpCodes` already holds all
// ~220 of them with their names, operand kinds and sizes, so the table is built by
// reflecting over it once. A hand-written table is a list of ~220 chances to put the wrong
// name on a byte, and a wrong name here is a wrong answer delivered with confidence -- the
// same reasoning that makes tools/gen_cordebug.py generate vtables from the IDL instead of
// transcribing them (NEXT.md hard-won fact 4).
//
// Types and members are spelled the way THIS ENGINE spells them -- `int`, `string`,
// `Dictionary<string,int>` -- not the way ILDasm does (`int32`, `class
// [System.Runtime]System.Collections.Generic.Dictionary`2<string, int32>`). The output is
// read beside hexdbg's own refusal messages and triage notes; one vocabulary for both is
// worth more than matching a disassembler nobody here runs.

using System.Collections.Immutable;
using System.Reflection;
using System.Reflection.Emit;
using System.Reflection.Metadata;
using System.Reflection.Metadata.Ecma335;
using System.Text;

namespace LoweringOracle;

internal sealed class Disassembler
{
    private static readonly Dictionary<int, OpCode> Table = BuildOpCodeTable();

    private readonly MetadataReader _reader;
    private readonly TypeNames _types;

    public Disassembler(MetadataReader reader)
    {
        _reader = reader;
        _types = new TypeNames(reader);
    }

    private static Dictionary<int, OpCode> BuildOpCodeTable()
    {
        var table = new Dictionary<int, OpCode>();
        foreach (FieldInfo field in typeof(OpCodes).GetFields(BindingFlags.Public | BindingFlags.Static))
        {
            if (field.FieldType != typeof(OpCode))
            {
                continue;
            }
            var op = (OpCode)field.GetValue(null)!;
            // Two-byte opcodes carry 0xFE in the high byte (Ceq is 0xFE01), one-byte ones
            // are 0x00..0xFE. `Value` is a signed short, so widen through ushort or Ceq
            // arrives as -510.
            table[(ushort)op.Value] = op;
        }
        return table;
    }

    /// <summary>
    /// Every instruction of a body, as `IL_0000: ldloc.0` style lines, each with the offset
    /// it starts at. The offset is carried separately as well as printed because the caller
    /// slices the body down to one snippet's range, and slicing on a formatted string would
    /// mean parsing back out what we just formatted.
    /// </summary>
    public List<(int Offset, string Text)> Instructions(MethodBodyBlock body)
    {
        ImmutableArray<byte> il = body.GetILContent();
        var lines = new List<(int, string)>();
        int pos = 0;

        while (pos < il.Length)
        {
            int start = pos;
            int key = il[pos++];
            if (key == 0xFE && pos < il.Length)
            {
                key = 0xFE00 | il[pos++];
            }

            if (!Table.TryGetValue(key, out OpCode op))
            {
                // Not reachable for IL a C# compiler emits; said out loud rather than
                // silently skipped, because a silent skip would shift every later offset.
                lines.Add((start, $"IL_{start:x4}: .unknown 0x{key:x2}"));
                break;
            }

            string? operand = Operand(op, il, ref pos);
            lines.Add((start, operand is null
                ? $"IL_{start:x4}: {op.Name}"
                : $"IL_{start:x4}: {op.Name} {operand}"));
        }

        return lines;
    }

    private string? Operand(OpCode op, ImmutableArray<byte> il, ref int pos)
    {
        switch (op.OperandType)
        {
            case OperandType.InlineNone:
                return null;

            case OperandType.ShortInlineI:
                return ((sbyte)il[pos++]).ToString();

            case OperandType.ShortInlineVar:
                return il[pos++].ToString();

            case OperandType.InlineVar:
                return ReadUInt16(il, ref pos).ToString();

            case OperandType.InlineI:
                return ReadInt32(il, ref pos).ToString();

            case OperandType.InlineI8:
                return ReadInt64(il, ref pos).ToString();

            case OperandType.ShortInlineR:
                return BitConverter.Int32BitsToSingle(ReadInt32(il, ref pos))
                    .ToString("R", System.Globalization.CultureInfo.InvariantCulture);

            case OperandType.InlineR:
                return BitConverter.Int64BitsToDouble(ReadInt64(il, ref pos))
                    .ToString("R", System.Globalization.CultureInfo.InvariantCulture);

            case OperandType.ShortInlineBrTarget:
            {
                int delta = (sbyte)il[pos++];
                return $"IL_{pos + delta:x4}";
            }

            case OperandType.InlineBrTarget:
            {
                int delta = ReadInt32(il, ref pos);
                return $"IL_{pos + delta:x4}";
            }

            case OperandType.InlineSwitch:
            {
                int count = ReadInt32(il, ref pos);
                var targets = new int[count];
                for (int i = 0; i < count; i++)
                {
                    targets[i] = ReadInt32(il, ref pos);
                }
                // Every case is relative to the end of the whole switch, which is why the
                // targets are read first and resolved second.
                int after = pos;
                return "(" + string.Join(", ", targets.Select(t => $"IL_{after + t:x4}")) + ")";
            }

            case OperandType.InlineString:
            {
                int token = ReadInt32(il, ref pos);
                string value = _reader.GetUserString(MetadataTokens.UserStringHandle(token));
                return Quote(value);
            }

            case OperandType.InlineMethod:
            case OperandType.InlineField:
            case OperandType.InlineType:
            case OperandType.InlineTok:
            case OperandType.InlineSig:
            {
                int token = ReadInt32(il, ref pos);
                return Member(MetadataTokens.EntityHandle(token));
            }

            default:
                return null;
        }
    }

    /// <summary>The declared type of each local, in slot order. `[]` when there are none.</summary>
    public List<string> Locals(MethodBodyBlock body)
    {
        if (body.LocalSignature.IsNil)
        {
            return new List<string>();
        }
        StandaloneSignature signature = _reader.GetStandaloneSignature(body.LocalSignature);
        return signature.DecodeLocalSignature(_types, null).ToList();
    }

    /// <summary>A token as a readable member: `Dictionary&lt;string,int&gt;::get_Item(string)`.</summary>
    public string Member(EntityHandle handle)
    {
        switch (handle.Kind)
        {
            case HandleKind.MethodDefinition:
            {
                MethodDefinition method = _reader.GetMethodDefinition((MethodDefinitionHandle)handle);
                string owner = _types.OfDefinition(method.GetDeclaringType());
                MethodSignature<string> sig = method.DecodeSignature(_types, null);
                return $"{owner}::{_reader.GetString(method.Name)}({string.Join(",", sig.ParameterTypes)})";
            }

            case HandleKind.MemberReference:
            {
                MemberReference member = _reader.GetMemberReference((MemberReferenceHandle)handle);
                string owner = Parent(member.Parent);
                string name = _reader.GetString(member.Name);
                if (member.GetKind() == MemberReferenceKind.Field)
                {
                    return $"{owner}::{name}";
                }
                MethodSignature<string> sig = member.DecodeMethodSignature(_types, null);
                return $"{owner}::{name}({string.Join(",", sig.ParameterTypes)})";
            }

            case HandleKind.FieldDefinition:
            {
                FieldDefinition field = _reader.GetFieldDefinition((FieldDefinitionHandle)handle);
                return $"{_types.OfDefinition(field.GetDeclaringType())}::{_reader.GetString(field.Name)}";
            }

            case HandleKind.MethodSpecification:
            {
                MethodSpecification spec = _reader.GetMethodSpecification((MethodSpecificationHandle)handle);
                ImmutableArray<string> args = spec.DecodeSignature(_types, null);
                string method = Member(spec.Method);
                // The instantiation goes on the method name, before the parameter list:
                // `Enumerable::Where<Person>(IEnumerable<Person>,Func<Person,bool>)`.
                int paren = method.IndexOf('(');
                string head = paren < 0 ? method : method[..paren];
                string tail = paren < 0 ? "" : method[paren..];
                return $"{head}<{string.Join(",", args)}>{tail}";
            }

            case HandleKind.TypeDefinition:
                return _types.OfDefinition((TypeDefinitionHandle)handle);

            case HandleKind.TypeReference:
                return _types.OfReference((TypeReferenceHandle)handle);

            case HandleKind.TypeSpecification:
                return _reader.GetTypeSpecification((TypeSpecificationHandle)handle).DecodeSignature(_types, null);

            case HandleKind.StandaloneSignature:
            {
                StandaloneSignature signature = _reader.GetStandaloneSignature((StandaloneSignatureHandle)handle);
                MethodSignature<string> sig = signature.DecodeMethodSignature(_types, null);
                return $"calli({string.Join(",", sig.ParameterTypes)})";
            }

            default:
                return handle.Kind.ToString();
        }
    }

    private string Parent(EntityHandle handle) => handle.Kind switch
    {
        HandleKind.TypeReference => _types.OfReference((TypeReferenceHandle)handle),
        HandleKind.TypeDefinition => _types.OfDefinition((TypeDefinitionHandle)handle),
        HandleKind.TypeSpecification =>
            _reader.GetTypeSpecification((TypeSpecificationHandle)handle).DecodeSignature(_types, null),
        HandleKind.ModuleReference => "<module>",
        HandleKind.MethodDefinition => Member(handle),
        _ => handle.Kind.ToString(),
    };

    private static ushort ReadUInt16(ImmutableArray<byte> il, ref int pos)
    {
        ushort value = (ushort)(il[pos] | (il[pos + 1] << 8));
        pos += 2;
        return value;
    }

    private static int ReadInt32(ImmutableArray<byte> il, ref int pos)
    {
        int value = il[pos] | (il[pos + 1] << 8) | (il[pos + 2] << 16) | (il[pos + 3] << 24);
        pos += 4;
        return value;
    }

    private static long ReadInt64(ImmutableArray<byte> il, ref int pos)
    {
        long lo = (uint)ReadInt32(il, ref pos);
        long hi = (uint)ReadInt32(il, ref pos);
        return lo | (hi << 32);
    }

    /// <summary>A string literal as C# spells it, so a `ldstr` reads like its source.</summary>
    private static string Quote(string value)
    {
        var sb = new StringBuilder("\"");
        foreach (char c in value)
        {
            sb.Append(c switch
            {
                '"' => "\\\"",
                '\\' => "\\\\",
                '\n' => "\\n",
                '\r' => "\\r",
                '\t' => "\\t",
                _ => c.ToString(),
            });
        }
        return sb.Append('"').ToString();
    }
}
