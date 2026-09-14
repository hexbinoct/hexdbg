// The lowering oracle: what the C# compiler emits for a construct, as IL, offline.
//
// Usage:
//     dotnet run --project tools/lowering-oracle -- --ask 'dict["c"]'
//     dotnet run --project tools/lowering-oracle -- corpus/lowering.txt corpus/lowering.jsonl
//
// WHY THIS EXISTS, and why it is not the same tool as roslyn-oracle. Both are offline
// compiler oracles, but they point in opposite directions in time. roslyn-oracle is
// forensic: it says what Roslyn read an expression as, so a Rust test can diff a tree we
// have already built. This one is predictive: it says what the compiler will have emitted,
// so a binder can be built against the answer instead of discovering it by refusal.
//
// That difference was paid for. M3a learned, by watching the interpreter refuse, that
// `$"{First} {Last}"` lowers to String.Concat while `$"({X},{Y})"` lowers to a
// DefaultInterpolatedStringHandler -- two shapes of the same syntax, found one refusal at a
// time. M4 should be able to ask what `dict["c"]` and `span[i]` lower to before building a
// binder for them, and M5 what a query chain lowers to.
//
// WHAT IT IS NOT. It answers what the compiler EMITS, never what the runtime DOES with it.
// `callvirt Dictionary<string,int>::get_Item(string)` is the whole answer to "what is
// `dict["c"]`"; whether that getter's body is something this interpreter can run is a
// question for the interpreter, and whether it is a placeholder the JIT replaces is a
// question for tools/get_runtime_src.py. Three instruments, three questions.
//
// THE CORPUS, and the one rule to know. Each line is C#. A line that parses as one whole
// expression is spliced in as `var __r = (<line>);`; anything else is spliced in as
// statements, as written. Roslyn decides which, because `new int[] { 1, 2, 3 }` is an
// expression that ends in a brace and a character test got it wrong.
// `#` comments and blank lines are skipped. The context the line is spliced INTO is
// `corpus/prelude.cs` -- every local it may name is declared there, which is why
// `dict["c"]` is a whole corpus entry. Edit the prelude to ask about a shape it cannot
// express; it is a plain compilation unit with a `/*SNIPPET*/` marker.
//
// THE OUTPUT IS COMMITTED (`corpus/lowering.jsonl`), like roslyn-oracle's, so the answers
// are readable on a machine with no .NET SDK. Re-run the tool when the corpus changes, or
// when the pinned runtime moves -- the reference set is this process's own runtime, so the
// answer is attributable to a build the way an oracle's judgement is.

using System.Reflection;
using System.Reflection.Metadata;
using System.Reflection.PortableExecutable;
using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.Emit;

namespace LoweringOracle;

internal static class Program
{
    /// <summary>The type and method in the prelude whose body is the answer.</summary>
    private const string ProbeType = "Probe";
    private const string ProbeMethod = "Run";
    private const string Marker = "/*SNIPPET*/";

