# Spock.Trace (.NET / NuGet)

Shared .NET 8 core for [`spock trace`](https://github.com/leostera/spock) conformance checking.

- **Zero-annotation production code**: capture traces from standard `System.Diagnostics.ActivitySource` (`ActivityListener`) or `Microsoft.Extensions.Logging.ILogger` / `ILoggerFactory` / `[LoggerMessage]`, with automatic sanitization of non-JSON values (e.g. `EndPoint`, `CancellationToken`, delegates, `NaN`) and `AsyncLocal` parallel-test isolation.
- **Explicit recorder fallback**: thread-safe `SpockRecorder.Init` / `Step` / `Observe` for pure state machines and observer callbacks (MassTransit `IStateObserver`, Akka.NET `FSM`, Orleans `ISiloStatusListener`, etc.).
- **Strict coverage by default**: `RequireAllActions = true`, `RequireAllFields = true`, and `MaxStutters = 0`. Opt out with `Partial = true` or `Fields = false`.
- **Rich failure diagnostics**: multi-line `why:`, `trace:`, and coverage `hint:` reports.

## Install

```sh
dotnet add package Spock.Trace --version 0.15.0
```

Requires the `spock` CLI on `PATH` or configured via `SPOCK_BIN` / `SpockRecorderOptions.SpockBin`.

## Quick Start

### 1. With `ILogger` / `ILoggerFactory`

```csharp
using Spock.Trace;

SpockRecorder.Run("spec/stock_ledger.spock", "conserved", spock =>
{
    var ledger = new StockLedger(2, spock.CreateLogger<StockLedger>());
    ledger.Reserve();
    ledger.Cancel();
});
```

### 2. With `System.Diagnostics.ActivitySource` (parallel-safe)

```csharp
using Spock.Trace;

SpockRecorder.Run("spec/stock_ledger.spock", "conserved", spock =>
{
    var ledger = new TracedStockLedger(2); // emits ActivitySource("StockLedger") spans
    ledger.Reserve();
    ledger.Cancel();
}, new SpockRecorderOptions { ActivitySources = ["StockLedger"] });
```

Pass `ActivityCaptureMode = ActivityCaptureMode.OnStart` when capturing nested OpenTelemetry spans (e.g. MassTransit `receive` wrapping `process`, or Orleans grain lifecycle spans) so transitions are recorded in causal start order instead of LIFO stop order.

### 3. With upstream distributed frameworks (`LogMapper` / `ActivityMapper` + `InitState`)

```csharp
await SpockRecorder.RunAsync("spec/raft.spock", "election", async spock =>
{
    using var loggerFactory = spock.CreateLoggerFactory();
    // Pass loggerFactory to DotNext RaftCluster, Orleans Silo, MassTransit, etc.
}, new SpockRecorderOptions
{
    InitState = new { role = "Follower", term = 0 },
    LogMapper = entry => entry.EventId.Name switch
    {
        "DotNext.Net.Cluster.TransitionToCandidateStateCompleted" =>
            TraceEvent.Step("become_candidate", new { role = "Candidate", term = entry.GetInt64("Term") }),
        "DotNext.Net.Cluster.TransitionToLeaderStateCompleted" =>
            TraceEvent.Step("become_leader", new { role = "Leader", term = entry.GetInt64("Term") }),
        _ => null,
    },
});
```
