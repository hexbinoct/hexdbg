using System.Collections.Generic;

namespace ExtensionScopes.Imported;

/// <summary>Imported by <c>Program.cs</c>'s <c>using static</c>.</summary>
public static class Shouting
{
    public static string Shout(this List<int> source) => "LOUD " + source.Count;
}

/// <summary>Never imported: <c>numbers.Whisper()</c> compiles nowhere in this program.</summary>
public static class Whispering
{
    public static string Whisper(this List<int> source) => "quiet " + source.Count;
}
