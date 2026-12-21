using System.Diagnostics;
using Microsoft.Extensions.Logging;

namespace Spock.Trace;

/// <summary>
/// Configuration for <see cref="SpockRecorder"/>.
/// By default, strict coverage gates are enabled:
/// <c>RequireAllActions = true</c>, <c>RequireAllFields = true</c>, and <c>MaxStutters = 0</c>.
/// Set <see cref="Partial"/> to <c>true</c> or <see cref="Fields"/> to <c>false</c> to opt out.
/// </summary>
public sealed record SpockRecorderOptions
{
    public string? Model { get; init; }
    public string? Root { get; init; }
    public string? SpockBin { get; init; }
    public int? MaxStates { get; init; }
    public TimeSpan Timeout { get; init; } = TimeSpan.FromSeconds(30);

    /// <summary>
    /// Relaxes strict default coverage gates (<c>RequireAllActions</c>, <c>RequireAllFields</c>, <c>MaxStutters = 0</c>)
    /// for intentional partial-scenario tests.
    /// </summary>
    public bool Partial { get; init; }

    /// <summary>
    /// Controls whether state fields are recorded and required.
    /// Set to <c>false</c> for action-only mode (emits <c>{}</c> states and disables <c>RequireAllFields</c>).
    /// </summary>
    public bool Fields { get; init; } = true;

    /// <summary>
    /// Optional initial state pre-seeded before the test runs.
    /// Useful for systems that only emit transition events and never emit an <c>init</c> event.
    /// </summary>
    public object? InitState { get; init; }

    public IReadOnlyList<string> RequireActions { get; init; } = Array.Empty<string>();
    public IReadOnlyList<string> RequireFields { get; init; } = Array.Empty<string>();
    public int? MaxStutters { get; init; }
    public CoverageTracker? Coverage { get; init; }

    /// <summary>
    /// Minimum <see cref="LogLevel"/> captured by <see cref="SpockRecorder.CreateLogger"/> /
    /// <see cref="SpockRecorder.LoggerProvider"/>. Defaults to <see cref="LogLevel.Debug"/>.
    /// </summary>
    public LogLevel MinLogLevel { get; init; } = LogLevel.Debug;

    /// <summary>
    /// Optional custom mapper translating upstream <see cref="SpockLogEntry"/> logs into Spock <see cref="TraceEvent"/>s.
    /// Returning <c>null</c> ignores the log entry.
    /// </summary>
    public Func<SpockLogEntry, TraceEvent?>? LogMapper { get; init; }

    /// <summary>
    /// Exact <see cref="ActivitySource.Name"/> values to listen to automatically via <see cref="ActivityListener"/>.
    /// </summary>
    public IReadOnlyList<string> ActivitySources { get; init; } = Array.Empty<string>();

    /// <summary>
    /// Optional predicate selecting which <see cref="ActivitySource"/>s to listen to.
    /// </summary>
    public Func<ActivitySource, bool>? ShouldListenToActivity { get; init; }

    /// <summary>
    /// Optional custom mapper translating <see cref="Activity"/> spans into Spock <see cref="TraceEvent"/>s.
    /// Returning <c>null</c> ignores the activity.
    /// </summary>
    public Func<Activity, TraceEvent?>? ActivityMapper { get; init; }

    /// <summary>
    /// Controls whether activities are captured on stop (default, sees post-start tags) or on start
    /// (preserves causal ordering for nested spans such as MassTransit <c>receive</c> wrapping <c>process</c>).
    /// </summary>
    public ActivityCaptureMode ActivityCaptureMode { get; init; } = ActivityCaptureMode.OnStop;

    /// <summary>
    /// When <c>true</c> (the default), <see cref="ActivityListener"/> only records activities started
    /// within the recorder's <see cref="AsyncLocal{T}"/> execution context so parallel tests sharing
    /// a static <see cref="ActivitySource"/> never cross-contaminate. Set to <c>false</c> to capture
    /// activities emitted from pre-existing background threads/silos.
    /// </summary>
    public bool ScopeActivitiesToAsyncContext { get; init; } = true;
}

/// <summary>
/// Thread-safe, parallel-test-safe trace recorder integrating explicit state-machine hooks,
/// <see cref="ILogger"/> / <see cref="ILoggerFactory"/>, and <see cref="ActivityListener"/>
/// with <c>spock trace</c> conformance checking.
/// </summary>
public sealed class SpockRecorder : IDisposable
{
    private static readonly Dictionary<string, object?> EmptyState = new(StringComparer.Ordinal);

    private readonly string? _specPath;
    private readonly SpockRecorderOptions _options;
    private readonly SpockLoggerProvider _loggerProvider;
    private readonly List<SpockActivityBridge> _activityBridges = new();
    private readonly object _closeGate = new();
    private volatile bool _closed;

    public SpockTrace Trace { get; } = new();

