// The *evaluation* oracle, as distinct from the parse oracle in Program.cs.
//
// M1's parser oracle asked Roslyn what an expression **is**. This one asks what it
// **means**: the type C# gives it, the value C# folds it to when every operand is a
// constant, and the diagnostic C# reports when the operator does not apply. Those three
// answers are the whole specification of the primitive evaluation M1 left behind, and
// getting them from Roslyn rather than from the C# standard by hand is what makes the
// Rust side's corpus test a diff instead of an assertion.
//
// Why a compilation and not just a syntax tree: constant folding is a *semantic*
// question. `1u + 1` is `long` (binary numeric promotion), `-(byte)1` is `int` (unary
// promotion), `-1ul` is an error (CS0023, there is no signed 64-bit type wide enough),
// and none of that is visible in a syntax tree. Only a bound tree knows.
//
// A corpus line is one expression. A `#$ <statements>` line sets the prelude for every
// line after it — locals, so an expression over a typed local (`-sbyteUnary`, `u + 1`)
// can be asked about too; a bare `#$` clears it. Those cases have no constant value, and
// their *type* and *diagnostics* are exactly the part that is hard to get right by hand.
//
// The prelude is a *preceding* line rather than a separator on the same line because the
// corpus's whole point is an operator grid, and that grid contains `|` and `||`: any
// in-line separator is an operator this corpus deliberately tests.

using System.Globalization;
using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace RoslynOracle;

public static class Constants
{
    public static int Run(string corpusPath, string? outputPath)
    {
        if (!File.Exists(corpusPath))
        {
            Console.Error.WriteLine($"no corpus at {corpusPath}");
            return 2;
        }

        var cases = new List<(string Prelude, string Expression)>();
        var declarations = new StringBuilder();
        string prelude = "";
        foreach (string line in File.ReadAllLines(corpusPath))
        {
            // `#!` is a declaration shared by every case: a type the corpus needs and a
            // method body cannot declare. `#$` sets the prelude for the lines that follow,
            // and a bare `#$` clears it. Both are still comments to anything else reading
            // the file.
            if (line.StartsWith("#!"))
            {
                declarations.AppendLine(line[2..]);
                continue;
            }
            if (line.StartsWith("#$"))
            {
                prelude = line[2..].Trim();
                continue;
            }
            if (line.Length == 0 || line.StartsWith('#'))
            {
                continue;
            }
            cases.Add((prelude, line));
        }
        string shared = declarations.ToString();

        using TextWriter output = outputPath is null
            ? Console.Out
            : new StreamWriter(outputPath, false, new UTF8Encoding(false)) { NewLine = "\n" };

        var jsonOut = new JsonSerializerOptions
        {
            WriteIndented = false,
            Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
        };

        var references = ReferenceAssemblies();
        int constants = 0;
        int errors = 0;

        foreach ((string casePrelude, string expression) in cases)
        {
            JsonObject record = Bind(shared, casePrelude, expression, references);
            if (record["constant"] is not null)
            {
                constants++;
            }
            if (((JsonArray)record["diagnostics"]!).Count > 0)
            {
                errors++;
            }
            output.WriteLine(record.ToJsonString(jsonOut));
        }

        Console.Error.WriteLine(
            $"{cases.Count} cases, {constants} folded to a constant, {errors} with diagnostics");
        return 0;
    }

