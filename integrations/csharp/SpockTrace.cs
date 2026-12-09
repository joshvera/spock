using System.Diagnostics;
using System.Text;
using System.Text.Json;

namespace Spock.Integrations.CSharp;

/// <summary>
/// The verdict <c>spock trace</c> already computed. This is the CLI report, not a second check.
/// A <see cref="Matches"/> result is one finite run: it is not an all-runs or liveness proof.
/// </summary>
public abstract record TraceVerdict
{
    public sealed record Matches : TraceVerdict;

    public sealed record Diverges(int Line) : TraceVerdict;

    public sealed record InvariantViolation(string Name, int Line) : TraceVerdict;

    public sealed record StepPropertyViolation(string Name, int Line) : TraceVerdict;

    public sealed record CoverageMiss : TraceVerdict;

    public sealed record CheckerError(string Message) : TraceVerdict;
}

public sealed class TraceProtocolException : Exception
{
    public TraceProtocolException(string message) : base(message) { }
}

/// <summary>
/// Runs the frozen <c>spock trace</c> CLI on one sealed NDJSON trace. No shell.
/// </summary>
public static class SpockTrace
{
    public const string Conserved = "conserved";

    /// <summary>
    /// 0.13.0 <c>spock trace</c> has no <c>--no-cache</c> flag. Passing it after the
    /// subcommand exits 2. Passing it before the subcommand is a suite option, so
    /// <c>trace</c> is read as a path and the process exits 150. Trace loading does
    /// not use the check cache, so the flag is omitted rather than invented.
    /// </summary>
    public static async Task<TraceVerdict> CheckAsync(
        string specPath,
        string model,
        string ndjson,
        CancellationToken cancel = default)
    {
        var binary = Environment.GetEnvironmentVariable("SPOCK_BIN") ?? "spock";
        if (!File.Exists(specPath))
            throw new FileNotFoundException("spock spec not found", specPath);

        var info = new ProcessStartInfo
        {
            FileName = binary,
            UseShellExecute = false,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardInputEncoding = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false),
            StandardOutputEncoding = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false),
            StandardErrorEncoding = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false),
        };
        info.ArgumentList.Add("trace");
        info.ArgumentList.Add(Path.GetFullPath(specPath));
        info.ArgumentList.Add("-");
        info.ArgumentList.Add("--model");
        info.ArgumentList.Add(model);
        info.ArgumentList.Add("--json");

        using var process = new Process { StartInfo = info };
        if (!process.Start())
            throw new InvalidOperationException("spock did not start");

        // This recipe sends three small records; drain both pipes while writing stdin.
        var stdoutTask = process.StandardOutput.ReadToEndAsync();
        var stderrTask = process.StandardError.ReadToEndAsync();
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancel);
        timeout.CancelAfter(TimeSpan.FromSeconds(20));
        try
        {
            await process.StandardInput.WriteAsync(ndjson.AsMemory(), timeout.Token);
            await process.StandardInput.FlushAsync(timeout.Token);
            process.StandardInput.Close();
            await process.WaitForExitAsync(timeout.Token);
            return ParseReport(model, process.ExitCode, await stdoutTask, await stderrTask);
        }
        catch (OperationCanceledException) when (!cancel.IsCancellationRequested)
        {
            throw new TimeoutException("spock trace exceeded 20s");
        }
        finally
        {
            if (!process.HasExited)
                Kill(process);
            await process.WaitForExitAsync();
            await Task.WhenAll(stdoutTask, stderrTask);
        }
    }

    static void Kill(Process process)
    {
        try
        {
            process.Kill(entireProcessTree: true);
        }
        catch (InvalidOperationException)
        {
            // Already exited.
        }
    }

    static TraceVerdict ParseReport(string model, int exitCode, string stdout, string stderr)
    {
        JsonDocument doc;
        try
        {
            doc = JsonDocument.Parse(stdout);
        }
        catch (JsonException ex)
        {
            throw Protocol(exitCode, stdout, stderr, $"stdout is not a JSON report ({ex.Message})");
        }

        using (doc)
        {
            try
            {
                return ParseDocument(model, exitCode, doc, stdout, stderr);
            }
            catch (TraceProtocolException)
            {
                throw;
            }
            catch (Exception ex) when (ex is KeyNotFoundException or InvalidOperationException or FormatException)
            {
                throw Protocol(exitCode, stdout, stderr, $"report is missing a required field ({ex.Message})");
            }
        }
    }

    static TraceVerdict ParseDocument(
        string model,
        int exitCode,
        JsonDocument doc,
        string stdout,
        string stderr)
    {
        var root = doc.RootElement;
        var version = root.GetProperty("version").GetInt32();
        if (version != 1)
            throw Protocol(exitCode, stdout, stderr, $"report version is {version}, not 1");

        var reported = root.GetProperty("model").GetString();
        if (reported != model)
            throw Protocol(exitCode, stdout, stderr, $"report model is {reported ?? "<missing>"}, not {model}");

        var outcome = root.GetProperty("outcome");
        var kind = outcome.GetProperty("kind").GetString()
            ?? throw Protocol(exitCode, stdout, stderr, "outcome.kind is missing");
        var verdict = kind switch
        {
            "matches" => (TraceVerdict)new TraceVerdict.Matches(),
            "diverges" => new TraceVerdict.Diverges(outcome.GetProperty("line").GetInt32()),
            "invariant" => new TraceVerdict.InvariantViolation(RequiredName(outcome), outcome.GetProperty("line").GetInt32()),
            "step_property" => new TraceVerdict.StepPropertyViolation(RequiredName(outcome), outcome.GetProperty("line").GetInt32()),
            "coverage" => new TraceVerdict.CoverageMiss(),
            "error" => new TraceVerdict.CheckerError(outcome.GetProperty("message").GetString() ?? ""),
            _ => throw Protocol(exitCode, stdout, stderr, $"unknown outcome.kind {kind}"),
        };

        var expected = ExitCode(verdict);
        if (exitCode != expected)
            throw Protocol(exitCode, stdout, stderr, $"exit {exitCode} disagrees with {kind}, which exits {expected}");
        var states = root.GetProperty("states").GetInt32();
        var matched = root.GetProperty("matched").GetInt32();
        if (states < 0 || matched < 0 || matched > states)
            throw Protocol(exitCode, stdout, stderr, "invalid state counters");
        if (verdict is TraceVerdict.Matches && (states == 0 || matched != states))
            throw Protocol(exitCode, stdout, stderr, "match did not cover the complete finite trace");
        return verdict;
    }

    static string RequiredName(JsonElement outcome)
    {
        var name = outcome.GetProperty("name").GetString();
        if (string.IsNullOrEmpty(name))
            throw new InvalidOperationException("outcome.name is missing");
        return name;
    }

    static int ExitCode(TraceVerdict verdict) => verdict switch
    {
        TraceVerdict.Matches => 0,
        TraceVerdict.InvariantViolation => 12,
        TraceVerdict.StepPropertyViolation => 13,
        TraceVerdict.Diverges => 14,
        TraceVerdict.CoverageMiss => 16,
        TraceVerdict.CheckerError => 150,
        _ => throw new InvalidOperationException($"no exit code for {verdict}"),
    };

    static TraceProtocolException Protocol(int exitCode, string stdout, string stderr, string why) =>
        new($"spock trace protocol error: {why}{Environment.NewLine}exit {exitCode}{Environment.NewLine}stdout: {Bound(stdout)}{Environment.NewLine}stderr: {Bound(stderr)}");

    static string Bound(string text)
    {
        const int max = 800;
        var trimmed = text.Trim();
        return trimmed.Length <= max ? trimmed : trimmed[..max] + "…";
    }
}
