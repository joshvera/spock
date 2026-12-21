using Microsoft.Extensions.Logging;

namespace Spock.Trace;

/// <summary>
/// Structured representation of a log record captured from <see cref="ILogger"/>.
/// </summary>
public sealed record SpockLogEntry(
    string Category,
    LogLevel LogLevel,
    EventId EventId,
    string Message,
    string? OriginalFormat,
    IReadOnlyDictionary<string, object?> Properties,
    Exception? Exception)
{
    public bool TryGetProperty(string name, out object? value)
    {
        if (Properties.TryGetValue(name, out value))
        {
            return true;
        }
        foreach (var kvp in Properties)
        {
            if (string.Equals(kvp.Key, name, StringComparison.OrdinalIgnoreCase))
            {
                value = kvp.Value;
                return true;
            }
        }
        value = null;
        return false;
    }

    public string? GetString(string name) =>
        TryGetProperty(name, out var val) && val is not null ? val.ToString() : null;

    public int? GetInt32(string name) =>
        TryGetProperty(name, out var val) && val is not null
            ? val switch
            {
                int i => i,
                long l => (int)l,
                short s => s,
                byte b => b,
                _ => int.TryParse(val.ToString(), out var parsed) ? parsed : null,
            }
            : null;

    public long? GetInt64(string name) =>
        TryGetProperty(name, out var val) && val is not null
            ? val switch
            {
                long l => l,
                int i => i,
                short s => s,
                byte b => b,
                _ => long.TryParse(val.ToString(), out var parsed) ? parsed : null,
            }
            : null;

    public bool? GetBoolean(string name) =>
        TryGetProperty(name, out var val) && val is not null
            ? val switch
            {
                bool b => b,
                _ => bool.TryParse(val.ToString(), out var parsed) ? parsed : null,
            }
            : null;
}

/// <summary>
/// <see cref="ILoggerProvider"/> that feeds structured <see cref="ILogger"/> calls into a <see cref="SpockRecorder"/>.
/// </summary>
public sealed class SpockLoggerProvider : ILoggerProvider, ISupportExternalScope
{
    private readonly SpockRecorder _recorder;
    private readonly LogLevel _minLevel;
    private readonly Func<SpockLogEntry, TraceEvent?>? _mapper;
    private IExternalScopeProvider _scopeProvider = new LoggerExternalScopeProvider();

    internal SpockLoggerProvider(
        SpockRecorder recorder,
        LogLevel minLevel,
        Func<SpockLogEntry, TraceEvent?>? mapper)
    {
        _recorder = recorder;
        _minLevel = minLevel;
        _mapper = mapper;
    }

    public ILogger CreateLogger(string categoryName) =>
        new SpockLogger(this, categoryName);

    public void SetScopeProvider(IExternalScopeProvider scopeProvider)
    {
        _scopeProvider = scopeProvider ?? new LoggerExternalScopeProvider();
    }

    public void Dispose() { }

    internal bool IsEnabled(LogLevel logLevel) =>
        logLevel != LogLevel.None && logLevel >= _minLevel && !_recorder.IsClosed;

    internal IDisposable? BeginScope<TState>(TState state) where TState : notnull =>
        _scopeProvider.Push(state);

    internal void HandleLog<TState>(
        string category,
        LogLevel logLevel,
        EventId eventId,
        TState state,
        Exception? exception,
        Func<TState, Exception?, string> formatter)
    {
        if (!IsEnabled(logLevel))
        {
            return;
        }

        var rawProps = new Dictionary<string, object?>(StringComparer.Ordinal);
        string? originalFormat = null;

        _scopeProvider.ForEachScope((scope, acc) =>
        {
            if (scope is IEnumerable<KeyValuePair<string, object?>> scopePairs)
            {
                foreach (var (k, v) in scopePairs)
                {
                    if (!string.IsNullOrEmpty(k) && k != "{OriginalFormat}")
                    {
                        acc[k] = v;
                    }
                }
            }
        }, rawProps);

        if (state is IEnumerable<KeyValuePair<string, object?>> statePairs)
        {
            foreach (var (k, v) in statePairs)
            {
                if (k == "{OriginalFormat}")
                {
                    originalFormat = v?.ToString();
                }
                else if (!string.IsNullOrEmpty(k))
                {
                    rawProps[k] = v;
                }
            }
        }

        if (_mapper is not null)
        {
            var message = formatter is not null ? formatter(state, exception) : state?.ToString() ?? string.Empty;
            var entry = new SpockLogEntry(category, logLevel, eventId, message, originalFormat, rawProps, exception);
            var mapped = _mapper(entry);
            if (mapped is not null)
            {
                _recorder.RecordFromBridge(mapped);
            }
            return;
        }

        var actionToken = ExtractConventionAction(eventId, originalFormat, () =>
            formatter is not null ? formatter(state, exception) : state?.ToString() ?? string.Empty);

        var sanitizedState = _recorder.ActionsOnly
            ? new Dictionary<string, object?>(StringComparer.Ordinal)
            : StateSanitizer.SanitizeDictionary(rawProps, camelCaseKeys: false);

        if (string.Equals(actionToken, "init", StringComparison.Ordinal))
        {
            _recorder.RecordFromBridge(TraceEvent.Init(sanitizedState));
        }
        else if (string.Equals(actionToken, "start", StringComparison.Ordinal) && _recorder.Trace.Count == 0)
        {
            _recorder.RecordFromBridge(TraceEvent.Init(sanitizedState));
        }
        else if (string.IsNullOrEmpty(actionToken) || string.Equals(actionToken, "observe", StringComparison.Ordinal))
        {
            _recorder.RecordFromBridge(TraceEvent.Observe(sanitizedState));
        }
        else
        {
            _recorder.RecordFromBridge(TraceEvent.Step(actionToken, sanitizedState));
        }
    }