    /// <summary>
    /// Bind one expression and report its type, its constant value if it has one, and the
    /// diagnostics the compiler produced for it.
    /// </summary>
    private static JsonObject Bind(string shared, string prelude, string expression, List<MetadataReference> references, bool recurse = true)
    {
        // The marker makes the expression findable in the bound tree without guessing at
        // node positions: it is the initialiser of the one local named `__hexdbg`.
        //
        // `object` rather than `var`, because an expression whose type is a lambda or a
        // method group has no type for `var` to take and we would rather see Roslyn's own
        // diagnostic about it than a second, misleading one about inference.
        string source = $$"""
            #pragma warning disable 219, 168
            class __Oracle
            {
                static void __Probe()
                {
                    {{prelude}}
                    object __hexdbg = ({{expression}});
                }
            }
            {{shared}}
            """;

        var parseOptions = new CSharpParseOptions(LanguageVersion.Latest, DocumentationMode.None);
        SyntaxTree tree = CSharpSyntaxTree.ParseText(SourceText.From(source), parseOptions);
        var compilation = CSharpCompilation.Create(
            "hexdbg_oracle",
            new[] { tree },
            references,
            // Unsafe, so `sizeof` over a non-predefined type is a question we can ask
            // rather than one the compiler refuses on context grounds.
            new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary, allowUnsafe: true));

        SemanticModel model = compilation.GetSemanticModel(tree);

        ExpressionSyntax? probe = tree.GetRoot()
            .DescendantNodes()
            .OfType<VariableDeclaratorSyntax>()
            .Where(v => v.Identifier.ValueText == "__hexdbg")
            .Select(v => v.Initializer?.Value)
            .FirstOrDefault();

        var record = new JsonObject
        {
            ["prelude"] = prelude,
            ["expression"] = expression,
        };

        var diagnostics = new JsonArray();
        // Only the diagnostics inside the probe's own span: a prelude that does not compile
        // is a corpus bug and should be loud, but it is a different bug from the one under
        // test, so it is reported separately rather than mixed in.
        TextSpan probeSpan = probe?.Span ?? default;
        var preludeProblems = new JsonArray();
        foreach (Diagnostic d in compilation.GetDiagnostics())
        {
            if (d.Severity != DiagnosticSeverity.Error)
            {
                continue;
            }
            var entry = new JsonObject { ["id"] = d.Id, ["message"] = d.GetMessage(CultureInfo.InvariantCulture) };
            if (probe is not null && probeSpan.Contains(d.Location.SourceSpan.Start))
            {
                diagnostics.Add(entry);
            }
            else
            {
                preludeProblems.Add(entry);
            }
        }
        record["diagnostics"] = diagnostics;
        if (preludeProblems.Count > 0)
        {
            record["preludeErrors"] = preludeProblems;
        }

        if (probe is null)
        {
            record["type"] = null;
            record["constant"] = null;
            return record;
        }

        // The *strict* parenthesised expression is what we wrapped; unwrap it, or every
        // type reads as whatever the parentheses gave and every span is one too wide.
        ExpressionSyntax inner = probe is ParenthesizedExpressionSyntax paren ? paren.Expression : probe;

        TypeInfo typeInfo = model.GetTypeInfo(inner);
        ITypeSymbol? type = typeInfo.Type;
        record["type"] = type is null ? null : type.ToDisplayString(SymbolDisplayFormat.MinimallyQualifiedFormat);

        Optional<object?> constant = model.GetConstantValue(inner);
        record["constant"] = constant.HasValue ? RenderConstant(constant.Value) : null;

        // The same expression folded in an `unchecked` context.
        //
        // This is not a curiosity, it is the answer the debugger actually needs. A C#
        // *constant expression* is checked whether or not it says so, which is why Roslyn
        // answers `2147483647 + 1` with CS0220 and `(byte)300` with CS0221. A watch
        // expression is not a constant expression: the same text in ordinary code is
        // unchecked arithmetic and evaluates to -2147483648 and 44. So the engine follows
        // this column where the two disagree, and the corpus test can tell a deliberate
        // divergence from Roslyn's *constant* rules apart from a wrong answer.
        if (recurse)
        {
            record["uncheckedConstant"] = UncheckedFold(shared, prelude, expression, references);
        }

