namespace Spock.Integrations.CSharp;

/// <summary>
/// What a cancellation does with the reserved unit. <see cref="ReturnUnit"/> is the
/// repaired behavior; <see cref="DropCredit"/> is the injected fault.
/// </summary>
public enum CancelCredit
{
    ReturnUnit,
    DropCredit,
}

/// <summary>
/// A copy of the warehouse's own fields at one moment. Recording keeps this copy,
/// not a live reference, so a later mutation cannot rewrite an observation.
/// </summary>
public readonly record struct LedgerView(int Free, int Held);

/// <summary>
/// A warehouse that moves free units into held on reserve, and releases held units
/// on cancel. The next state is whatever these fields are after the call.
/// </summary>
public sealed class Warehouse
{
    readonly CancelCredit cancelCredit;

    public Warehouse(int stock, CancelCredit cancelCredit)
    {
        if (stock < 0)
            throw new ArgumentOutOfRangeException(nameof(stock), stock, "stock cannot be negative");
        Free = stock;
        Held = 0;
        this.cancelCredit = cancelCredit;
    }

    public int Free { get; private set; }

    public int Held { get; private set; }

    /// <summary>The fields as they are now. Call this after the action, not instead of it.</summary>
    public LedgerView Read() => new(Free, Held);

    public void Reserve()
    {
        if (Free <= 0)
            throw new InvalidOperationException("no free units");
        Free--;
        Held++;
    }

    public void Cancel()
    {
        if (Held <= 0)
            throw new InvalidOperationException("no held units");
        Held--;
        if (cancelCredit == CancelCredit.ReturnUnit)
            Free++;
    }
}