    internal bool ActionsOnly => !_options.Fields;
    internal bool IsClosed => _closed;

    /// <summary>
    /// <see cref="ILoggerProvider"/> feeding structured logs into this recorder.
    /// Pass to <c>ILoggingBuilder.AddProvider(recorder.LoggerProvider)</c> in hosted apps.
    /// </summary>
    public ILoggerProvider LoggerProvider => _loggerProvider;

    public SpockRecorder(string? specPath = null, string? model = null, SpockRecorderOptions? options = null)
    {
        _specPath = specPath;
        _options = options ?? new SpockRecorderOptions();
        if (!string.IsNullOrEmpty(model))
        {
            _options = _options with { Model = model };
        }

        _loggerProvider = new SpockLoggerProvider(this, _options.MinLogLevel, _options.LogMapper);

        if (_options.InitState is not null)
        {
            Init(_options.InitState);
        }

        if (_options.ActivitySources.Count > 0 || _options.ShouldListenToActivity is not null)
        {
            var names = new HashSet<string>(_options.ActivitySources, StringComparer.Ordinal);
            var predicate = _options.ShouldListenToActivity;
            Func<ActivitySource, bool> shouldListen = source =>
                names.Contains(source.Name) || (predicate is not null && predicate(source));

            _activityBridges.Add(new SpockActivityBridge(
                this,
                shouldListen,
                _options.ActivityMapper,
                _options.ScopeActivitiesToAsyncContext,
                _options.ActivityCaptureMode));
        }
    }

    /// <summary>
    /// Starts a new <see cref="SpockRecorder"/> bound to <paramref name="specPath"/> and optional <paramref name="model"/>.
    /// </summary>
    public static SpockRecorder Start(string specPath, string? model = null, SpockRecorderOptions? options = null) =>
        new(specPath, model, options);

    /// <summary>
    /// Runs <paramref name="body"/> with a scoped <see cref="SpockRecorder"/> and verifies conformance
    /// automatically when <paramref name="body"/> completes without throwing.
    /// </summary>
    public static TraceReport Run(
        string specPath,
        string? model,
        Action<SpockRecorder> body,
        SpockRecorderOptions? options = null)
    {
        ArgumentNullException.ThrowIfNull(body);
        using var recorder = new SpockRecorder(specPath, model, options);
        body(recorder);
        return recorder.AssertConforms();
    }

    /// <summary>
    /// Runs an async <paramref name="body"/> with a scoped <see cref="SpockRecorder"/> and verifies conformance
    /// automatically when <paramref name="body"/> completes without throwing.
    /// </summary>
    public static async Task<TraceReport> RunAsync(
        string specPath,
        string? model,
        Func<SpockRecorder, Task> body,
        SpockRecorderOptions? options = null)
    {
        ArgumentNullException.ThrowIfNull(body);
        using var recorder = new SpockRecorder(specPath, model, options);
        await body(recorder).ConfigureAwait(false);
        return recorder.AssertConforms();
    }

    /// <summary>
    /// Attaches an additional <see cref="ActivityListener"/> for a named <see cref="ActivitySource"/>.
    /// </summary>
    public SpockRecorder ListenToActivitySource(
        string sourceName,
        Func<Activity, TraceEvent?>? mapper = null,
        bool? scopeToAsyncContext = null,
        ActivityCaptureMode? captureMode = null)
    {
        if (string.IsNullOrEmpty(sourceName))
        {
            throw new ArgumentException("Spock.Trace: activity source name must not be empty.", nameof(sourceName));
        }
        return ListenToActivities(
            source => string.Equals(source.Name, sourceName, StringComparison.Ordinal),
            mapper,
            scopeToAsyncContext,
            captureMode);
    }

    /// <summary>
    /// Attaches an additional <see cref="ActivityListener"/> using a custom <see cref="ActivitySource"/> predicate.
    /// </summary>
    public SpockRecorder ListenToActivities(
        Func<ActivitySource, bool> shouldListenTo,
        Func<Activity, TraceEvent?>? mapper = null,
        bool? scopeToAsyncContext = null,
        ActivityCaptureMode? captureMode = null)
    {
        ArgumentNullException.ThrowIfNull(shouldListenTo);
        lock (_closeGate)
        {
            if (_closed)
            {
                throw new ObjectDisposedException(nameof(SpockRecorder));
            }
            _activityBridges.Add(new SpockActivityBridge(
                this,
                shouldListenTo,
                mapper ?? _options.ActivityMapper,
                scopeToAsyncContext ?? _options.ScopeActivitiesToAsyncContext,
                captureMode ?? _options.ActivityCaptureMode));
        }
        return this;
    }

    /// <summary>
    /// Creates an <see cref="ILogger"/> that records structured log entries into this recorder.
    /// </summary>
    public ILogger CreateLogger(string categoryName = "Spock") =>
        _loggerProvider.CreateLogger(categoryName);

