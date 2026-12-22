# Spock.Xunit (.NET / NuGet)

Thin xUnit adapter for [`Spock.Trace`](../Spock.Trace/) bridging xUnit tests, `ILogger`, and `System.Diagnostics.ActivitySource` with [`spock trace`](https://github.com/leostera/spock).

- **Scoped one-liner assertions**: `SpockAssert.Conforms` and `SpockAssert.ConformsAsync` automatically dispose listeners and verify conformance when the test body completes (without masking exceptions thrown inside the test).
- **Zero-annotation production code**: capture traces from standard `ILogger` / `ILoggerFactory` or `ActivitySource` (parallel-safe via `AsyncLocal`), or record explicitly with `spock.Init` / `spock.Step`.
- **Strict coverage by default**: `RequireAllActions = true`, `RequireAllFields = true`, and `MaxStutters = 0`. Opt out with `Partial = true` or `Fields = false`.
- **xUnit integration**: optional `ITestOutputHelper` logging and `SpockCoverageFixture` for class/collection-wide coverage gates.

## Install

```sh
dotnet add package Spock.Xunit --version 0.15.0
```

Requires the `spock` CLI on `PATH` or configured via `SPOCK_BIN` / `SpockRecorderOptions.SpockBin`.

## Usage

### 1. With standard `ILogger` (zero Spock import in prod code)

```csharp
using Spock.Trace;
using Spock.Xunit;
using Xunit;
using Xunit.Abstractions;

public class WarehouseTests(ITestOutputHelper output)
{
    [Fact]
    public void WarehouseConforms()
    {
        SpockAssert.Conforms("spec/stock_ledger.spock", "conserved", spock =>
        {
            var ledger = new StockLedger(2, spock.CreateLogger<StockLedger>());
            ledger.Reserve();
            ledger.Cancel();
        }, output: output);
    }
}
```

### 2. With `System.Diagnostics.ActivitySource` (parallel-safe)

```csharp
await SpockAssert.ConformsAsync("spec/stock_ledger.spock", "conserved", async spock =>
{
    var ledger = new TracedStockLedger(2);
    await ledger.ReserveAsync();
    await ledger.CancelAsync();
}, new SpockRecorderOptions { ActivitySources = ["StockLedger"] }, output);
```

### 3. Partial opt-out, action-only mode, and pre-seeded `InitState`

```csharp
// Partial scenario opt-out
SpockAssert.Conforms(SpecPath, "conserved", spock => { ... }, new SpockRecorderOptions { Partial = true });

// Action-only mode (emits {} states and disables RequireAllFields)
SpockAssert.Conforms(SpecPath, "conserved", spock => { ... }, new SpockRecorderOptions { Fields = false });

// Pre-seed initial state for systems that only emit transition events
SpockAssert.Conforms(SpecPath, "conserved", spock => { ... }, new SpockRecorderOptions
{
    InitState = new { free = 2, held = 0 },
});
```

## Example

See [`examples/stock_ledger`](examples/stock_ledger/) for a standalone runnable xUnit project with both passing tests and intentionally failing examples:

```sh
cd examples/stock_ledger
dotnet test --disable-build-servers
SPOCK_FAILING_EXAMPLES=1 dotnet test --filter "FullyQualifiedName~FailingExamplesTests" --disable-build-servers
```
