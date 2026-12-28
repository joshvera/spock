using Spock.Xunit;
using Xunit;
using Xunit.Abstractions;

namespace StockLedgerExample;

internal sealed class FailingExampleFactAttribute : FactAttribute
{
    public FailingExampleFactAttribute()
    {
        if (string.IsNullOrEmpty(Environment.GetEnvironmentVariable("SPOCK_FAILING_EXAMPLES")))
        {
            Skip = "Set SPOCK_FAILING_EXAMPLES=1 to run intentionally failing Spock examples";
        }
    }
}

/// <summary>
/// Intentionally failing tests demonstrating Spock's red failure reports for
/// divergence, invariant violations (<c>lost_unit</c>), and strict coverage gates.
/// Run with:
/// <c>SPOCK_FAILING_EXAMPLES=1 dotnet test --filter "FullyQualifiedName~FailingExamplesTests" --disable-build-servers</c>
/// </summary>
public sealed class FailingExamplesTests(ITestOutputHelper output)
{
    [FailingExampleFact]
    public void FailingDivergence()
    {
        SpockAssert.Conforms(StockLedgerTests.SpecPath, "conserved", spock =>
        {
            var ledger = new StockLedger(2, spock.CreateLogger<StockLedger>());
            ledger.Reserve();
            ledger.CancelBuggy();
        }, output: output);
    }

    [FailingExampleFact]
    public void FailingInvariantViolationOnLostUnit()
    {
        SpockAssert.Conforms(StockLedgerTests.SpecPath, "lost_unit", spock =>
        {
            var ledger = new StockLedger(2, spock.CreateLogger<StockLedger>());
            ledger.Reserve();
            ledger.CancelBuggy();
        }, output: output);
    }

    [FailingExampleFact]
    public void FailingStrictCoverageGate()
    {
        SpockAssert.Conforms(StockLedgerTests.SpecPath, "conserved", spock =>
        {
            var ledger = new StockLedger(2, spock.CreateLogger<StockLedger>());
            ledger.Reserve();
        }, output: output);
    }
}
