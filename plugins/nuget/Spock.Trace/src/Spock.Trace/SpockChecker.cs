using System.Diagnostics;
using System.Text;
using System.Text.Json;

namespace Spock.Trace;

/// <summary>
/// Options configuring a <c>spock trace</c> invocation.
/// </summary>
public sealed record SpockCheckOptions
{
    public string? Model { get; init; }
    public string? Root { get; init; }
    public string? SpockBin { get; init; }
    public int? MaxStates { get; init; }
    public TimeSpan Timeout { get; init; } = TimeSpan.FromSeconds(30);
    public bool RequireAllActions { get; init; }
    public IReadOnlyList<string> RequireActions { get; init; } = Array.Empty<string>();
    public bool RequireAllFields { get; init; }
    public IReadOnlyList<string> RequireFields { get; init; } = Array.Empty<string>();
    public int? MaxStutters { get; init; }
    public CoverageTracker? Coverage { get; init; }

    /// <summary>
    /// When <c>true</c> on <see cref="SpockChecker.AssertConforms"/>, relaxes the strict
    /// default coverage gates (<c>RequireAllActions</c>, <c>RequireAllFields</c>, <c>MaxStutters = 0</c>).
    /// </summary>
    public bool Partial { get; init; }

    /// <summary>
    /// When <c>false</c>, disables <c>RequireAllFields</c> for action-only conformance checks.
    /// Defaults to <c>true</c>.
    /// </summary>
    public bool Fields { get; init; } = true;

    internal SpockCheckOptions WithStrictDefaults()
    {
        if (Partial)
        {
            return this;
        }
        return this with
        {
            RequireAllActions = true,
            RequireAllFields = Fields,
            MaxStutters = MaxStutters ?? 0,
        };
    }
}

/// <summary>
/// Invokes the <c>spock trace --json</c> CLI binary and validates its v1 JSON report.
/// </summary>
public static class SpockChecker
{
    public const int ExitMatches = 0;
    public const int ExitInvariant = 12;
    public const int ExitStepProperty = 13;
    public const int ExitDiverges = 14;
    public const int ExitCoverage = 16;
    public const int ExitCheckerError = 150;
    public const int ExitBudget = 20;

    private static readonly Dictionary<string, int> ExitForKind = new(StringComparer.Ordinal)
    {
        ["matches"] = ExitMatches,
        ["invariant"] = ExitInvariant,
        ["step_property"] = ExitStepProperty,
        ["diverges"] = ExitDiverges,
        ["coverage"] = ExitCoverage,
        ["error"] = ExitCheckerError,
    };

