// Roslyn's tree, rendered in the canonical s-expression language that
// crates/csharp-expr/src/canonical.rs also renders into. The two strings are compared by
// a Rust test; where they differ, our parser read the expression differently from the
// compiler, and one of us is wrong.
//
// The rendering rules live in canonical.rs and are mirrored here. Two are load-bearing:
// literals and types render as source text (a literal's value is a place the two sides
// could differ for uninteresting reasons), and nothing is elided, so a dropped subtree
// cannot pass.
//
// The interesting work is ConditionalAccessExpression. Roslyn models `a?.b.c` as
// ConditionalAccess(a, MemberAccess(MemberBinding(b), c)) — the binding stands where the
// receiver would be, and the chain hangs off it. We model the same expression as a member
// access carrying a null-conditional flag. Both are right. Rewriting Roslyn's shape into
// ours is what `WithReceiver` does: it walks down the spine of the WhenNotNull side to the
// binding, and substitutes the receiver there.

using System.Text;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

namespace RoslynOracle;

internal static class Canonical
{
    public static string Render(ExpressionSyntax expr)
    {
        return expr switch
        {
            LiteralExpressionSyntax literal => literal.Token.Text,

            IdentifierNameSyntax identifier => identifier.Identifier.Text,
            GenericNameSyntax generic => generic.Identifier.Text + TypeArguments(generic.TypeArgumentList),
            PredefinedTypeSyntax predefined => predefined.Keyword.Text,
            QualifiedNameSyntax qualified => Compact(qualified),
            AliasQualifiedNameSyntax alias => Compact(alias),
            ThisExpressionSyntax => "this",
            BaseExpressionSyntax => "base",

            MemberAccessExpressionSyntax member =>
                $"(. {Render(member.Expression)} {NameOf(member.Name)})",
            // `nameof(x)` is an invocation of an identifier called nameof, and has to be
            // matched before the general invocation arm or it never matches at all
            InvocationExpressionSyntax { Expression: IdentifierNameSyntax { Identifier.Text: "nameof" } } nameOf =>
                $"(nameof {Render(nameOf.ArgumentList.Arguments[0].Expression)})",
            InvocationExpressionSyntax invocation =>
                $"(call {Render(invocation.Expression)}{Arguments(invocation.ArgumentList.Arguments)})",
            ElementAccessExpressionSyntax element =>
                $"([] {Render(element.Expression)}{Arguments(element.ArgumentList.Arguments)})",

            ConditionalAccessExpressionSyntax conditional =>
                WithReceiver(conditional.WhenNotNull, Render(conditional.Expression)),

            PrefixUnaryExpressionSyntax prefix => $"({PrefixOp(prefix)} {Render(prefix.Operand)})",
            PostfixUnaryExpressionSyntax postfix => $"({PostfixOp(postfix)} {Render(postfix.Operand)})",
            BinaryExpressionSyntax binary when binary.IsKind(SyntaxKind.CoalesceExpression) =>
                $"(?? {Render(binary.Left)} {Render(binary.Right)})",
            BinaryExpressionSyntax binary when binary.IsKind(SyntaxKind.AsExpression) =>
                $"(as {Render(binary.Left)} {Compact(binary.Right)})",
            BinaryExpressionSyntax binary when binary.IsKind(SyntaxKind.IsExpression) =>
                $"(is {Render(binary.Left)} {Compact(binary.Right)})",
            BinaryExpressionSyntax binary =>
                $"({binary.OperatorToken.Text} {Render(binary.Left)} {Render(binary.Right)})",
            ConditionalExpressionSyntax conditional =>
                $"(?: {Render(conditional.Condition)} {Render(conditional.WhenTrue)} {Render(conditional.WhenFalse)})",

            CastExpressionSyntax cast => $"(cast {Compact(cast.Type)} {Render(cast.Expression)})",
            // A bare type after `is` stays the old IsExpression above; everything else is a
            // pattern, rendered by `Pattern` (2026-10-25).
            IsPatternExpressionSyntax isPattern =>
                $"(is {Render(isPattern.Expression)} {Pattern(isPattern.Pattern)})",
            SwitchExpressionSyntax switchExpression =>
                $"(switch {Render(switchExpression.GoverningExpression)}{string.Concat(switchExpression.Arms.Select(a => " " + Arm(a)))})",

            ObjectCreationExpressionSyntax creation => New(creation),
            ImplicitObjectCreationExpressionSyntax implicitCreation =>
                $"(new {Arguments(implicitCreation.ArgumentList.Arguments).TrimStart()})",
            ArrayCreationExpressionSyntax array => ArrayNew(array),
            ImplicitArrayCreationExpressionSyntax implicitArray =>
                $"(new []{Initializer(implicitArray.Initializer)})",

            TypeOfExpressionSyntax typeOf => $"(typeof {Compact(typeOf.Type)})",
            SizeOfExpressionSyntax sizeOf => $"(sizeof {Compact(sizeOf.Type)})",
            DefaultExpressionSyntax def => $"(default {Compact(def.Type)})",
            CheckedExpressionSyntax check =>
                $"({(check.IsKind(SyntaxKind.CheckedExpression) ? "checked" : "unchecked")} {Render(check.Expression)})",

            SimpleLambdaExpressionSyntax lambda =>
                $"(lambda ({lambda.Parameter.Identifier.Text}) {LambdaBody(lambda.Body)})",
            ParenthesizedLambdaExpressionSyntax lambda =>
                $"(lambda ({string.Join(" ", lambda.ParameterList.Parameters.Select(p => p.Identifier.Text))}) {LambdaBody(lambda.Body)})",

            TupleExpressionSyntax tuple =>
                $"(tuple{string.Concat(tuple.Arguments.Select(a => " " + NamedArgument(a)))})",
            InterpolatedStringExpressionSyntax interpolated => Interpolated(interpolated),

            AssignmentExpressionSyntax assignment =>
                $"({AssignmentOp(assignment)} {Render(assignment.Left)} {Render(assignment.Right)})",
            ParenthesizedExpressionSyntax paren => $"(paren {Render(paren.Expression)})",

            // Deliberately not handled: anything outside the grammar csharp-expr claims.
            // Naming the kind beats rendering something plausible.
            _ => $"(unhandled:{expr.Kind()})",
        };
    }

