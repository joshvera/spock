using System.Collections.Concurrent;
using System.Diagnostics;

namespace Spock.Trace;

/// <summary>
/// Controls when <see cref="SpockActivityBridge"/> records an <see cref="Activity"/> into the trace.
/// </summary>
public enum ActivityCaptureMode
{
    /// <summary>
    /// Record when the <see cref="Activity"/> stops (default). Sees all tags added after <c>StartActivity</c>.
    /// </summary>
    OnStop = 0,

    /// <summary>
    /// Record when the <see cref="Activity"/> starts. Preserves causal start order for nested parent/child
    /// spans (for example MassTransit <c>receive</c> wrapping <c>process</c>, or Orleans grain lifecycle spans).
    /// </summary>
    OnStart = 1,
}

/// <summary>
/// Bridges <see cref="ActivitySource"/> / <see cref="Activity"/> spans into a <see cref="SpockRecorder"/>.
/// Uses a single shared <see cref="ActivityListener"/> registry plus <see cref="AsyncLocal{T}"/> and
/// per-activity <see cref="Interlocked"/> markers so parallel async tests sharing static
/// <see cref="ActivitySource"/> instances never cross-contaminate or double-record traces.
/// </summary>
internal sealed class SpockActivityBridge : IDisposable
{
    private sealed record ScopeNode(Guid RecorderId, ScopeNode? Parent);

    private sealed class ActivityMarker
    {
        public int Consumed;
    }

    private static readonly AsyncLocal<ScopeNode?> ActiveScopes = new();
    private static readonly ConcurrentDictionary<Guid, SpockActivityBridge> ActiveBridges = new();
    private static readonly Lazy<ActivityListener> SharedListener = new(CreateSharedListener, LazyThreadSafetyMode.ExecutionAndPublication);

    private readonly Guid _recorderId;
    private readonly string _customPropertyKey;
    private readonly SpockRecorder _recorder;
    private readonly Func<ActivitySource, bool> _shouldListenTo;
    private readonly Func<Activity, TraceEvent?>? _mapper;
    private readonly bool _scopeToAsyncContext;
    private readonly ActivityCaptureMode _captureMode;
    private readonly ScopeNode? _previousScope;
    private volatile bool _disposed;

    internal SpockActivityBridge(
        SpockRecorder recorder,
        Func<ActivitySource, bool> shouldListenTo,
        Func<Activity, TraceEvent?>? mapper,
        bool scopeToAsyncContext,
        ActivityCaptureMode captureMode = ActivityCaptureMode.OnStop)
    {
        _recorder = recorder;
        _shouldListenTo = shouldListenTo;
        _mapper = mapper;
        _scopeToAsyncContext = scopeToAsyncContext;
        _captureMode = captureMode;
        _recorderId = Guid.NewGuid();
        _customPropertyKey = $"__spock_rec_{_recorderId:N}";

        _ = SharedListener.Value;

        if (_scopeToAsyncContext)
        {
            _previousScope = ActiveScopes.Value;
            ActiveScopes.Value = new ScopeNode(_recorderId, _previousScope);
        }

        ActiveBridges[_recorderId] = this;
    }

    private static ActivityListener CreateSharedListener()
    {
        var listener = new ActivityListener
        {
            ShouldListenTo = static _ => true,
            Sample = static (ref ActivityCreationOptions<ActivityContext> options) =>
                ShouldSample(options.Source) ? ActivitySamplingResult.AllDataAndRecorded : ActivitySamplingResult.None,
            SampleUsingParentId = static (ref ActivityCreationOptions<string> options) =>
                ShouldSample(options.Source) ? ActivitySamplingResult.AllDataAndRecorded : ActivitySamplingResult.None,
            ActivityStarted = static activity =>
            {
                if (ActiveBridges.IsEmpty) return;
                foreach (var bridge in ActiveBridges.Values)
                {
                    bridge.OnActivityStarted(activity);
                }
            },
            ActivityStopped = static activity =>
            {
                if (ActiveBridges.IsEmpty) return;
                foreach (var bridge in ActiveBridges.Values)
                {
                    bridge.OnActivityStopped(activity);
                }
            },
        };
        ActivitySource.AddActivityListener(listener);
        return listener;
    }

    private static bool ShouldSample(ActivitySource source)
    {
        if (ActiveBridges.IsEmpty)
        {
            return false;
        }
        foreach (var bridge in ActiveBridges.Values)
        {
            if (bridge.MatchesStart(source))
            {
                return true;
            }
        }
        return false;
    }

    private bool MatchesStart(ActivitySource source)
    {
        if (_disposed || _recorder.IsClosed)
        {
            return false;
        }
        if (_scopeToAsyncContext && !IsInCurrentAsyncScope(_recorderId))
        {
            return false;
        }
        return _shouldListenTo(source);
    }

    private void OnActivityStarted(Activity activity)
    {
        if (!MatchesStart(activity.Source))
        {
            return;
        }
        var marker = new ActivityMarker();
        activity.SetCustomProperty(_customPropertyKey, marker);
        if (_captureMode == ActivityCaptureMode.OnStart && Interlocked.Exchange(ref marker.Consumed, 1) == 0)
        {
            RecordActivity(activity);
        }
    }

    private void OnActivityStopped(Activity activity)
    {
        if (_captureMode != ActivityCaptureMode.OnStop || _disposed || _recorder.IsClosed)
        {
            return;
        }
        if (activity.GetCustomProperty(_customPropertyKey) is not ActivityMarker marker)
        {
            return;
        }
        if (Interlocked.Exchange(ref marker.Consumed, 1) != 0)
        {
            return;
        }

        RecordActivity(activity);
    }

    private void RecordActivity(Activity activity)
    {
        if (_mapper is not null)
        {
            var mapped = _mapper(activity);
            if (mapped is not null)
            {
                _recorder.RecordFromBridge(mapped);
            }
            return;
        }

        var state = _recorder.ActionsOnly
            ? new Dictionary<string, object?>(StringComparer.Ordinal)
            : StateSanitizer.SanitizeDictionary(activity.TagObjects, camelCaseKeys: false);

        var op = activity.OperationName?.Trim() ?? string.Empty;
        if (string.Equals(op, "init", StringComparison.Ordinal))
        {
            _recorder.RecordFromBridge(TraceEvent.Init(state));
        }
        else if (string.Equals(op, "start", StringComparison.Ordinal) && _recorder.Trace.Count == 0)
        {
            _recorder.RecordFromBridge(TraceEvent.Init(state));
        }
        else if (string.IsNullOrEmpty(op) || string.Equals(op, "observe", StringComparison.Ordinal))
        {
            _recorder.RecordFromBridge(TraceEvent.Observe(state));
        }
        else
        {
            _recorder.RecordFromBridge(TraceEvent.Step(op, state));
        }
    }

    private static bool IsInCurrentAsyncScope(Guid recorderId)
    {
        var node = ActiveScopes.Value;
        while (node is not null)
        {
            if (node.RecorderId == recorderId)
            {
                return true;
            }
            node = node.Parent;
        }
        return false;
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        ActiveBridges.TryRemove(_recorderId, out _);
        if (_scopeToAsyncContext && ActiveScopes.Value?.RecorderId == _recorderId)
        {
            ActiveScopes.Value = _previousScope;
        }
    }
}