    /// <summary>
    /// Resolves the <c>spock</c> executable: explicit path -&gt; <c>SPOCK_BIN</c> -&gt; <c>PATH</c>.
    /// </summary>
    public static string FindBinary(string? explicitPath = null)
    {
        var candidate = !string.IsNullOrEmpty(explicitPath)
            ? explicitPath
            : Environment.GetEnvironmentVariable("SPOCK_BIN");

        if (!string.IsNullOrEmpty(candidate))
        {
            var full = Path.GetFullPath(candidate);
            if (!File.Exists(full))
            {
                throw new SpockProtocolException($"spock binary not found: {full}");
            }
            return full;
        }

        var exeName = OperatingSystem.IsWindows() ? "spock.exe" : "spock";
        var pathVar = Environment.GetEnvironmentVariable("PATH") ?? string.Empty;
        foreach (var dir in pathVar.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries))
        {
            var full = Path.Combine(dir, exeName);
            if (File.Exists(full))
            {
                return full;
            }
        }
        throw new SpockProtocolException(
            "spock binary not found (install spock-cli, put spock on PATH, or set SPOCK_BIN)");
    }

    /// <summary>
    /// Checks <paramref name="trace"/> against <paramref name="spec"/> without injecting
    /// strict defaults beyond what is set on <paramref name="options"/>.
    /// </summary>
    public static TraceReport Check(SpockTrace trace, string spec, SpockCheckOptions? options = null)
    {
        ArgumentNullException.ThrowIfNull(trace);
        return CheckNdjson(trace.ToNdjson(), spec, options);
    }

    /// <summary>
    /// Checks raw NDJSON lines against <paramref name="spec"/>.
    /// </summary>
    public static TraceReport CheckNdjson(string ndjson, string spec, SpockCheckOptions? options = null)
    {
        if (string.IsNullOrWhiteSpace(ndjson))
        {
            throw new SpockProtocolException("cannot check an empty trace");
        }
        var opts = options ?? new SpockCheckOptions();
        var bin = FindBinary(opts.SpockBin);
        var specPath = Path.GetFullPath(spec);

        var psi = new ProcessStartInfo
        {
            FileName = bin,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            CreateNoWindow = true,
            StandardInputEncoding = new UTF8Encoding(false),
            StandardOutputEncoding = new UTF8Encoding(false),
            StandardErrorEncoding = new UTF8Encoding(false),
        };
        psi.Environment["NO_COLOR"] = "1";

        psi.ArgumentList.Add("trace");
        psi.ArgumentList.Add(specPath);
        psi.ArgumentList.Add("-");
        if (!string.IsNullOrEmpty(opts.Model))
        {
            psi.ArgumentList.Add("--model");
            psi.ArgumentList.Add(opts.Model);
        }
        if (!string.IsNullOrEmpty(opts.Root))
        {
            psi.ArgumentList.Add("--root");
            psi.ArgumentList.Add(Path.GetFullPath(opts.Root));
        }
        if (opts.MaxStates is int maxStates)
        {
            psi.ArgumentList.Add("--max-states");
            psi.ArgumentList.Add(maxStates.ToString());
        }
        if (opts.RequireAllActions) psi.ArgumentList.Add("--require-all-actions");
        if (opts.RequireActions.Count > 0)
        {
            psi.ArgumentList.Add("--require-actions");
            psi.ArgumentList.Add(string.Join(",", opts.RequireActions));
        }
        if (opts.RequireAllFields) psi.ArgumentList.Add("--require-all-fields");
        if (opts.RequireFields.Count > 0)
        {
            psi.ArgumentList.Add("--require-fields");
            psi.ArgumentList.Add(string.Join(",", opts.RequireFields));
        }
        if (opts.MaxStutters is int maxStutters)
        {
            psi.ArgumentList.Add("--max-stutters");
            psi.ArgumentList.Add(maxStutters.ToString());
        }
        psi.ArgumentList.Add("--json");

        using var process = new Process { StartInfo = psi };
        try
        {
            if (!process.Start())
            {
                throw new SpockProtocolException("failed to start spock process");
            }
        }
        catch (Exception ex) when (ex is not SpockProtocolException)
        {
            throw new SpockProtocolException($"failed to start spock process: {ex.Message}", innerException: ex);
        }

        var stdoutTask = process.StandardOutput.ReadToEndAsync();
        var stderrTask = process.StandardError.ReadToEndAsync();

        try
        {
            process.StandardInput.Write(ndjson);
        }
        catch (IOException)
        {
            // Child exited early on a spec or parse error; preserve its JSON report.
        }
        finally
        {
            process.StandardInput.Close();
        }

        var timeout = opts.Timeout > TimeSpan.Zero ? opts.Timeout : TimeSpan.FromSeconds(30);
        var timeoutMs = (int)Math.Min(int.MaxValue, Math.Max(1, timeout.TotalMilliseconds));
        if (!process.WaitForExit(timeoutMs))
        {
            try { process.Kill(entireProcessTree: true); } catch { }
            throw new SpockProtocolException($"spock trace timed out after {timeout.TotalSeconds:0.#}s");
        }

        var stdout = stdoutTask.GetAwaiter().GetResult();
        var stderr = stderrTask.GetAwaiter().GetResult();
        var report = ParseReport(stdout, stderr, process.ExitCode, opts.Model);
        if (report.Matches && opts.Coverage is not null)
        {
            opts.Coverage.Record(report);
        }
        return report;
    }

    /// <summary>
    /// Asserts that <paramref name="trace"/> conforms to <paramref name="spec"/> with strict
    /// coverage defaults (<c>RequireAllActions = true</c>, <c>RequireAllFields = true</c>,
    /// <c>MaxStutters = 0</c>) unless <c>Partial = true</c> or <c>Fields = false</c> is set.
    /// </summary>
    public static TraceReport AssertConforms(SpockTrace trace, string spec, SpockCheckOptions? options = null)
    {
        var effective = (options ?? new SpockCheckOptions()).WithStrictDefaults();
        var report = Check(trace, spec, effective);
        if (!report.Matches)
        {
            throw new SpockConformanceException(report.Summary(), report);
        }
        return report;
    }

    private static TraceReport ParseReport(string stdout, string stderr, int exitCode, string? expectedModel)
    {
        var trimmed = stdout.Trim();
        var errText = stderr.Trim();
        if (string.IsNullOrEmpty(trimmed))
        {
            var suffix = string.IsNullOrEmpty(errText) ? "" : $": {errText}";
            throw new SpockProtocolException(
                $"spock trace exited with status {exitCode} and wrote no JSON report{suffix}",
                exitCode,
                errText);
        }

        JsonDocument doc;
        try
        {
            doc = JsonDocument.Parse(trimmed);
        }
        catch (JsonException ex)
        {
            throw new SpockProtocolException($"spock trace stdout is not valid JSON: {ex.Message}", exitCode, errText, ex);
        }

        using (doc)
        {
            var root = doc.RootElement;
            if (root.ValueKind != JsonValueKind.Object ||
                !root.TryGetProperty("version", out var verEl) || verEl.ValueKind != JsonValueKind.Number ||
                !verEl.TryGetInt32(out var version) || version < 1 || version > 3 ||
                !root.TryGetProperty("outcome", out var outEl) || outEl.ValueKind != JsonValueKind.Object ||
                !outEl.TryGetProperty("kind", out var kindEl) || kindEl.ValueKind != JsonValueKind.String)
            {
                throw new SpockProtocolException("spock trace report missing version 1..3 or outcome.kind", exitCode, errText);
            }

            var rawKind = kindEl.GetString()!;
            var kind = rawKind == "gate_failed" ? "coverage" : rawKind;
            if (!ExitForKind.TryGetValue(kind, out var expectedExit))
            {
                throw new SpockProtocolException($"unknown outcome kind \"{kind}\"", exitCode, errText);
            }
            // A run past --max-states is an error with cause "budget", exit 20.
            if (kind == "error" && outEl.TryGetProperty("cause", out var causeEl)
                && causeEl.ValueKind == JsonValueKind.String && causeEl.GetString() == "budget")
            {
                expectedExit = ExitBudget;
            }

            if (exitCode != expectedExit)
            {
                throw new SpockProtocolException(
                    $"exit {exitCode} disagrees with outcome \"{kind}\" (expected {expectedExit})",
                    exitCode,
                    errText);
            }

            var model = root.TryGetProperty("model", out var modelEl) && modelEl.ValueKind == JsonValueKind.String
                ? modelEl.GetString()
                : null;
            if (!string.IsNullOrEmpty(expectedModel) && kind != "error" && model != expectedModel)
            {
                throw new SpockProtocolException(
                    $"report model \"{model}\" disagrees with requested \"{expectedModel}\"",
                    exitCode,
                    errText);
            }

            int? line = outEl.TryGetProperty("line", out var lineEl) && lineEl.ValueKind == JsonValueKind.Number
                ? lineEl.GetInt32()
                : null;
            string? name = outEl.TryGetProperty("name", out var nameEl) && nameEl.ValueKind == JsonValueKind.String
                ? nameEl.GetString()
                : null;
            string? message = outEl.TryGetProperty("message", out var msgEl) && msgEl.ValueKind == JsonValueKind.String
                ? msgEl.GetString()
                : null;
            var errors = ReadStringArray(outEl, "errors");
            var misses = ReadMisses(outEl);
            var location = ReadLocation(outEl);
            var behavior = ReadBehavior(root);

            CoverageSummary? coverage = null;
            if (root.TryGetProperty("coverage", out var covEl) && covEl.ValueKind == JsonValueKind.Object)
            {
                coverage = new CoverageSummary(
                    ReadStringArray(covEl, "actions"),
                    ReadStringArray(covEl, "leaf_actions"),
                    ReadStringArray(covEl, "missing_actions"),
                    ReadStringArray(covEl, "observed_fields"),
                    ReadStringArray(covEl, "spec_fields"),
                    ReadStringArray(covEl, "missing_fields"),
                    covEl.TryGetProperty("stutters", out var stEl) && stEl.ValueKind == JsonValueKind.Number ? stEl.GetInt32() : 0);
            }

            return new TraceReport(
                version,
                root.TryGetProperty("spec", out var specEl) ? specEl.GetString() ?? "" : "",
                model,
                root.TryGetProperty("trace", out var trEl) ? trEl.GetString() ?? "" : "",
                new TraceOutcome(kind, line, name, errors, misses, message, location),
                root.TryGetProperty("states", out var statesEl) ? statesEl.GetInt32() : 0,
                root.TryGetProperty("matched", out var matchedEl) ? matchedEl.GetInt32() : 0,
                root.TryGetProperty("most", out var mostEl) ? mostEl.GetInt32() : 0,
                root.TryGetProperty("generated", out var genEl) ? genEl.GetInt64() : 0,
                root.TryGetProperty("seconds", out var secEl) ? secEl.GetDouble() : 0.0,
                behavior,
                coverage,
                exitCode);
        }
    }

    private static IReadOnlyList<string> ReadStringArray(JsonElement obj, string prop)
    {
        if (!obj.TryGetProperty(prop, out var arr) || arr.ValueKind != JsonValueKind.Array)
        {
            return Array.Empty<string>();
        }
        var list = new List<string>();
        foreach (var item in arr.EnumerateArray())
        {
            if (item.ValueKind == JsonValueKind.String)
            {
                list.Add(item.GetString()!);
            }
        }
        return list;
    }

    private static TraceLocation? ReadLocation(JsonElement outEl)
    {
        if (!outEl.TryGetProperty("location", out var locEl) || locEl.ValueKind != JsonValueKind.Object)
        {
            return null;
        }
        var file = locEl.TryGetProperty("file", out var f) && f.ValueKind == JsonValueKind.String ? f.GetString()! : "";
        var line = locEl.TryGetProperty("line", out var l) && l.ValueKind == JsonValueKind.Number ? l.GetInt32() : 0;
        var col = locEl.TryGetProperty("column", out var c) && c.ValueKind == JsonValueKind.Number ? c.GetInt32() : 0;
        return new TraceLocation(file, line, col);
    }

    private static TraceStep? ReadStep(JsonElement parent, string prop)
    {
        if (!parent.TryGetProperty(prop, out var el) || el.ValueKind != JsonValueKind.Object)
        {
            return null;
        }
        var action = el.TryGetProperty("action", out var a) && a.ValueKind == JsonValueKind.String ? a.GetString() : null;
        var argsJson = el.TryGetProperty("args", out var args) ? args.GetRawText() : "[]";
        var stateJson = el.TryGetProperty("state", out var st) ? st.GetRawText() : "{}";
        return new TraceStep(action, argsJson, stateJson);
    }

    private static IReadOnlyList<TraceMiss> ReadMisses(JsonElement outEl)
    {
        if (!outEl.TryGetProperty("misses", out var arr) || arr.ValueKind != JsonValueKind.Array)
        {
            return Array.Empty<TraceMiss>();
        }
        var misses = new List<TraceMiss>();
        foreach (var item in arr.EnumerateArray())
        {
            if (item.ValueKind != JsonValueKind.Object) continue;
            var from = ReadStep(item, "from");
            if (!item.TryGetProperty("why", out var whyEl) || whyEl.ValueKind != JsonValueKind.Object)
            {
                continue;
            }
            var whyKind = whyEl.TryGetProperty("kind", out var wk) && wk.ValueKind == JsonValueKind.String ? wk.GetString()! : "";
            var argsJson = whyEl.TryGetProperty("arguments", out var argsEl) ? argsEl.GetRawText() : null;
            var step = ReadStep(whyEl, "step");
            var diffs = new List<TraceDifference>();
            if (whyEl.TryGetProperty("differences", out var diffArr) && diffArr.ValueKind == JsonValueKind.Array)
            {
                foreach (var d in diffArr.EnumerateArray())
                {
                    if (d.ValueKind != JsonValueKind.Object) continue;
                    var path = d.TryGetProperty("path", out var p) && p.ValueKind == JsonValueKind.String ? p.GetString()! : "";
                    var seen = d.TryGetProperty("seen", out var s) ? s.GetRawText() : "null";
                    var spec = d.TryGetProperty("spec", out var sp) ? sp.GetRawText() : "null";
                    diffs.Add(new TraceDifference(path, seen, spec));
                }
            }
            misses.Add(new TraceMiss(from, new TraceWhy(whyKind, argsJson, step, diffs)));
        }
        return misses;
    }

    private static IReadOnlyList<MatchedStep> ReadBehavior(JsonElement root)
    {
        if (!root.TryGetProperty("behavior", out var arr) || arr.ValueKind != JsonValueKind.Array)
        {
            return Array.Empty<MatchedStep>();
        }
        var steps = new List<MatchedStep>();
        foreach (var item in arr.EnumerateArray())
        {
            if (item.ValueKind != JsonValueKind.Object) continue;
            int? line = item.TryGetProperty("line", out var l) && l.ValueKind == JsonValueKind.Number ? l.GetInt32() : null;
            var action = item.TryGetProperty("action", out var a) && a.ValueKind == JsonValueKind.String ? a.GetString() : null;
            var argsJson = item.TryGetProperty("args", out var args) ? args.GetRawText() : "[]";
            var stateJson = item.TryGetProperty("state", out var st) ? st.GetRawText() : "{}";
            steps.Add(new MatchedStep(line, action, argsJson, stateJson));
        }
        return steps;
    }
}
