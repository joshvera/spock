namespace Spock.Trace;

/// <summary>
/// Raised when the <c>spock</c> executable cannot be found, times out,
/// or returns malformed CLI JSON. Never represents a model verdict.
/// </summary>
public sealed class SpockProtocolException : Exception
{
    public int? ExitCode { get; }
    public string Stderr { get; }

    public SpockProtocolException(string message, int? exitCode = null, string stderr = "", Exception? innerException = null)
        : base(message, innerException)
    {
        ExitCode = exitCode;
        Stderr = stderr;
    }
}

/// <summary>
/// Raised when <c>spock trace</c> returns a valid non-matching verdict
/// (divergence, invariant/step-property violation, coverage failure, or spec error).
/// </summary>
public sealed class SpockConformanceException : Exception
{
    public TraceReport? Report { get; }

    public SpockConformanceException(string message, TraceReport? report)
        : base(message)
    {
        Report = report;
    }
}
