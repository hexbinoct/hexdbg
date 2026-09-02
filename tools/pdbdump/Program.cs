// pdbdump: sequence points and async stepping information of every method whose
// Type.Name contains the given text, from a built dll and its portable PDB.
//
//     dotnet run --project tools/pdbdump -c Release -- path/to/App.dll TypeOrMethodName
//
// Written 2026-09-02 to settle where a `using`'s finally and its closing brace map; kept
// because every stepping question starts with "what are the sequence points here".
using System.Reflection.Metadata;
using System.Reflection.Metadata.Ecma335;
using System.Reflection.PortableExecutable;
// usage: pdbdump <dll> <method-name-substring>
var dll = args[0]; var want = args[1];
var pe = new PEReader(File.OpenRead(dll));
var md = pe.GetMetadataReader();
var pdbPath = Path.ChangeExtension(dll, ".pdb");
var pdb = MetadataReaderProvider.FromPortablePdbStream(File.OpenRead(pdbPath)).GetMetadataReader();
foreach (var h in md.MethodDefinitions)
{
    var m = md.GetMethodDefinition(h);
    var type = md.GetTypeDefinition(m.GetDeclaringType());
    var name = md.GetString(type.Name) + "." + md.GetString(m.Name);
    if (!name.Contains(want)) continue;
    Console.WriteLine($"{name} token=0x{MetadataTokens.GetToken(h):X8}");
    var dbg = pdb.GetMethodDebugInformation(h);
    foreach (var sp in dbg.GetSequencePoints())
        Console.WriteLine($"   IL_{sp.Offset:X4} {(sp.IsHidden ? "hidden" : $"{sp.StartLine},{sp.StartColumn}-{sp.EndLine},{sp.EndColumn}")}");
    foreach (var cdiH in pdb.GetCustomDebugInformation(h))
    {
        var cdi = pdb.GetCustomDebugInformation(cdiH);
        var kind = pdb.GetGuid(cdi.Kind);
        var blob = pdb.GetBlobReader(cdi.Value);
        if (kind == new Guid("54FD2AC5-E925-401A-9C2A-F94F171072F8"))
        {
            var catchOffset = blob.ReadUInt32();
            Console.Write($"   async: catchHandler={catchOffset - 1}");
            while (blob.RemainingBytes > 0)
            {
                var y = blob.ReadUInt32(); var r = blob.ReadUInt32(); var rm = blob.ReadCompressedInteger();
                Console.Write($" [yield=IL_{y:X4} resume=IL_{r:X4} method=0x{rm:X}]");
            }
            Console.WriteLine();
        }
        else Console.WriteLine($"   cdi {kind} ({blob.Length} bytes)");
    }
}
