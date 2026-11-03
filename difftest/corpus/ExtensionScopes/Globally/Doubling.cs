namespace ExtensionScopes.Globally;

/// <summary>In scope in every file, through <c>GlobalUsings.cs</c>.</summary>
public static class Doubling
{
    public static int Twice(this int value) => value * 2;
}