    /// Roslyn hangs a conditional access off a binding; we hang it off the receiver. Walk
    /// down the left spine of `node` to the binding and put `receiver` there.
    private static string WithReceiver(ExpressionSyntax node, string receiver)
    {
        return node switch
        {
            MemberBindingExpressionSyntax binding => $"(?. {receiver} {NameOf(binding.Name)})",
            ElementBindingExpressionSyntax binding =>
                $"(?[] {receiver}{Arguments(binding.ArgumentList.Arguments)})",
            MemberAccessExpressionSyntax member =>
                $"(. {WithReceiver(member.Expression, receiver)} {NameOf(member.Name)})",
            InvocationExpressionSyntax invocation =>
                $"(call {WithReceiver(invocation.Expression, receiver)}{Arguments(invocation.ArgumentList.Arguments)})",
            ElementAccessExpressionSyntax element =>
                $"([] {WithReceiver(element.Expression, receiver)}{Arguments(element.ArgumentList.Arguments)})",
            ConditionalAccessExpressionSyntax conditional =>
                WithReceiver(conditional.WhenNotNull, WithReceiver(conditional.Expression, receiver)),
            _ => Render(node),
        };
    }

    private static string NameOf(SimpleNameSyntax name) =>
        name is GenericNameSyntax generic
            ? generic.Identifier.Text + TypeArguments(generic.TypeArgumentList)
            : name.Identifier.Text;

    private static string TypeArguments(TypeArgumentListSyntax list) =>
        "<" + string.Join(",", list.Arguments.Select(Compact)) + ">";

    private static string Arguments(IEnumerable<ArgumentSyntax> arguments) =>
        string.Concat(arguments.Select(a => " " + NamedArgument(a)));

    private static string NamedArgument(ArgumentSyntax argument)
    {
        var prefix = argument.NameColon is null ? "" : argument.NameColon.Name.Identifier.Text + ":";
        var modifier = argument.RefKindKeyword.IsKind(SyntaxKind.None)
            ? ""
            : argument.RefKindKeyword.Text + " ";
        return prefix + modifier + Render(argument.Expression);
    }

    private static string New(ObjectCreationExpressionSyntax creation)
    {
        var args = creation.ArgumentList is null ? "" : Arguments(creation.ArgumentList.Arguments);
        return $"(new {Compact(creation.Type)}{args}{Initializer(creation.Initializer)})";
    }

    private static string ArrayNew(ArrayCreationExpressionSyntax array)
    {
        var sizes = new StringBuilder();
        foreach (var rank in array.Type.RankSpecifiers)
        {
            foreach (var size in rank.Sizes.Where(s => s is not OmittedArraySizeExpressionSyntax))
            {
                sizes.Append(" size:").Append(Render(size));
            }
        }
        // the element type without its rank specifiers, to match how we model it
        var element = Compact(array.Type.ElementType);
        return $"(new {element}{sizes}{Initializer(array.Initializer)})";
    }

    private static string Initializer(InitializerExpressionSyntax? initializer) =>
        initializer is null
            ? ""
            : string.Concat(initializer.Expressions.Select(e => " init:" + Render(e)));

    /// A pattern (C# 7-11), in the same s-expression language: a constant renders as its
    /// expression, a type as its compact text, and every other kind as a form named for it.
    private static string Pattern(PatternSyntax pattern) => pattern switch
    {
        ConstantPatternSyntax constant => Render(constant.Expression),
        TypePatternSyntax type => Compact(type.Type),
        DeclarationPatternSyntax declaration =>
            $"(decl {Compact(declaration.Type)} {Designation(declaration.Designation)})",
        VarPatternSyntax var => $"(var {Designation(var.Designation)})",
        DiscardPatternSyntax => "discard",
        UnaryPatternSyntax not => $"(not {Pattern(not.Pattern)})",
        BinaryPatternSyntax binary => $"({binary.OperatorToken.Text} {Pattern(binary.Left)} {Pattern(binary.Right)})",
        ParenthesizedPatternSyntax paren => $"(ppat {Pattern(paren.Pattern)})",
        RelationalPatternSyntax relational => $"(rel {relational.OperatorToken.Text} {Render(relational.Expression)})",
        RecursivePatternSyntax recursive => Recursive(recursive),
        ListPatternSyntax list =>
            $"(list{string.Concat(list.Patterns.Select(p => " " + Pattern(p)))}{(list.Designation is null ? "" : " " + Designation(list.Designation))})",
        SlicePatternSyntax slice => slice.Pattern is null ? "(slice)" : $"(slice {Pattern(slice.Pattern)})",
        _ => $"(unhandled:{pattern.Kind()})",
    };