    private static string ExtractConventionAction(EventId eventId, string? originalFormat, Func<string> getMessage)
    {
        if (!string.IsNullOrWhiteSpace(eventId.Name))
        {
            return eventId.Name.Trim();
        }
        var text = !string.IsNullOrWhiteSpace(originalFormat) ? originalFormat.Trim() : getMessage().Trim();
        if (string.IsNullOrEmpty(text))
        {
            return string.Empty;
        }
        // Extract leading action token before whitespace or template placeholder '{'.
        // E.g. "reserve {free} {held}" -> "reserve", "State::reserve {free}" -> "State::reserve".
        var idx = 0;
        while (idx < text.Length && !char.IsWhiteSpace(text[idx]) && text[idx] != '{')
        {
            idx++;
        }
        return idx > 0 ? text[..idx] : text;
    }

    private sealed class SpockLogger(SpockLoggerProvider provider, string category) : ILogger
    {
        public IDisposable? BeginScope<TState>(TState state) where TState : notnull =>
            provider.BeginScope(state);

        public bool IsEnabled(LogLevel logLevel) =>
            provider.IsEnabled(logLevel);

        public void Log<TState>(
            LogLevel logLevel,
            EventId eventId,
            TState state,
            Exception? exception,
            Func<TState, Exception?, string> formatter) =>
            provider.HandleLog(category, logLevel, eventId, state, exception, formatter);
    }
}

/// <summary>
/// Lightweight <see cref="ILoggerFactory"/> backed by a <see cref="SpockLoggerProvider"/>.
/// Ready to pass directly into DI containers, <c>MassTransit</c>, <c>DotNext</c>, or <c>Orleans</c>.
/// </summary>
public sealed class SpockLoggerFactory : ILoggerFactory
{
    private readonly SpockLoggerProvider _provider;
    private readonly List<ILoggerProvider> _extraProviders = new();
    private readonly object _gate = new();

    internal SpockLoggerFactory(SpockLoggerProvider provider)
    {
        _provider = provider;
    }

    public void AddProvider(ILoggerProvider provider)
    {
        ArgumentNullException.ThrowIfNull(provider);
        lock (_gate)
        {
            _extraProviders.Add(provider);
        }
    }

    public ILogger CreateLogger(string categoryName)
    {
        List<ILoggerProvider>? extras;
        lock (_gate)
        {
            extras = _extraProviders.Count > 0 ? new List<ILoggerProvider>(_extraProviders) : null;
        }
        var primary = _provider.CreateLogger(categoryName);
        if (extras is null)
        {
            return primary;
        }
        var loggers = new ILogger[extras.Count + 1];
        loggers[0] = primary;
        for (var i = 0; i < extras.Count; i++)
        {
            loggers[i + 1] = extras[i].CreateLogger(categoryName);
        }
        return new CompositeLogger(loggers);
    }

    public void Dispose()
    {
        List<ILoggerProvider> extras;
        lock (_gate)
        {
            extras = new List<ILoggerProvider>(_extraProviders);
            _extraProviders.Clear();
        }
        foreach (var p in extras)
        {
            p.Dispose();
        }
    }

    private sealed class CompositeLogger(ILogger[] loggers) : ILogger
    {
        public IDisposable? BeginScope<TState>(TState state) where TState : notnull
        {
            var disposables = new IDisposable?[loggers.Length];
            for (var i = 0; i < loggers.Length; i++)
            {
                disposables[i] = loggers[i].BeginScope(state);
            }
            return new CompositeDisposable(disposables);
        }

        public bool IsEnabled(LogLevel logLevel)
        {
            foreach (var logger in loggers)
            {
                if (logger.IsEnabled(logLevel)) return true;
            }
            return false;
        }

        public void Log<TState>(
            LogLevel logLevel,
            EventId eventId,
            TState state,
            Exception? exception,
            Func<TState, Exception?, string> formatter)
        {
            foreach (var logger in loggers)
            {
                if (logger.IsEnabled(logLevel))
                {
                    logger.Log(logLevel, eventId, state, exception, formatter);
                }
            }
        }

        private sealed class CompositeDisposable(IDisposable?[] items) : IDisposable
        {
            public void Dispose()
            {
                for (var i = items.Length - 1; i >= 0; i--)
                {
                    items[i]?.Dispose();
                }
            }
        }
    }
}