    /// <summary>
    /// Creates a typed <see cref="ILogger{T}"/> that records structured log entries into this recorder.
    /// </summary>
    public ILogger<T> CreateLogger<T>() =>
        new TypedLogger<T>(_loggerProvider.CreateLogger(typeof(T).FullName ?? typeof(T).Name));

    /// <summary>
    /// Creates an <see cref="ILoggerFactory"/> backed by this recorder.
    /// </summary>
    public ILoggerFactory CreateLoggerFactory() =>
        new SpockLoggerFactory(_loggerProvider);

    /// <summary>
    /// Records the initial state observation.
    /// </summary>
    public SpockRecorder Init(object? state)
    {
        Trace.Init(ActionsOnly || state is null ? EmptyState : state);
        return this;
    }

    /// <summary>
    /// Records a named action step and observed post-state.
    /// </summary>
    public SpockRecorder Step(string action, object? state, IReadOnlyList<object?>? args = null)
    {
        Trace.Step(action, ActionsOnly || state is null ? EmptyState : state, args);
        return this;
    }

    /// <summary>
    /// Records an unlabeled state observation.
    /// </summary>
    public SpockRecorder Observe(object? state)
    {
        Trace.Observe(ActionsOnly || state is null ? EmptyState : state);
        return this;
    }

    /// <summary>
    /// Records a <see cref="TraceEvent"/>.
    /// </summary>
    public SpockRecorder Record(TraceEvent traceEvent)
    {
        ArgumentNullException.ThrowIfNull(traceEvent);
        var state = ActionsOnly || traceEvent.State is null ? EmptyState : traceEvent.State;
        switch (traceEvent.Kind)
        {
            case TraceEventKind.Init:
                Trace.Init(state);
                break;
            case TraceEventKind.Observe:
                Trace.Observe(state);
                break;
            default:
                Trace.Step(traceEvent.Action!, state, traceEvent.Args);
                break;
        }
        return this;
    }

    internal void RecordFromBridge(TraceEvent traceEvent)
    {
        if (_closed)
        {
            return;
        }
        Record(traceEvent);
    }

    /// <summary>
    /// Stops capturing new events from bridges without checking conformance yet.
    /// </summary>
    public void Close()
    {
        List<SpockActivityBridge> bridges;
        lock (_closeGate)
        {
            if (_closed)
            {
                return;
            }
            _closed = true;
            bridges = new List<SpockActivityBridge>(_activityBridges);
            _activityBridges.Clear();
        }
        foreach (var bridge in bridges)
        {
            bridge.Dispose();
        }
    }

    /// <summary>
    /// Closes bridges and checks the recorded trace against the configured spec, returning the <see cref="TraceReport"/>.
    /// Strict defaults are applied unless <see cref="SpockRecorderOptions.Partial"/> is <c>true</c>.
    /// </summary>
    public TraceReport Check(string? specPath = null)
    {
        Close();
        var spec = specPath ?? _specPath
            ?? throw new InvalidOperationException("Spock.Trace: specPath must be provided to Check().");
        return SpockChecker.Check(Trace, spec, BuildEffectiveCheckOptions());
    }

    /// <summary>
    /// Closes bridges and asserts that the recorded trace conforms to the configured spec.
    /// Throws <see cref="SpockConformanceException"/> with a rich diagnostic report on failure.
    /// </summary>
    public TraceReport AssertConforms(string? specPath = null)
    {
        var report = Check(specPath);
        if (!report.Matches)
        {
            throw new SpockConformanceException(report.Summary(), report);
        }
        return report;
    }

    public void Dispose()
    {
        Close();
        _loggerProvider.Dispose();
    }

    private SpockCheckOptions BuildEffectiveCheckOptions()
    {
        var checkOpts = new SpockCheckOptions
        {
            Model = _options.Model,
            Root = _options.Root,
            SpockBin = _options.SpockBin,
            MaxStates = _options.MaxStates,
            Timeout = _options.Timeout,
            Partial = _options.Partial,
            Fields = _options.Fields,
            RequireActions = _options.RequireActions,
            RequireFields = _options.RequireFields,
            MaxStutters = _options.MaxStutters,
            Coverage = _options.Coverage,
        };
        return checkOpts.WithStrictDefaults();
    }

    private sealed class TypedLogger<T>(ILogger inner) : ILogger<T>
    {
        public IDisposable? BeginScope<TState>(TState state) where TState : notnull => inner.BeginScope(state);
        public bool IsEnabled(LogLevel logLevel) => inner.IsEnabled(logLevel);
        public void Log<TState>(
            LogLevel logLevel,
            EventId eventId,
            TState state,
            Exception? exception,
            Func<TState, Exception?, string> formatter) =>
            inner.Log(logLevel, eventId, state, exception, formatter);
    }
}
