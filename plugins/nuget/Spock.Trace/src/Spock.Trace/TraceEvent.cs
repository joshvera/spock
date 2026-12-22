namespace Spock.Trace;

/// <summary>
/// Kind of observation recorded into a <see cref="SpockTrace"/>.
/// </summary>
public enum TraceEventKind
{
    Init,
    Step,
    Observe,
}

/// <summary>
/// A single trace observation produced by a log mapper, activity mapper, or hook.
/// </summary>
public sealed record TraceEvent(
    TraceEventKind Kind,
    string? Action,
    object? State,
    IReadOnlyList<object?>? Args = null)
{
    public static TraceEvent Init(object? state = null) =>
        new(TraceEventKind.Init, null, state, null);

    public static TraceEvent Step(string action, object? state = null, IReadOnlyList<object?>? args = null)
    {
        if (string.IsNullOrEmpty(action))
        {
            throw new ArgumentException("Spock.Trace: action name must not be empty.", nameof(action));
        }
        return new(TraceEventKind.Step, action, state, args);
    }

    public static TraceEvent Observe(object? state = null) =>
        new(TraceEventKind.Observe, null, state, null);
}