    private static int Main(string[] rawArgs)
    {
        var args = new List<string>(rawArgs);

        // Debug, not Release, and this is a decision rather than a default:
        // difftest/corpus/Directory.Build.props builds every corpus program with
        // `Optimize=false`, so Debug IL is the IL the debuggee actually carries. --release
        // asks the other question, which is a fair question and not the default one.
        OptimizationLevel optimization = OptimizationLevel.Debug;
        if (args.Remove("--release"))
        {
            optimization = OptimizationLevel.Release;
        }

        string preludePath = Path.Combine(AppContext.BaseDirectory, "corpus", "prelude.cs");
        int preludeArg = args.IndexOf("--prelude");
        if (preludeArg >= 0 && preludeArg + 1 < args.Count)
        {
            preludePath = args[preludeArg + 1];
            args.RemoveRange(preludeArg, 2);
        }
        if (!File.Exists(preludePath))
        {
            Console.Error.WriteLine($"no prelude at {preludePath}");
            return 2;
        }
        // The marker must be ALONE on its line, and there must be exactly one of it. Both
        // halves were learned immediately: the prelude's own header comment says the word
        // /*SNIPPET*/ while explaining what it is for, so a plain IndexOf found line 1 and
        // every answer came back as the whole probe method, while a plain Replace spliced
        // the snippet into the header comment as well. A line-level marker lets the prelude
        // talk about itself.
        string[] preludeLines = File.ReadAllLines(preludePath);
        int[] markers = preludeLines
            .Select((line, index) => (line, index))
            .Where(x => x.line.Trim() == Marker)
            .Select(x => x.index)
            .ToArray();
        if (markers.Length != 1)
        {
            Console.Error.WriteLine(
                $"{preludePath} has {markers.Length} lines that are exactly {Marker}; it needs one");
            return 2;
        }

        // Everything that is the same for every snippet, computed once: the prelude, the
        // source line the snippet lands on (the marker's own line, since the splice is in
        // place), and the locals the prelude declares all by itself. The last two are what
        // let an answer be one construct's IL instead of the whole probe method's.
        var context = new Context(preludeLines, markers[0], new List<string>());
        context = context with { PreludeLocals = PreludeLocals(context, optimization) };

        var jsonOut = new JsonSerializerOptions
        {
            WriteIndented = false,
            Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
        };

        // `--ask` is the whole point of the tool on a working day: one construct, answered
        // at the terminal, before anything is built for it.
        int askArg = args.IndexOf("--ask");
        if (askArg >= 0)
        {
            if (askArg + 1 >= args.Count)
            {
                Console.Error.WriteLine("usage: lowering-oracle --ask '<snippet>'");
                return 2;
            }
            JsonObject answer = Ask(context, args[askArg + 1], optimization);
            Print(answer);
            return answer["diagnostics"]!.AsArray().Count > 0 ? 1 : 0;
        }

        if (args.Count < 1)
        {
            Console.Error.WriteLine(
                "usage: lowering-oracle [--release] [--prelude FILE] (--ask '<snippet>' | <corpus> [output])");
            return 2;
        }

        string corpusPath = args[0];
        if (!File.Exists(corpusPath))
        {
            Console.Error.WriteLine($"no corpus at {corpusPath}");
            return 2;
        }
        string? outputPath = args.Count > 1 ? args[1] : null;

        var snippets = File.ReadAllLines(corpusPath)
            .Select(line => line.Trim())
            .Where(line => line.Length > 0 && !line.StartsWith('#'))
            .ToList();

        using TextWriter output = outputPath is null
            ? Console.Out
            : new StreamWriter(outputPath, false, new UTF8Encoding(false)) { NewLine = "\n" };

        int failed = 0;
        foreach (string snippet in snippets)
        {
            JsonObject record = Ask(context, snippet, optimization);
            if (record["diagnostics"]!.AsArray().Count > 0)
            {
                failed++;
                Console.Error.WriteLine($"  refused: {snippet}");
                foreach (JsonNode? d in record["diagnostics"]!.AsArray())
                {
                    Console.Error.WriteLine($"           {d!["id"]}: {d["message"]}");
                }
            }
            output.WriteLine(record.ToJsonString(jsonOut));
        }

        Console.Error.WriteLine(
            $"{snippets.Count} snippets, {failed} the compiler refused, " +
            $"{optimization.ToString().ToLowerInvariant()} IL, runtime {Environment.Version}");
        // A snippet the compiler refuses tests the corpus, not the compiler: it means the
        // prelude does not declare what the line names. Worth a non-zero exit so a
        // regenerate that broke the corpus is noticed rather than committed.
        return failed > 0 ? 1 : 0;
    }

    /// <summary>What every snippet is asked against, computed once.</summary>
    private sealed record Context(string[] PreludeLines, int MarkerIndex, List<string> PreludeLocals)
    {
        /// <summary>1-based, the way a sequence point counts.</summary>
        public int SnippetLine => MarkerIndex + 1;

