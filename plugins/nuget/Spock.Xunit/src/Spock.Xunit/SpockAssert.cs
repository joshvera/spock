using Spock.Trace;
using Xunit.Abstractions;

namespace Spock.Xunit;

/// <summary>
/// Thin xUnit assertion entry points backed by <see cref="SpockRecorder"/> and <see cref="SpockChecker"/>.
/// Enforces strict coverage defaults (<c>RequireAllActions = true</c>, <c>RequireAllFields = true</c>,
/// <c>MaxStutters = 0</c>) unless <see cref="SpockRecorderOptions.Partial"/> is <c>true</c>
/// or <see cref="SpockRecorderOptions.Fields"/> is <c>false</c>.
/// </summary>
public static class SpockAssert
{
    /// <summary>
    /// Starts a <see cref="SpockRecorder"/> bound to <paramref name="specPath"/> and optional <paramref name="model"/>.
    /// Dispose the recorder and call <see cref="SpockRecorder.AssertConforms"/> at the end of the test,
    /// or prefer <see cref="Conforms(string, string?, Action{SpockRecorder}, SpockRecorderOptions?, ITestOutputHelper?)"/>
    /// for automatic cleanup and verification.
    /// </summary>
    public static SpockRecorder Expect(
        string specPath,
        string? model = null,
        SpockRecorderOptions? options = null) =>
        SpockRecorder.Start(specPath, model, options);

    /// <summary>
    /// Runs <paramref name="testBody"/> with a scoped <see cref="SpockRecorder"/> and asserts conformance
    /// when it finishes without throwing. If <paramref name="testBody"/> throws, listeners are disposed
    /// and the original test exception propagates untouched.
    /// </summary>
    public static TraceReport Conforms(
        string specPath,
        string? model,
        Action<SpockRecorder> testBody,
        SpockRecorderOptions? options = null,
        ITestOutputHelper? output = null)
    {
        ArgumentNullException.ThrowIfNull(testBody);
        using var recorder = SpockRecorder.Start(specPath, model, options);
        testBody(recorder);
        var report = recorder.Check();
        ReportToOutput(output, report);
        if (!report.Matches)
        {
            throw new SpockConformanceException(report.Summary(), report);
        }
        return report;
    }

    /// <summary>
    /// Runs an async <paramref name="testBody"/> with a scoped <see cref="SpockRecorder"/> and asserts conformance
    /// when it finishes without throwing. If <paramref name="testBody"/> throws, listeners are disposed
    /// and the original test exception propagates untouched.
    /// </summary>
    public static async Task<TraceReport> ConformsAsync(
        string specPath,
        string? model,
        Func<SpockRecorder, Task> testBody,
        SpockRecorderOptions? options = null,
        ITestOutputHelper? output = null)
    {
        ArgumentNullException.ThrowIfNull(testBody);
        using var recorder = SpockRecorder.Start(specPath, model, options);
        await testBody(recorder).ConfigureAwait(false);
        var report = recorder.Check();
        ReportToOutput(output, report);
        if (!report.Matches)
        {
            throw new SpockConformanceException(report.Summary(), report);
        }
        return report;
    }

    /// <summary>
    /// Asserts that an explicitly built <see cref="SpockTrace"/> conforms to <paramref name="specPath"/>
    /// using strict coverage defaults unless <see cref="SpockCheckOptions.Partial"/> is <c>true</c>.
    /// </summary>
    public static TraceReport Conforms(
        SpockTrace trace,
        string specPath,
        SpockCheckOptions? options = null,
        ITestOutputHelper? output = null)
    {
        try
        {
            var report = SpockChecker.AssertConforms(trace, specPath, options);
            ReportToOutput(output, report);
            return report;
        }
        catch (SpockConformanceException ex)
        {
            if (ex.Report is not null)
            {
                ReportToOutput(output, ex.Report);
            }
            throw;
        }
    }

    /// <summary>
    /// Asserts suite-level coverage accumulated in <paramref name="tracker"/>.
    /// </summary>
    public static CoverageResult Coverage(
        CoverageTracker tracker,
        CoverageRequirement requirement,
        ITestOutputHelper? output = null)
    {
        ArgumentNullException.ThrowIfNull(tracker);
        var result = tracker.Check(requirement);
        output?.WriteLine(result.Message);
        if (!result.Ok)
        {
            throw new SpockConformanceException(result.Message, null);
        }
        return result;
    }

    private static void ReportToOutput(ITestOutputHelper? output, TraceReport report)
    {
        if (output is null) return;
        output.WriteLine(report.Summary());
    }
}
