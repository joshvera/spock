namespace Spock.Trace;

public sealed record CoverageRequirement
{
    public bool RequireAllActions { get; init; }
    public IReadOnlyList<string> RequireActions { get; init; } = Array.Empty<string>();
    public bool RequireAllFields { get; init; }
    public IReadOnlyList<string> RequireFields { get; init; } = Array.Empty<string>();
    public int? MaxStutters { get; init; }
}

public sealed record CoverageResult(
    bool Ok,
    IReadOnlyList<string> MissingActions,
    IReadOnlyList<string> MissingFields,
    int Stutters,
    string Message);

/// <summary>
/// Thread-safe suite-level coverage tracker aggregating matching <see cref="TraceReport"/>s across tests.
/// </summary>
public sealed class CoverageTracker
{
    private readonly object _gate = new();
    private int _traces;
    private int _lines;
    private int _stutters;
    private readonly HashSet<string> _actions = new(StringComparer.Ordinal);
    private readonly HashSet<string> _leafActions = new(StringComparer.Ordinal);
    private readonly HashSet<string> _fields = new(StringComparer.Ordinal);
    private readonly HashSet<string> _specFields = new(StringComparer.Ordinal);

    public int Traces
    {
        get { lock (_gate) { return _traces; } }
    }

    public int Lines
    {
        get { lock (_gate) { return _lines; } }
    }

    public void Record(TraceReport report)
    {
        ArgumentNullException.ThrowIfNull(report);
        lock (_gate)
        {
            _traces++;
            _lines += report.States;
            if (report.Coverage is null) return;
            _stutters += report.Coverage.Stutters;
            foreach (var a in report.Coverage.Actions) _actions.Add(a);
            foreach (var a in report.Coverage.LeafActions) _leafActions.Add(a);
            foreach (var f in report.Coverage.ObservedFields) _fields.Add(f);
            foreach (var f in report.Coverage.SpecFields) _specFields.Add(f);
        }
    }

    public CoverageResult Check(CoverageRequirement req)
    {
        ArgumentNullException.ThrowIfNull(req);
        HashSet<string> actions;
        HashSet<string> leafActions;
        HashSet<string> fields;
        HashSet<string> specFields;
        int stutters;
        lock (_gate)
        {
            actions = new HashSet<string>(_actions, StringComparer.Ordinal);
            leafActions = new HashSet<string>(_leafActions, StringComparer.Ordinal);
            fields = new HashSet<string>(_fields, StringComparer.Ordinal);
            specFields = new HashSet<string>(_specFields, StringComparer.Ordinal);
            stutters = _stutters;
        }

        var missingActions = new SortedSet<string>(StringComparer.Ordinal);
        if (req.RequireAllActions)
        {
            foreach (var a in leafActions)
            {
                if (!actions.Contains(a)) missingActions.Add(a);
            }
        }
        foreach (var wanted in req.RequireActions)
        {
            var suffix = "::" + wanted;
            if (!actions.Contains(wanted) && !actions.Any(a => a.EndsWith(suffix, StringComparison.Ordinal)))
            {
                missingActions.Add(wanted);
            }
        }

        var missingFields = new SortedSet<string>(StringComparer.Ordinal);
        if (req.RequireAllFields)
        {
            foreach (var f in specFields)
            {
                if (!fields.Contains(f)) missingFields.Add(f);
            }
        }
        foreach (var wanted in req.RequireFields)
        {
            if (fields.Contains(wanted)) continue;
            var prefix = wanted + ".";
            var leaves = specFields.Where(f => f.StartsWith(prefix, StringComparison.Ordinal)).ToList();
            if (leaves.Count == 0 || !leaves.All(fields.Contains))
            {
                missingFields.Add(wanted);
            }
        }

        var problems = new List<string>();
        if (missingActions.Count > 0)
            problems.Add($"missing actions: {string.Join(", ", missingActions)}");
        if (missingFields.Count > 0)
            problems.Add($"missing fields: {string.Join(", ", missingFields)}");
        if (req.MaxStutters is int max && stutters > max)
            problems.Add($"stutters {stutters} exceeded maxStutters {max}");

        if (problems.Count == 0)
        {
            return new CoverageResult(
                true,
                Array.Empty<string>(),
                Array.Empty<string>(),
                stutters,
                $"spock coverage ok ({actions.Count}/{leafActions.Count} actions, {fields.Count}/{specFields.Count} fields, {stutters} stutters)");
        }
        return new CoverageResult(
            false,
            missingActions.ToList(),
            missingFields.ToList(),
            stutters,
            $"spock coverage failed: {string.Join("; ", problems)}");
    }

    public void AssertCoverage(CoverageRequirement req)
    {
        var result = Check(req);
        if (!result.Ok)
        {
            throw new SpockConformanceException(result.Message, null);
        }
    }

    public void Reset()
    {
        lock (_gate)
        {
            _traces = 0;
            _lines = 0;
            _stutters = 0;
            _actions.Clear();
            _leafActions.Clear();
            _fields.Clear();
            _specFields.Clear();
        }
    }
}
