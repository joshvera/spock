using System.Diagnostics;
using System.Net;
using Microsoft.Extensions.Logging;
using Spock.Trace;
using Xunit;

namespace Spock.Trace.Tests;

public sealed class SpockTraceTests
{
    private static readonly string SpecPath = Path.GetFullPath(
        Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", "..", "..", "..", "..", "examples", "stock_ledger.spock"));

    private static readonly ActivitySource LedgerSource = new("Spock.Trace.Tests.StockLedger");

    private enum SampleRole { Follower, Candidate, Leader }

    private sealed record LedgerState(int Free, int Held);

    private sealed class LoggedLedger
    {
        private readonly ILogger _logger;
        public int Free { get; private set; }
        public int Held { get; private set; }

        public LoggedLedger(int initialFree, ILogger logger)
        {
            _logger = logger;
            Free = initialFree;
            Held = 0;
            _logger.LogInformation("init {free} {held}", Free, Held);
        }

        public void Reserve()
        {
            Free--;
            Held++;
            _logger.LogInformation("reserve {free} {held}", Free, Held);
        }

        public void Cancel(bool dropCredit = false)
        {
            Held--;
            if (!dropCredit) Free++;
            _logger.LogInformation("cancel {free} {held}", Free, Held);
        }
    }

    private sealed class TracedLedger
    {
        public int Free { get; private set; }
        public int Held { get; private set; }

        public TracedLedger(int initialFree)
        {
            Free = initialFree;
            Held = 0;
            using var act = LedgerSource.StartActivity("start");
            act?.SetTag("free", Free);
            act?.SetTag("held", Held);
        }

        public void Reserve()
        {
            Free--;
            Held++;
            using var act = LedgerSource.StartActivity("reserve");
            act?.SetTag("free", Free);
            act?.SetTag("held", Held);
        }

        public void Cancel()
        {
            Free++;
            Held--;
            using var act = LedgerSource.StartActivity("cancel");
            act?.SetTag("free", Free);
            act?.SetTag("held", Held);
        }
    }

    [Fact]
    public void StrictDefaultsPassForFullTrace()
    {
        var tracker = new CoverageTracker();
        var report = SpockRecorder.Run(SpecPath, "conserved", spock =>
        {
            spock.Init(new LedgerState(2, 0));
            spock.Step("reserve", new LedgerState(1, 1));
            spock.Step("cancel", new LedgerState(2, 0));
        }, new SpockRecorderOptions { Coverage = tracker });

        Assert.True(report.Matches);
        Assert.Equal(3, report.Matched);
        Assert.Equal(3, report.States);
        Assert.NotNull(report.Coverage);
        Assert.Equal(0, report.Coverage!.Stutters);
        Assert.Equal(1, tracker.Traces);

        tracker.AssertCoverage(new CoverageRequirement
        {
            RequireAllActions = true,
            RequireAllFields = true,
            MaxStutters = 0,
        });
    }

    [Fact]
    public void StrictDefaultsRejectPartialTraceWithHint()
    {
        var ex = Assert.Throws<SpockConformanceException>(() =>
            SpockRecorder.Run(SpecPath, "conserved", spock =>
            {
                spock.Init(new LedgerState(2, 0));
                spock.Step("reserve", new LedgerState(1, 1));
            }));

        Assert.NotNull(ex.Report);
        Assert.Equal(SpockChecker.ExitCoverage, ex.Report!.ExitCode);
        Assert.Equal("coverage", ex.Report.Outcome.Kind);
        Assert.Contains("coverage errors:", ex.Message);
        Assert.Contains("State::cancel", ex.Message);
        Assert.Contains("hint: pass Partial = true or Fields = false", ex.Message);
    }

    [Fact]
    public void PartialOptOutAllowsIncompleteActionCoverage()
    {
        var report = SpockRecorder.Run(SpecPath, "conserved", spock =>
        {
            spock.Init(new LedgerState(2, 0));
            spock.Step("reserve", new LedgerState(1, 1));
        }, new SpockRecorderOptions { Partial = true });

        Assert.True(report.Matches);
        Assert.Equal(2, report.Matched);
    }

    [Fact]
    public void ActionOnlyModeDisablesFieldRequirements()
    {
        var report = SpockRecorder.Run(SpecPath, "conserved", spock =>
        {
            spock.Init(new { free = 2, held = 0 });
            spock.Step("reserve", new { free = 1, held = 1 });
            spock.Step("cancel", new { free = 2, held = 0 });
        }, new SpockRecorderOptions { Fields = false });

        Assert.True(report.Matches);
        Assert.Equal(3, report.Matched);
    }

    [Fact]
    public void InitStatePreSeedsTraceForTransitionOnlySystems()
    {
        var report = SpockRecorder.Run(SpecPath, "conserved", spock =>
        {
            spock.Step("reserve", new LedgerState(1, 1));
            spock.Step("cancel", new LedgerState(2, 0));
        }, new SpockRecorderOptions { InitState = new LedgerState(2, 0) });

        Assert.True(report.Matches);
        Assert.Equal(3, report.Matched);
    }

    [Fact]
    public void LoggerBridgeCapturesStructuredLogsWithZeroSpockImport()
    {
        var report = SpockRecorder.Run(SpecPath, "conserved", spock =>
        {
            var ledger = new LoggedLedger(2, spock.CreateLogger<LoggedLedger>());
            ledger.Reserve();
            ledger.Cancel();
        });

        Assert.True(report.Matches);
        Assert.Equal(3, report.Matched);
    }

    [Fact]
    public void LoggerBridgeAutoSanitizesNonJsonPropertiesAndEventIds()
    {
        var report = SpockRecorder.Run(SpecPath, "conserved", spock =>
        {
            var logger = spock.CreateLogger("SanitizerTest");
            using var cts = new CancellationTokenSource();
            var endpoint = new IPEndPoint(IPAddress.Loopback, 8080);

            // Non-JSON properties (EndPoint, CancellationToken, Action delegate, NaN) are silently dropped
            logger.LogInformation(
                new EventId(1, "init"),
                "Initialized free={free} held={held} ep={ep} ct={ct} cb={cb} bad={bad}",
                2, 0, endpoint, cts.Token, new Action(() => { }), double.NaN);

            logger.LogInformation(
                new EventId(2, "reserve"),
                "Reserved free={free} held={held}",
                1, 1);

            logger.LogInformation(
                new EventId(3, "cancel"),
                "Canceled free={free} held={held}",
                2, 0);
        });

        Assert.True(report.Matches);
        Assert.Equal(3, report.Matched);
    }

    [Fact]
    public void EnumsSerializeAsStringsForSpockVariantTypes()
    {
        var trace = new SpockTrace(new { role = SampleRole.Follower, term = 0 });
        trace.Step("win", new { role = SampleRole.Leader, term = 1 });
        var ndjson = trace.ToNdjson();
        Assert.Contains("\"role\":\"Follower\"", ndjson);
        Assert.Contains("\"role\":\"Leader\"", ndjson);
    }

    [Fact]
    public void LoggerFactoryAndCustomLogMapperTranslateProseLogs()
    {
        var report = SpockRecorder.Run(SpecPath, "conserved", spock =>
        {
            using var factory = spock.CreateLoggerFactory();
            var logger = factory.CreateLogger("Upstream.Warehouse");
            logger.LogDebug("noisy startup message ignored by mapper");
            logger.LogInformation(new EventId(100, "Warehouse.ReserveCompleted"), "Reserved unit {Free} {Held}", 1, 1);
            logger.LogInformation(new EventId(101, "Warehouse.CancelCompleted"), "Canceled unit {Free} {Held}", 2, 0);
        }, new SpockRecorderOptions
        {
            InitState = new { free = 2, held = 0 },
            LogMapper = entry => entry.EventId.Name switch
            {
                "Warehouse.ReserveCompleted" => TraceEvent.Step("reserve", new { free = entry.GetInt32("Free"), held = entry.GetInt32("Held") }),
                "Warehouse.CancelCompleted" => TraceEvent.Step("cancel", new { free = entry.GetInt32("Free"), held = entry.GetInt32("Held") }),
                _ => null,
            },
        });

        Assert.True(report.Matches);
        Assert.Equal(3, report.Matched);
    }

    [Fact]
    public async Task ActivityListenerCapturesActivitiesAndIsolatesParallelAsyncTests()
    {
        var tasks = Enumerable.Range(0, 8).Select(_ => Task.Run(async () =>
        {
            var report = await SpockRecorder.RunAsync(SpecPath, "conserved", async spock =>
            {
                var ledger = new TracedLedger(2);
                await Task.Yield();
                ledger.Reserve();
                await Task.Yield();
                ledger.Cancel();
            }, new SpockRecorderOptions
            {
                ActivitySources = [LedgerSource.Name],
            });

            Assert.True(report.Matches);
            Assert.Equal(3, report.Matched);
        })).ToArray();

        await Task.WhenAll(tasks);
    }

    [Fact]
    public void ActivityCaptureModeOnStartPreservesCausalOrderForNestedSpans()
    {
        var nestedSource = new ActivitySource("Spock.Trace.Tests.NestedPipeline");
        using var rec = new SpockRecorder(SpecPath, "conserved", new SpockRecorderOptions
        {
            InitState = new { free = 2, held = 0 },
            ActivitySources = [nestedSource.Name],
            ActivityCaptureMode = ActivityCaptureMode.OnStart,
            ActivityMapper = act => act.OperationName switch
            {
                "outer" => TraceEvent.Step("reserve", new { free = 1, held = 1 }),
                "inner" => TraceEvent.Step("cancel", new { free = 2, held = 0 }),
                _ => null,
            },
        });

        using (var outer = nestedSource.StartActivity("outer"))
        {
            using (var inner = nestedSource.StartActivity("inner"))
            {
                // inner stops before outer, yet OnStart preserves outer -> inner causal order
            }
        }

        var report = rec.AssertConforms(SpecPath);
        Assert.True(report.Matches);
        Assert.Equal(3, report.Matched);
    }

    [Fact]
    public void RichDiagnosticsFormatDivergenceAndInvariantFailures()
    {
        var divEx = Assert.Throws<SpockConformanceException>(() =>
            SpockRecorder.Run(SpecPath, "conserved", spock =>
            {
                var ledger = new LoggedLedger(2, spock.CreateLogger<LoggedLedger>());
                ledger.Reserve();
                ledger.Cancel(dropCredit: true);
            }));

        Assert.Equal(SpockChecker.ExitDiverges, divEx.Report!.ExitCode);
        Assert.Contains("at line 3", divEx.Message);
        Assert.Contains("why:", divEx.Message);
        Assert.Contains("free: spec expects 2, observed 1", divEx.Message);
        Assert.Contains("trace:", divEx.Message);
        Assert.Contains("diverges here", divEx.Message);

        var invEx = Assert.Throws<SpockConformanceException>(() =>
            SpockRecorder.Run(SpecPath, "lost_unit", spock =>
            {
                var ledger = new LoggedLedger(2, spock.CreateLogger<LoggedLedger>());
                ledger.Reserve();
                ledger.Cancel(dropCredit: true);
            }));

        Assert.Equal(SpockChecker.ExitInvariant, invEx.Report!.ExitCode);
        Assert.Contains("violates invariant State::conservation", invEx.Message);
        Assert.Contains("<-- invariant violated", invEx.Message);
    }

    [Fact]
    public void BodyExceptionIsNotMaskedByRecorder()
    {
        var ex = Assert.Throws<InvalidOperationException>(() =>
            SpockRecorder.Run(SpecPath, "conserved", _ =>
            {
                throw new InvalidOperationException("boom from test body");
            }));

        Assert.Equal("boom from test body", ex.Message);
    }

    [Fact]
    public void MissingBinaryThrowsProtocolException()
    {
        var trace = new SpockTrace(new { free = 2, held = 0 });
        Assert.Throws<SpockProtocolException>(() =>
            SpockChecker.Check(trace, SpecPath, new SpockCheckOptions
            {
                Model = "conserved",
                SpockBin = "/nonexistent/spock-binary",
            }));
    }
}