    private static string Designation(VariableDesignationSyntax designation) => designation switch
    {
        SingleVariableDesignationSyntax single => single.Identifier.Text,
        DiscardDesignationSyntax => "_",
        ParenthesizedVariableDesignationSyntax parenthesized =>
            "(" + string.Join(" ", parenthesized.Variables.Select(Designation)) + ")",
        _ => $"(unhandled:{designation.Kind()})",
    };

    private static string Recursive(RecursivePatternSyntax recursive)
    {
        var parts = new StringBuilder("(rec");
        if (recursive.Type is { } type)
        {
            parts.Append(' ').Append(Compact(type));
        }
        if (recursive.PositionalPatternClause is { } positional)
        {
            parts.Append(" (pos").Append(string.Concat(positional.Subpatterns.Select(s => " " + Subpattern(s)))).Append(')');
        }
        if (recursive.PropertyPatternClause is { } properties)
        {
            parts.Append(" (props").Append(string.Concat(properties.Subpatterns.Select(s => " " + Subpattern(s)))).Append(')');
        }
        if (recursive.Designation is { } designation)
        {
            parts.Append(' ').Append(Designation(designation));
        }
        return parts.Append(')').ToString();
    }

    private static string Subpattern(SubpatternSyntax subpattern)
    {
        var name = subpattern.ExpressionColon switch
        {
            NameColonSyntax nameColon => nameColon.Name.Identifier.Text + ":",
            ExpressionColonSyntax expressionColon => Compact(expressionColon.Expression) + ":",
            _ => "",
        };
        return name + Pattern(subpattern.Pattern);
    }

    private static string Arm(SwitchExpressionArmSyntax arm)
    {
        var when = arm.WhenClause is null ? "" : " when:" + Render(arm.WhenClause.Condition);
        return $"(arm {Pattern(arm.Pattern)}{when} {Render(arm.Expression)})";
    }

    private static string LambdaBody(CSharpSyntaxNode body) =>
        body is ExpressionSyntax expression ? Render(expression) : $"(unhandled:{body.Kind()})";

    private static string Interpolated(InterpolatedStringExpressionSyntax interpolated)
    {
        var parts = new StringBuilder("(interp");
        foreach (var content in interpolated.Contents)
        {
            switch (content)
            {
                case InterpolatedStringTextSyntax text:
                    // By length, not content: we hold decoded text and Roslyn holds source.
                    // ValueText resolves backslash escapes but leaves `{{` and `}}` doubled,
                    // so `{{literal}}` measures 11 here and 9 on our side, which is the
                    // grammar corpus finding it. Count what a reader would see.
                    var decoded = text.TextToken.ValueText.Replace("{{", "{").Replace("}}", "}");
                    parts.Append(" text:").Append(decoded.Length);
                    break;
                case InterpolationSyntax hole:
                    parts.Append(" (hole ").Append(Render(hole.Expression));
                    if (hole.AlignmentClause is { } alignment)
                    {
                        parts.Append(" align:").Append(Render(alignment.Value));
                    }
                    if (hole.FormatClause is { } format)
                    {
                        parts.Append(" format:").Append(format.FormatStringToken.ValueText);
                    }
                    parts.Append(')');
                    break;
            }
        }
        return parts.Append(')').ToString();
    }

    private static string PrefixOp(PrefixUnaryExpressionSyntax prefix) => prefix.Kind() switch
    {
        SyntaxKind.UnaryPlusExpression => "u+",
        SyntaxKind.UnaryMinusExpression => "u-",
        SyntaxKind.LogicalNotExpression => "!",
        SyntaxKind.BitwiseNotExpression => "~",
        SyntaxKind.PreIncrementExpression => "pre++",
        SyntaxKind.PreDecrementExpression => "pre--",
        _ => prefix.OperatorToken.Text,
    };

    private static string PostfixOp(PostfixUnaryExpressionSyntax postfix) => postfix.Kind() switch
    {
        SyntaxKind.PostIncrementExpression => "post++",
        SyntaxKind.PostDecrementExpression => "post--",
        _ => postfix.OperatorToken.Text,
    };

    private static string AssignmentOp(AssignmentExpressionSyntax assignment) =>
        assignment.OperatorToken.Text == "=" ? "=" : assignment.OperatorToken.Text;

    /// Source text with whitespace removed, for types.
    private static string Compact(SyntaxNode node) =>
        new string(node.ToString().Where(c => !char.IsWhiteSpace(c)).ToArray());
}
