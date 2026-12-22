using System.Diagnostics;
using Microsoft.Extensions.Logging;

namespace StockLedgerExample;

/// <summary>
/// Production stock ledger with ZERO Spock dependency.
/// Emits standard <see cref="ILogger"/> structured logs and/or <see cref="ActivitySource"/> spans.
/// </summary>
public sealed class StockLedger
{
    public const string ActivitySourceName = "StockLedgerExample.StockLedger";
    private static readonly ActivitySource Source = new(ActivitySourceName);

    private readonly ILogger? _logger;
    public int Free { get; private set; }
    public int Held { get; private set; }

    public StockLedger(int initialFree, ILogger? logger = null)
    {
        _logger = logger;
        Free = initialFree;
        Held = 0;

        _logger?.LogInformation("init {free} {held}", Free, Held);
        using var act = Source.StartActivity("init");
        act?.SetTag("free", Free);
        act?.SetTag("held", Held);
    }

    public void Reserve()
    {
        Free--;
        Held++;

        _logger?.LogInformation("reserve {free} {held}", Free, Held);
        using var act = Source.StartActivity("reserve");
        act?.SetTag("free", Free);
        act?.SetTag("held", Held);
    }

    public void Cancel()
    {
        Free++;
        Held--;

        _logger?.LogInformation("cancel {free} {held}", Free, Held);
        using var act = Source.StartActivity("cancel");
        act?.SetTag("free", Free);
        act?.SetTag("held", Held);
    }

    /// <summary>
    /// Intentionally buggy cancel that forgets to return the unit to <see cref="Free"/>.
    /// </summary>
    public void CancelBuggy()
    {
        Held--;

        _logger?.LogInformation("cancel {free} {held}", Free, Held);
        using var act = Source.StartActivity("cancel");
        act?.SetTag("free", Free);
        act?.SetTag("held", Held);
    }
}
