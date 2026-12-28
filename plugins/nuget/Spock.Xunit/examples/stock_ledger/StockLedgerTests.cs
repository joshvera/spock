using Spock.Trace;
using Spock.Xunit;
using Xunit;
using Xunit.Abstractions;

namespace StockLedgerExample;

public sealed class StockLedgerTests(ITestOutputHelper output)
{
    internal static readonly string SpecPath = Path.Combine(AppContext.BaseDirectory, "spec", "stock_ledger.spock");

    private sealed record Snapshot(int Free, int Held);

    [Fact]
    public void LedgerConformsViaILogger()
    {
        SpockAssert.Conforms(SpecPath, "conserved", spock =>
        {
            var ledger = new StockLedger(2, spock.CreateLogger<StockLedger>());
            ledger.Reserve();
            ledger.Cancel();
        }, output: output);
    }

    [Fact]
    public async Task LedgerConformsViaActivitySourceAsync()
    {
        await SpockAssert.ConformsAsync(SpecPath, "conserved", async spock =>
        {
            var ledger = new StockLedger(2);
            await Task.Yield();
            ledger.Reserve();
            await Task.Yield();
            ledger.Cancel();
        }, new SpockRecorderOptions
        {
            ActivitySources = [StockLedger.ActivitySourceName],
        }, output);
    }

    [Fact]
    public void LedgerPartialOptOutPasses()
    {
        SpockAssert.Conforms(SpecPath, "conserved", spock =>
        {
            var ledger = new StockLedger(2, spock.CreateLogger<StockLedger>());
            ledger.Reserve();
        }, new SpockRecorderOptions { Partial = true }, output);
    }

    [Fact]
    public void LedgerActionOnlyModePasses()
    {
        SpockAssert.Conforms(SpecPath, "conserved", spock =>
        {
            var ledger = new StockLedger(2, spock.CreateLogger<StockLedger>());
            ledger.Reserve();
            ledger.Cancel();
        }, new SpockRecorderOptions { Fields = false }, output);
    }

    [Fact]
    public void LedgerConformsViaExplicitRecordsAndInitState()
    {
        SpockAssert.Conforms(SpecPath, "conserved", spock =>
        {
            spock.Step("reserve", new Snapshot(1, 1));
            spock.Step("cancel", new Snapshot(2, 0));
        }, new SpockRecorderOptions { InitState = new Snapshot(2, 0) }, output);
    }
}
