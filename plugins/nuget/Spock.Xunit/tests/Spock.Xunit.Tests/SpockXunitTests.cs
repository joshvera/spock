using System.Diagnostics;
using Microsoft.Extensions.Logging;
using Spock.Trace;
using Spock.Xunit;
using Xunit;
using Xunit.Abstractions;

namespace Spock.Xunit.Tests;

public sealed class SpockXunitTests(ITestOutputHelper output, SpockCoverageFixture coverageFixture)
    : IClassFixture<SpockCoverageFixture>
{
    private static readonly string SpecPath = Path.GetFullPath(
        Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", "..", "..", "..", "..", "examples", "stock_ledger.spock"));

    private static readonly ActivitySource WarehouseSource = new("Spock.Xunit.Tests.Warehouse");

    private sealed class Warehouse
    {
        private readonly ILogger? _logger;
        public int Free { get; private set; }
        public int Held { get; private set; }

        public Warehouse(int initialFree, ILogger? logger = null, bool emitActivity = false)
        {
            _logger = logger;
            Free = initialFree;
            Held = 0;
            _logger?.LogInformation("init {free} {held}", Free, Held);
            if (emitActivity)
            {
                using var a = WarehouseSource.StartActivity("init");
                a?.SetTag("free", Free);
                a?.SetTag("held", Held);
            }
        }

        public object Snapshot() => new { free = Free, held = Held };

        public void Reserve(bool emitActivity = false)
        {
            Free--;
            Held++;
            _logger?.LogInformation("reserve {free} {held}", Free, Held);
            if (emitActivity)
            {
                using var a = WarehouseSource.StartActivity("reserve");
                a?.SetTag("free", Free);
                a?.SetTag("held", Held);
            }
        }

        public void Cancel(bool dropCredit = false, bool emitActivity = false)
        {
            Held--;
            if (!dropCredit) Free++;
            _logger?.LogInformation("cancel {free} {held}", Free, Held);
            if (emitActivity)
            {
                using var a = WarehouseSource.StartActivity("cancel");
                a?.SetTag("free", Free);
                a?.SetTag("held", Held);
            }
        }
    }

    [Fact]
    public void HealthyRunConformsViaLogger()
    {
        var report = SpockAssert.Conforms(SpecPath, "conserved", spock =>
        {
            var w = new Warehouse(2, spock.CreateLogger<Warehouse>());
            w.Reserve();
            w.Cancel();
        }, coverageFixture.WithCoverage(), output);

        Assert.True(report.Matches);
        Assert.Equal(3, report.Matched);
        Assert.Equal(3, report.States);
        SpockAssert.Coverage(coverageFixture.Tracker, new CoverageRequirement
        {
            RequireAllActions = true,
            RequireAllFields = true,
            MaxStutters = 0,
        }, output);
    }

    [Fact]
    public async Task HealthyRunConformsViaActivitySourceAsync()
    {
        var report = await SpockAssert.ConformsAsync(SpecPath, "conserved", async spock =>
        {
            var w = new Warehouse(2, emitActivity: true);
            await Task.Yield();
            w.Reserve(emitActivity: true);
            await Task.Yield();
            w.Cancel(emitActivity: true);
        }, new SpockRecorderOptions { ActivitySources = [WarehouseSource.Name] }, output);

        Assert.True(report.Matches);
        Assert.Equal(3, report.Matched);
    }

    [Fact]
    public void ExplicitTraceConformsWithStrictDefaults()
    {
        var w = new Warehouse(2);
        var trace = new SpockTrace(w.Snapshot());
        w.Reserve();
        trace.Step("reserve", w.Snapshot());
        w.Cancel();
        trace.Step("cancel", w.Snapshot());

        var report = SpockAssert.Conforms(trace, SpecPath, new SpockCheckOptions { Model = "conserved" }, output);
        Assert.True(report.Matches);
        Assert.Equal(3, report.Matched);
    }

    [Fact]
    public void DroppedCreditDivergesWithRichDiagnostics()
    {
        var ex = Assert.Throws<SpockConformanceException>(() =>
            SpockAssert.Conforms(SpecPath, "conserved", spock =>
            {
                var w = new Warehouse(2, spock.CreateLogger<Warehouse>());
                w.Reserve();
                w.Cancel(dropCredit: true);
            }, output: output));

        Assert.NotNull(ex.Report);
        Assert.Equal(SpockChecker.ExitDiverges, ex.Report!.ExitCode);
        Assert.Equal("diverges", ex.Report.Outcome.Kind);
        Assert.Equal(3, ex.Report.Outcome.Line);
        Assert.Equal(2, ex.Report.Matched);
        Assert.Contains("why:", ex.Message);
        Assert.Contains("free: spec expects 2, observed 1", ex.Message);
        Assert.Contains("trace:", ex.Message);
        Assert.Contains("diverges here", ex.Message);
    }

    [Fact]
    public void LostUnitExpectDoesNotMaskInvariantViolation()
    {
        var ex = Assert.Throws<SpockConformanceException>(() =>
            SpockAssert.Conforms(SpecPath, "lost_unit", spock =>
            {
                var w = new Warehouse(2, spock.CreateLogger<Warehouse>());
                w.Reserve();
                w.Cancel(dropCredit: true);
            }, output: output));

        Assert.NotNull(ex.Report);
        Assert.Equal(SpockChecker.ExitInvariant, ex.Report!.ExitCode);
        Assert.Equal("invariant", ex.Report.Outcome.Kind);
        Assert.Equal(3, ex.Report.Outcome.Line);
        Assert.Contains("violates invariant State::conservation", ex.Message);
        Assert.Contains("<-- invariant violated", ex.Message);
    }

    [Fact]
    public void StrictCoverageGateRejectsPartialRunAndAllowsPartialOptOut()
    {
        var ex = Assert.Throws<SpockConformanceException>(() =>
            SpockAssert.Conforms(SpecPath, "conserved", spock =>
            {
                var w = new Warehouse(2, spock.CreateLogger<Warehouse>());
                w.Reserve();
            }, output: output));

        Assert.Equal(SpockChecker.ExitCoverage, ex.Report!.ExitCode);
        Assert.Equal("coverage", ex.Report.Outcome.Kind);
        Assert.Contains("hint: pass Partial = true or Fields = false", ex.Message);

        var partial = SpockAssert.Conforms(SpecPath, "conserved", spock =>
        {
            var w = new Warehouse(2, spock.CreateLogger<Warehouse>());
            w.Reserve();
        }, new SpockRecorderOptions { Partial = true }, output);

        Assert.True(partial.Matches);
        Assert.Equal(2, partial.Matched);
    }

    [Fact]
    public void ExpectImperativeStyleAndActionOnlyMode()
    {
        using var spock = SpockAssert.Expect(SpecPath, "conserved", new SpockRecorderOptions { Fields = false });
        spock.Init(new { free = 2, held = 0 });
        spock.Step("reserve", new { free = 1, held = 1 });
        spock.Step("cancel", new { free = 2, held = 0 });

        var report = spock.AssertConforms();
        Assert.True(report.Matches);
    }
}