        return record;
    }

    /// <summary>
    /// Fold the expression again inside `unchecked(...)`, and report the value if it has
    /// one. Null when it does not fold there either — an operand that is not a constant,
    /// or a genuine error such as division by a literal zero, which `unchecked` does not
    /// make legal.
    /// </summary>
    private static JsonObject? UncheckedFold(string shared, string prelude, string expression, List<MetadataReference> references)
    {
        JsonObject again = Bind(shared, prelude, $"unchecked({expression})", references, recurse: false);
        // Detached from the record it was built in: a JsonNode may have only one parent.
        return again["constant"]?.DeepClone() as JsonObject;
    }

    /// <summary>
    /// A constant, rendered so that two implementations can be compared as text without
    /// either of them losing information in the rendering.
    ///
    /// The rules that matter: a `char` is its code point, because a rendered character is
    /// ambiguous with a one-character string; a `float`/`double` is round-tripped, because
    /// the shortest form that reads back to the same bits is the only one that does not
    /// silently accept a wrong value; a `decimal` keeps its trailing zeros, because its
    /// *scale* is part of the value (`1.0m + 2.00m` is `3.00`, not `3`) and a comparison
    /// that drops them is a comparison that cannot fail on the one thing decimal is for.
    /// </summary>
    private static JsonObject? RenderConstant(object? value)
    {
        if (value is null)
        {
            // A constant that IS null: `null`, or `(string)null`. Distinct from
            // "not a constant", which is a JSON null for the whole object.
            return new JsonObject { ["kind"] = "null", ["text"] = "null" };
        }

        return value switch
        {
            bool b => Node("bool", b ? "true" : "false"),
            char c => Node("char", ((int)c).ToString(CultureInfo.InvariantCulture)),
            sbyte v => Node("sbyte", v.ToString(CultureInfo.InvariantCulture)),
            byte v => Node("byte", v.ToString(CultureInfo.InvariantCulture)),
            short v => Node("short", v.ToString(CultureInfo.InvariantCulture)),
            ushort v => Node("ushort", v.ToString(CultureInfo.InvariantCulture)),
            int v => Node("int", v.ToString(CultureInfo.InvariantCulture)),
            uint v => Node("uint", v.ToString(CultureInfo.InvariantCulture)),
            long v => Node("long", v.ToString(CultureInfo.InvariantCulture)),
            ulong v => Node("ulong", v.ToString(CultureInfo.InvariantCulture)),
            float v => Node("float", Roundtrip(v)),
            double v => Node("double", Roundtrip(v)),
            decimal v => Node("decimal", v.ToString(CultureInfo.InvariantCulture)),
            string s => Node("string", s),
            _ => Node(value.GetType().Name, Convert.ToString(value, CultureInfo.InvariantCulture) ?? ""),
        };

        static JsonObject Node(string kind, string text) => new() { ["kind"] = kind, ["text"] = text };
    }

    private static string Roundtrip(double v)
    {
        if (double.IsNaN(v)) return "NaN";
        if (double.IsPositiveInfinity(v)) return "Infinity";
        if (double.IsNegativeInfinity(v)) return "-Infinity";
        return v.ToString("R", CultureInfo.InvariantCulture);
    }

    private static string Roundtrip(float v)
    {
        if (float.IsNaN(v)) return "NaN";
        if (float.IsPositiveInfinity(v)) return "Infinity";
        if (float.IsNegativeInfinity(v)) return "-Infinity";
        return v.ToString("R", CultureInfo.InvariantCulture);
    }

    /// <summary>
    /// The reference assemblies to bind against: whatever this tool is running on. The
    /// oracle's answers are pinned by being committed next to the corpus, so the exact
    /// corelib matters only for reproducing the file, not for running the Rust test.
    /// </summary>
    private static List<MetadataReference> ReferenceAssemblies()
    {
        string dir = Path.GetDirectoryName(typeof(object).Assembly.Location)!;
        var refs = new List<MetadataReference>();
        foreach (string name in new[] { "System.Private.CoreLib.dll", "System.Runtime.dll", "System.Console.dll" })
        {
            string path = Path.Combine(dir, name);
            if (File.Exists(path))
            {
                refs.Add(MetadataReference.CreateFromFile(path));
            }
        }
        return refs;
    }
}
