using Spock.Trace;

namespace Spock.Xunit;

/// <summary>
/// Reusable xUnit <c>IClassFixture</c> or <c>ICollectionFixture</c> that aggregates
/// <see cref="TraceReport"/> coverage across tests in a class or collection.
/// </summary>
public sealed class SpockCoverageFixture
{
    public CoverageTracker Tracker { get; } = new();

    /// <summary>
    /// Returns a copy of <paramref name="options"/> wired to record coverage into <see cref="Tracker"/>.
    /// </summary>
    public SpockRecorderOptions WithCoverage(SpockRecorderOptions? options = null) =>
        (options ?? new SpockRecorderOptions()) with { Coverage = Tracker };

    /// <summary>
    /// Asserts that accumulated coverage satisfies <paramref name="requirement"/>.
    /// </summary>
    public void AssertCoverage(CoverageRequirement requirement) =>
        Tracker.AssertCoverage(requirement);
}
