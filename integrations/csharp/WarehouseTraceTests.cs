using Xunit;

namespace Spock.Integrations.CSharp;

/// <summary>
/// The reserve/cancel loop, checked by <c>spock trace</c> against model <c>conserved</c>.
/// Post-states are <see cref="Warehouse.Read"/> after each call. A match is not a proof
/// that every run conforms, or that a liveness property holds.
/// </summary>
public class WarehouseTraceTests
{
    const int Stock = 2;

    static readonly string Spec = Path.Combine(AppContext.BaseDirectory, "stock_ledger.spock");

    // Run this fact alone with SPOCK_DROP_CREDIT=1 to see a red xUnit test.
    [Fact]
    public async Task Cancelling_returns_the_reserved_unit()
    {
        var credit = Environment.GetEnvironmentVariable("SPOCK_DROP_CREDIT") == "1"
            ? CancelCredit.DropCredit
            : CancelCredit.ReturnUnit;
        var attempt = await Observe(new Warehouse(Stock, credit));
        Assert.Equal<TraceVerdict>(new TraceVerdict.Matches(), attempt.Verdict);
    }

    [Fact]
    public async Task Checker_error_is_not_a_dropped_credit_verdict()
    {
        var verdict = await SpockTrace.CheckAsync(Spec, SpockTrace.Conserved, "not JSON\n");
        Assert.IsType<TraceVerdict.CheckerError>(verdict);
    }

    [Fact]
    public async Task Healthy_matches_dropped_credit_is_rejected_repair_matches()
    {
        var healthy = await Observe(new Warehouse(Stock, CancelCredit.ReturnUnit));
        Assert.IsType<TraceVerdict.Matches>(healthy.Verdict);

        var broken = new Warehouse(Stock, CancelCredit.DropCredit);
        var injected = await Observe(broken);
        AssertDroppedCreditRejected(injected.Verdict);

        var repaired = await Observe(new Warehouse(Stock, CancelCredit.ReturnUnit));
        Assert.IsType<TraceVerdict.Matches>(repaired.Verdict);

        Assert.NotSame(healthy.Recorder, injected.Recorder);
        Assert.NotSame(injected.Recorder, repaired.Recorder);
        Assert.Equal(3, healthy.Recorder.Count);
        Assert.Equal(3, injected.Recorder.Count);
        Assert.Equal(3, repaired.Recorder.Count);
        Assert.Equal(healthy.Ndjson, repaired.Ndjson);
        Assert.NotEqual(injected.Ndjson, repaired.Ndjson);
    }

    [Fact]
    public void Attempts_do_not_share_recorders()
    {
        var firstWarehouse = new Warehouse(Stock, CancelCredit.ReturnUnit);
        var secondWarehouse = new Warehouse(Stock, CancelCredit.DropCredit);
        var first = TraceRecorder.Start(firstWarehouse.Read());
        var second = TraceRecorder.Start(secondWarehouse.Read());

        firstWarehouse.Reserve();
        first.Step("reserve", firstWarehouse.Read());
        var sealedText = first.Seal();

        secondWarehouse.Reserve();
        second.Step("reserve", secondWarehouse.Read());
        secondWarehouse.Cancel();
        second.Step("cancel", secondWarehouse.Read());

        Assert.Equal(sealedText, first.Seal());
        Assert.Equal(2, first.Count);
        Assert.Equal(3, second.Count);
        Assert.Throws<InvalidOperationException>(() => first.Step("cancel", firstWarehouse.Read()));
        Assert.NotEqual(sealedText, second.Seal());
    }

    static async Task<Attempt> Observe(Warehouse warehouse)
    {
        var recorder = TraceRecorder.Start(warehouse.Read());
        warehouse.Reserve();
        recorder.Step("reserve", warehouse.Read());
        warehouse.Cancel();
        recorder.Step("cancel", warehouse.Read());
        var ndjson = recorder.Seal();
        var verdict = await SpockTrace.CheckAsync(Spec, SpockTrace.Conserved, ndjson);
        return new Attempt(recorder, ndjson, verdict);
    }

    /// <summary>
    /// The cancel line is the third record. Exit 14 is divergence; exit 12 is an
    /// invariant failure. Any other status, including a usage error, is not this fault.
    /// </summary>
    static void AssertDroppedCreditRejected(TraceVerdict verdict)
    {
        if (verdict is TraceVerdict.Diverges { Line: 3 })
            return;
        if (verdict is TraceVerdict.InvariantViolation { Name: "State::conservation", Line: 3 })
            return;
        Assert.Fail($"dropped-credit cancel must diverge or violate conservation at the cancel line, got {verdict}");
    }

    sealed record Attempt(TraceRecorder Recorder, string Ndjson, TraceVerdict Verdict);
}