        /// <summary>The prelude with the marker line replaced, so the snippet keeps that line.</summary>
        public string Splice(string statements)
        {
            string[] lines = (string[])PreludeLines.Clone();
            lines[MarkerIndex] = statements;
            return string.Join("\n", lines);
        }
    }

    /// <summary>
    /// The locals the prelude declares on its own, so an answer can report only the ones the
    /// snippet ADDED. That subtraction is not cosmetic: `$"({pt.X},{pt.Y})"` adding a
    /// `DefaultInterpolatedStringHandler` local is the whole M3a finding, and it is invisible
    /// at the end of a list of twenty prelude locals.
    /// </summary>
    private static List<string> PreludeLocals(Context context, OptimizationLevel optimization)
    {
        JsonObject record = Ask(context, ";", optimization);
        return record["locals"] is JsonArray locals
            ? locals.Select(l => l!.GetValue<string>()).ToList()
            : new List<string>();
    }

    private static JsonObject Ask(Context context, string snippet, OptimizationLevel optimization)
    {
        // An expression is bound to a local so it has somewhere to land; statements go in as
        // written. `var` rather than a named type because the whole question is what type
        // the construct produces.
        //
        // Which one a line is, is asked of Roslyn rather than guessed from its last
        // character. The first version of this looked for a trailing `;` or `}` and refused
        // two corpus entries on the spot: `new int[] { 1, 2, 3 }` and `new List<int> { 1, 2 }`
        // are expressions that end in a brace. A parser is standing right there.
        string spliced = IsExpression(snippet) ? $"var __r = ({snippet});" : snippet;

        string source = context.Splice(spliced);

        var tree = CSharpSyntaxTree.ParseText(
            source, new CSharpParseOptions(LanguageVersion.Latest));

        var compilation = CSharpCompilation.Create(
            "lowering",
            new[] { tree },
            References(),
            new CSharpCompilationOptions(
                OutputKind.DynamicallyLinkedLibrary,
                optimizationLevel: optimization,
                allowUnsafe: true,
                // The corpus's own programs are `Nullable=enable`, but a nullable warning
                // here would be noise about the prelude rather than about the snippet.
                nullableContextOptions: NullableContextOptions.Disable));

        var record = new JsonObject { ["snippet"] = snippet };
        var diagnostics = new JsonArray();

        using var peStream = new MemoryStream();
        using var pdbStream = new MemoryStream();
        EmitResult emit = compilation.Emit(
            peStream,
            pdbStream,
            options: new EmitOptions(debugInformationFormat: DebugInformationFormat.PortablePdb));

        foreach (Diagnostic d in emit.Diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error))
        {
            diagnostics.Add(new JsonObject
            {
                ["id"] = d.Id,
                ["message"] = d.GetMessage(),
            });
        }
        record["diagnostics"] = diagnostics;

        if (!emit.Success)
        {
            return record;
        }

        peStream.Position = 0;
        using var peReader = new PEReader(peStream);
        MetadataReader reader = peReader.GetMetadataReader();
        var disassembler = new Disassembler(reader);

        MethodDefinitionHandle probe = FindProbe(reader);
        if (probe.IsNil)
        {
            diagnostics.Add(new JsonObject
            {
                ["id"] = "oracle",
                ["message"] = $"the prelude has no {ProbeType}.{ProbeMethod}",
            });
            return record;
        }

        MethodBodyBlock body = peReader.GetMethodBody(
            reader.GetMethodDefinition(probe).RelativeVirtualAddress);

        List<(int Offset, string Text)> all = disassembler.Instructions(body);

