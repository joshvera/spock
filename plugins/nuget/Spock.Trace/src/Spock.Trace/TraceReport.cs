using System.Text;

namespace Spock.Trace;

public sealed record TraceLocation(string File, int Line, int Column);

public sealed record TraceStep(string? Action, string ArgsJson, string StateJson);

public sealed record MatchedStep(int? Line, string? Action, string ArgsJson, string StateJson);

public sealed record TraceDifference(string Path, string SeenJson, string SpecJson);

public sealed record TraceWhy(
    string Kind,
    string? ArgumentsJson,
    TraceStep? Step,
    IReadOnlyList<TraceDifference> Differences);

public sealed record TraceMiss(TraceStep? From, TraceWhy Why);

public sealed record CoverageSummary(
    IReadOnlyList<string> Actions,
    IReadOnlyList<string> LeafActions,
    IReadOnlyList<string> MissingActions,
    IReadOnlyList<string> ObservedFields,
    IReadOnlyList<string> SpecFields,
    IReadOnlyList<string> MissingFields,
    int Stutters);

public sealed record TraceOutcome(
    string Kind,
    int? Line,
    string? Name,
    IReadOnlyList<string> Errors,
    IReadOnlyList<TraceMiss> Misses,
    string? Message,
    TraceLocation? Location);

/// <summary>
/// Validated v1 JSON report returned by <c>spock trace --json</c>.
/// </summary>
public sealed record TraceReport(
    int Version,
    string Spec,
    string? Model,
    string TracePath,
    TraceOutcome Outcome,
    int States,
    int Matched,
    int Most,
    long Generated,
    double Seconds,
    IReadOnlyList<MatchedStep> Behavior,
    CoverageSummary? Coverage,
    int ExitCode)
{
    public bool Matches => Outcome.Kind == "matches" && ExitCode == SpockChecker.ExitMatches;

    /// <summary>
    /// Formats a rich multi-line human-readable diagnostic report with
    /// <c>why:</c>, <c>trace:</c>, and coverage <c>hint:</c> sections.
    /// </summary>
    public string Summary()
    {
        var label = string.IsNullOrEmpty(Model) ? Spec : $"{Spec} (model {Model})";
        var failLine = Outcome.Line ?? 0;

        switch (Outcome.Kind)
        {
            case "matches":
                return $"trace conforms to {label} ({Matched}/{States} states)";

            case "diverges":
            {
                var sb = new StringBuilder();
                sb.Append($"trace diverges from {label} at line {failLine} ({Matched}/{States} states matched)");
                if (Outcome.Misses.Count > 0)
                {
                    sb.Append("\n\n  why:");
                    var count = Math.Min(Outcome.Misses.Count, 5);
                    for (var i = 0; i < count; i++)
                    {
                        var miss = Outcome.Misses[i];
                        switch (miss.Why.Kind)
                        {
                            case "differs":
                            {
                                var act = miss.Why.Step?.Action ?? "init";
                                var parts = miss.Why.Differences
                                    .Select(d => $"{d.Path}: spec expects {d.SpecJson}, observed {d.SeenJson}");
                                sb.Append($"\n    {act} -> {string.Join(", ", parts)}");
                                break;
                            }
                            case "not_enabled":
                            {
                                var from = miss.From?.Action ?? "init";
                                sb.Append($"\n    action is not enabled after {from}");
                                break;
                            }
                            case "arguments":
                                sb.Append($"\n    action enabled only with arguments: {miss.Why.ArgumentsJson ?? "[]"}");
                                break;
                            default:
                                sb.Append($"\n    {miss.Why.Kind}");
                                break;
                        }
                    }
                }
                AppendBehavior(sb, Behavior, failLine, "diverges here");
                return sb.ToString();
            }

            case "invariant":
            {
                var sb = new StringBuilder();
                sb.Append($"trace violates invariant {Outcome.Name} in {label} at line {failLine} ({Matched}/{States} states)");
                AppendBehavior(sb, Behavior, failLine, "invariant violated");
                return sb.ToString();
            }

            case "step_property":
            {
                var sb = new StringBuilder();
                sb.Append($"trace violates step property {Outcome.Name} in {label} at line {failLine} ({Matched}/{States} states)");
                AppendBehavior(sb, Behavior, failLine, "step property violated");
                return sb.ToString();
            }

            case "coverage":
            {
                var sb = new StringBuilder();
                sb.Append($"trace failed coverage gates for {label} ({Matched}/{States} states matched)\n\n  coverage errors:");
                foreach (var err in Outcome.Errors)
                {
                    sb.Append($"\n    - {err}");
                }
                sb.Append("\n\n  hint: pass Partial = true or Fields = false if a partial scenario is intentional");
                return sb.ToString();
            }

            case "error":
            {
                var loc = Outcome.Location is { } l ? $" ({l.File}:{l.Line}:{l.Column})" : string.Empty;
                return $"spock trace error for {label}{loc}: {Outcome.Message}";
            }

            default:
                return $"spock trace outcome \"{Outcome.Kind}\" (exit {ExitCode})";
        }
    }

    private static void AppendBehavior(StringBuilder sb, IReadOnlyList<MatchedStep> steps, int failLine, string tag)
    {
        if (steps.Count == 0)
        {
            return;
        }
        sb.Append("\n\n  trace:");
        var hasFail = false;
        foreach (var step in steps)
        {
            var ln = step.Line ?? 0;
            var act = step.Action ?? "init";
            var marker = string.Empty;
            if (ln == failLine && failLine > 0)
            {
                hasFail = true;
                marker = $"  <-- {tag}";
            }
            sb.Append($"\n    {ln,2}  {act,-18} {step.StateJson}{marker}");
        }
        if (failLine > 0 && !hasFail)
        {
            sb.Append($"\n    {failLine,2}  x {tag}");
        }
    }
}
