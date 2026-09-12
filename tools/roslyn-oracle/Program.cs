// The parser oracle: Roslyn's reading of an expression, as JSON, one line per expression.
//
// Usage:
//     dotnet run --project tools/roslyn-oracle -- <corpus file> [output file]
//
// The corpus is one expression per line, `#` for a comment (the shape
// difftest/tools/harvest_expressions.py writes). The output is JSON Lines: one object per
// expression, holding the syntax tree as (kind, span, children) and any diagnostics Roslyn
// produced. A Rust test in crates/csharp-expr diffs our AST against it.
//
// Two deliberate choices:
//
//   * `ParseExpression`, not `ParseText`. We parse expressions, not compilation units, and
//     feeding a watch expression to the full parser is what makes netcoredbg answer
//     "error CS1519: Invalid token '' in class, struct, or interface member declaration" —
//     a compiler's message about a synthesised snippet, not a debugger's message about a
//     watch. Recorded as netcoredbg#240's neighbour.
//   * Spans are converted to UTF-8 byte offsets. Roslyn counts UTF-16 code units, Rust
//     counts bytes, and `nc-evalnotenglish` asks about identifiers where the two differ.
//     Converting here, once, keeps the Rust side free of the question.

using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

if (args.Length < 1)
{
    Console.Error.WriteLine("usage: roslyn-oracle [--constants] <corpus file> [output file]");
    return 2;
}

// `--constants` asks a different question of the same corpus shape: not what Roslyn
// *parses* an expression into, but what it *binds* it to — type, folded constant value,
// and diagnostic. See Constants.cs for why that needs a compilation and not a tree.
if (args[0] == "--constants")
{
    if (args.Length < 2)
    {
        Console.Error.WriteLine("usage: roslyn-oracle --constants <corpus file> [output file]");
        return 2;
    }
    return RoslynOracle.Constants.Run(args[1], args.Length > 2 ? args[2] : null);
}

string corpusPath = args[0];
string? outputPath = args.Length > 1 ? args[1] : null;

if (!File.Exists(corpusPath))
{
    Console.Error.WriteLine($"no corpus at {corpusPath}");
    return 2;
}

var expressions = File.ReadAllLines(corpusPath)
    .Where(line => line.Length > 0 && !line.StartsWith('#'))
    .ToList();

var options = new CSharpParseOptions(LanguageVersion.Latest, DocumentationMode.None, SourceCodeKind.Regular);

using var output = outputPath is null
    ? Console.Out
    : new StreamWriter(outputPath, false, new UTF8Encoding(false)) { NewLine = "\n" };

var jsonOut = new JsonSerializerOptions
{
    WriteIndented = false,
    Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
};

int failed = 0;
foreach (string expression in expressions)
{
    ExpressionSyntax syntax = SyntaxFactory.ParseExpression(expression, options: options, consumeFullText: true);

    var diagnostics = new JsonArray();
    foreach (Diagnostic d in syntax.GetDiagnostics())
    {
        diagnostics.Add(new JsonObject
        {
            ["id"] = d.Id,
            ["severity"] = d.Severity.ToString(),
            ["message"] = d.GetMessage(),
            ["start"] = Utf8Offset(expression, d.Location.SourceSpan.Start),
            ["end"] = Utf8Offset(expression, d.Location.SourceSpan.End),
        });
    }
    if (diagnostics.Count > 0)
    {
        failed++;
    }

    var record = new JsonObject
    {
        ["expression"] = expression,
        ["canonical"] = RoslynOracle.Canonical.Render(syntax),
        ["tree"] = Node(syntax, expression),
        ["diagnostics"] = diagnostics,
    };

    // Relaxed escaping, so a quote in an expression stays a quote in the file instead of
    // becoming a \u escape: the corpus is full of string literals, and the Rust side reads
    // this file with a small hand-written reader that should not need a \u decoder.
    output.WriteLine(record.ToJsonString(jsonOut));
}

Console.Error.WriteLine($"{expressions.Count} expressions, {failed} with diagnostics");
return 0;

// The tree, reduced to what a differential test can compare: the kind, the span, the text
// of a token-bearing node, and the children. Trivia is dropped — whitespace is exactly what
// the corpus varies on purpose (`twoDimInt[ 1, 1 ]`), and a span already records it.
static JsonObject Node(SyntaxNode node, string text)
{
    var children = new JsonArray();
    foreach (SyntaxNode child in node.ChildNodes())
    {
        children.Add(Node(child, text));
    }

    var result = new JsonObject
    {
        ["kind"] = node.Kind().ToString(),
        ["start"] = Utf8Offset(text, node.Span.Start),
        ["end"] = Utf8Offset(text, node.Span.End),
    };

    // Leaf-ish nodes carry the token text, which is what identifies an identifier or the
    // value of a literal. A node with children does not need it: its children carry it.
    if (children.Count == 0)
    {
        result["text"] = node.ToString();
    }
    else
    {
        // an invocation's name, a member access's name, a binary operator: the token that
        // is not part of any child node
        var ownTokens = node.ChildTokens()
            .Where(t => !t.IsKind(SyntaxKind.None) && t.Span.Length > 0)
            .Select(t => t.ToString())
            .ToList();
        if (ownTokens.Count > 0)
        {
            var tokens = new JsonArray();
            foreach (string t in ownTokens)
            {
                tokens.Add(t);
            }
            result["tokens"] = tokens;
        }
        result["children"] = children;
    }

    return result;
}

// Roslyn's offsets are UTF-16 code units; Rust's spans are UTF-8 bytes.
static int Utf8Offset(string text, int utf16Offset)
{
    if (utf16Offset <= 0)
    {
        return 0;
    }
    if (utf16Offset >= text.Length)
    {
        return Encoding.UTF8.GetByteCount(text);
    }
    return Encoding.UTF8.GetByteCount(text.AsSpan(0, utf16Offset));
}
