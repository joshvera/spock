using System.Text.Json;

namespace Spock.Integrations.CSharp;

/// <summary>
/// One attempt's observations. Construct a new recorder per attempt; nothing here is shared.
/// A step's post-state is copied into the line when recorded. <see cref="Seal"/> freezes the
/// text that <c>spock trace</c> will see, so a late step cannot change this attempt or another.
/// </summary>
public sealed class TraceRecorder
{
    readonly List<string> lines = new();
    bool isSealed;

    TraceRecorder(LedgerView initial)
    {
        lines.Add(StateLine(initial));
    }

    public static TraceRecorder Start(LedgerView initial) => new(initial);

    public int Count => lines.Count;

    public void Step(string action, LedgerView observed)
    {
        if (isSealed)
            throw new InvalidOperationException("this attempt's recorder is sealed");
        if (string.IsNullOrEmpty(action))
            throw new ArgumentException("an action needs a name", nameof(action));
        lines.Add(StepLine(action, observed));
    }

    /// <summary>The NDJSON of this attempt, frozen. A second call returns the same text.</summary>
    public string Seal()
    {
        isSealed = true;
        return string.Join('\n', lines) + "\n";
    }

    static string StateLine(LedgerView state) =>
        FormattableString.Invariant($"{{\"state\":{StateJson(state)}}}");

    static string StepLine(string action, LedgerView state)
    {
        var name = JsonSerializer.Serialize(action);
        return FormattableString.Invariant($"{{\"action\":{name},\"args\":[],\"state\":{StateJson(state)}}}");
    }

    static string StateJson(LedgerView state) =>
        FormattableString.Invariant($"{{\"free\":{state.Free},\"held\":{state.Held}}}");
}