        // The probe method is the prelude plus one line, so most of its IL is setup. Slice
        // it down to the instructions the compiler attributed to the snippet's own source
        // line, which the portable PDB's sequence points say exactly. Offsets are left as
        // they are rather than rebased to zero: a slice that renumbered itself would read
        // like a whole method and quietly lose every branch target that leaves the range.
        (int start, int end) = SnippetRange(pdbStream, probe, context.SnippetLine);
        List<string> instructions = all
            .Where(x => x.Offset >= start && x.Offset < end)
            .Select(x => x.Text)
            .ToList();
        if (instructions.Count == 0)
        {
            // No sequence point matched -- a construct the compiler attributed elsewhere,
            // or a PDB shape not anticipated. Answer with the whole body rather than with
            // nothing, and say which one this is.
            instructions = all.Select(x => x.Text).ToList();
            record["whole_method"] = true;
        }

        List<string> locals = disassembler.Locals(body);
        record["il"] = Array(instructions);
        record["locals"] = Array(Added(context.PreludeLocals, locals));
        record["calls"] = Array(Calls(instructions));

        // What the compiler had to CREATE to lower this: a display class for a captured
        // variable, an iterator or async state machine, `<PrivateImplementationDetails>` for
        // an array initialiser blob. Their existence is half the answer to "what does this
        // lower to" -- a query chain that reports three generated methods is telling you
        // where its real work went -- so each one comes with its own IL.
        record["generated"] = Generated(reader, peReader, disassembler, probe);
        return record;
    }

    /// <summary>
    /// Whether a corpus line is one whole C# expression. Roslyn's answer, not a heuristic.
    /// </summary>
    private static bool IsExpression(string line)
    {
        var syntax = SyntaxFactory.ParseExpression(
            line,
            options: new CSharpParseOptions(LanguageVersion.Latest),
            consumeFullText: true);
        return !syntax.GetDiagnostics().Any();
    }

    /// <summary>
    /// The IL offsets the compiler attributed to one source line: [first, next line's first).
    /// </summary>
    private static (int Start, int End) SnippetRange(
        MemoryStream pdbStream, MethodDefinitionHandle probe, int line)
    {
        pdbStream.Position = 0;
        using MetadataReaderProvider provider = MetadataReaderProvider.FromPortablePdbStream(pdbStream);
        MetadataReader pdb = provider.GetMetadataReader();
        MethodDebugInformation debug = pdb.GetMethodDebugInformation(probe);

        int start = -1;
        foreach (SequencePoint point in debug.GetSequencePoints())
        {
            if (point.IsHidden)
            {
                continue;
            }
            if (point.StartLine == line)
            {
                if (start < 0)
                {
                    start = point.Offset;
                }
            }
            else if (start >= 0)
            {
                return (start, point.Offset);
            }
        }
        return start < 0 ? (0, 0) : (start, int.MaxValue);
    }

    /// <summary>The locals a snippet added, on top of the ones the prelude always declares.</summary>
    private static List<string> Added(List<string> prelude, List<string> all)
    {
        // Only when the prelude's locals really are a prefix. Debug builds allocate slots in
        // declaration order so they always are; if that ever stops being true, reporting the
        // full list is the honest answer rather than a subtraction that no longer means
        // anything.
        if (all.Count < prelude.Count)
        {
            return all;
        }
        for (int i = 0; i < prelude.Count; i++)
        {
            if (all[i] != prelude[i])
            {
                return all;
            }
        }
        return all.GetRange(prelude.Count, all.Count - prelude.Count);
    }

    /// <summary>Distinct call targets, in first-seen order: the one-line answer.</summary>
    private static List<string> Calls(List<string> instructions)
    {
        var calls = new List<string>();
        foreach (string line in instructions)
        {
            int colon = line.IndexOf(": ", StringComparison.Ordinal);
            if (colon < 0)
            {
                continue;
            }
            string text = line[(colon + 2)..];
            foreach (string op in new[] { "call ", "callvirt ", "newobj ", "ldftn ", "ldvirtftn " })
            {
                if (text.StartsWith(op, StringComparison.Ordinal))
                {
                    string target = text[op.Length..];
                    if (!calls.Contains(target))
                    {
                        calls.Add(target);
                    }
                }
            }
        }
        return calls;
    }

    private static MethodDefinitionHandle FindProbe(MetadataReader reader)
    {
        foreach (TypeDefinitionHandle typeHandle in reader.TypeDefinitions)
        {
            TypeDefinition type = reader.GetTypeDefinition(typeHandle);
            if (reader.GetString(type.Name) != ProbeType)
            {
                continue;
            }
            foreach (MethodDefinitionHandle methodHandle in type.GetMethods())
            {
                if (reader.GetString(reader.GetMethodDefinition(methodHandle).Name) == ProbeMethod)
                {
                    return methodHandle;
                }
            }
        }
        return default;
    }

    private static JsonArray Generated(
        MetadataReader reader, PEReader peReader, Disassembler disassembler, MethodDefinitionHandle probe)
    {
        var generated = new JsonArray();
        foreach (TypeDefinitionHandle typeHandle in reader.TypeDefinitions)
        {
            TypeDefinition type = reader.GetTypeDefinition(typeHandle);
            string typeName = reader.GetString(type.Name);
            bool typeIsGenerated = typeName.Contains('<');

            foreach (MethodDefinitionHandle methodHandle in type.GetMethods())
            {
                if (methodHandle == probe)
                {
                    continue;
                }
                MethodDefinition method = reader.GetMethodDefinition(methodHandle);
                string methodName = reader.GetString(method.Name);
                // A compiler-generated name is one C# cannot spell: it has a `<` in it.
                // That is the CLR's own unspeakable-name convention, not a heuristic.
                if (!typeIsGenerated && !methodName.Contains('<'))
                {
                    continue;
                }
                if (method.RelativeVirtualAddress == 0)
                {
                    continue;
                }
                MethodBodyBlock body = peReader.GetMethodBody(method.RelativeVirtualAddress);
                generated.Add(new JsonObject
                {
                    ["member"] = $"{typeName}::{methodName}",
                    ["il"] = Array(disassembler.Instructions(body).Select(x => x.Text)),
                });
            }
        }
        return generated;
    }

    private static JsonArray Array(IEnumerable<string> values)
    {
        var array = new JsonArray();
        foreach (string value in values)
        {
            array.Add(value);
        }
        return array;
    }

    /// <summary>
    /// The reference set is this process's own runtime, which is the point: the IL reported
    /// is the IL for the runtime pinned in tools/runtime_pin.py, the one the corpus's
    /// net10.0 arm executes. A reference pack for some other framework would answer a
    /// question nobody asked.
    /// </summary>
    private static List<MetadataReference> References()
    {
        var trusted = (string?)AppContext.GetData("TRUSTED_PLATFORM_ASSEMBLIES") ?? "";
        var references = new List<MetadataReference>();
        foreach (string path in trusted.Split(Path.PathSeparator))
        {
            if (path.EndsWith(".dll", StringComparison.OrdinalIgnoreCase) && File.Exists(path))
            {
                references.Add(MetadataReference.CreateFromFile(path));
            }
        }
        return references;
    }

    private static void Print(JsonObject record)
    {
        foreach (JsonNode? d in record["diagnostics"]!.AsArray())
        {
            Console.Error.WriteLine($"{d!["id"]}: {d["message"]}");
        }
        if (record["il"] is not JsonArray il)
        {
            return;
        }
        Console.WriteLine(record["snippet"]!.GetValue<string>());
        if (record["locals"] is JsonArray locals && locals.Count > 0)
        {
            Console.WriteLine($"  .locals ({string.Join(", ", locals.Select(l => l!.GetValue<string>()))})");
        }
        foreach (JsonNode? line in il)
        {
            Console.WriteLine("  " + line!.GetValue<string>());
        }
        foreach (JsonNode? g in record["generated"]!.AsArray())
        {
            Console.WriteLine($"  --- {g!["member"]}");
            foreach (JsonNode? line in g["il"]!.AsArray())
            {
                Console.WriteLine("  " + line!.GetValue<string>());
            }
        }
    }
}
