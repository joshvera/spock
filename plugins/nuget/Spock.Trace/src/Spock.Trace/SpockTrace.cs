using System.Text;
using System.Text.Json;

namespace Spock.Trace;

/// <summary>
/// Thread-safe recorder of observed states and actions for a single execution run.
/// Every recorded state is immediately serialized to JSON so subsequent mutations
/// to caller objects cannot corrupt recorded history.
/// </summary>
public sealed class SpockTrace
{
    private readonly object _gate = new();
    private readonly List<string> _lines = new();

    public SpockTrace() { }

    public SpockTrace(object initialState)
    {
        Init(initialState);
    }

    /// <summary>
    /// Records the initial state observation. Must be the first entry in the trace.
    /// </summary>
    public SpockTrace Init(object state)
    {
        var line = EncodeLine(null, null, state);
        lock (_gate)
        {
            if (_lines.Count > 0)
            {
                throw new InvalidOperationException("Spock.Trace: Init must be called before any Step or Observe.");
            }
            _lines.Add(line);
        }
        return this;
    }

    /// <summary>
    /// Records a named action step and observed post-state.
    /// </summary>
    public SpockTrace Step(string action, object state, IReadOnlyList<object?>? args = null)
    {
        if (string.IsNullOrEmpty(action))
        {
            throw new ArgumentException("Spock.Trace: action name must not be empty.", nameof(action));
        }
        var line = EncodeLine(action, args, state);
        lock (_gate)
        {
            _lines.Add(line);
        }
        return this;
    }

    /// <summary>
    /// Records an unlabeled state observation, letting <c>spock trace</c> infer
    /// which spec action produced it.
    /// </summary>
    public SpockTrace Observe(object state)
    {
        var line = EncodeLine(null, null, state);
        lock (_gate)
        {
            _lines.Add(line);
        }
        return this;
    }

    public int Count
    {
        get
        {
            lock (_gate)
            {
                return _lines.Count;
            }
        }
    }

    public string ToNdjson()
    {
        lock (_gate)
        {
            if (_lines.Count == 0)
            {
                return string.Empty;
            }
            var sb = new StringBuilder();
            foreach (var line in _lines)
            {
                sb.Append(line).Append('\n');
            }
            return sb.ToString();
        }
    }

    private static string EncodeLine(string? action, IReadOnlyList<object?>? args, object state)
    {
        using var stateDoc = StateSanitizer.SerializeStateToDocument(state);

        using var buffer = new MemoryStream();
        using (var writer = new Utf8JsonWriter(buffer))
        {
            writer.WriteStartObject();
            if (action is not null)
            {
                writer.WriteString("action", action);
                if (args is not null)
                {
                    writer.WritePropertyName("args");
                    JsonSerializer.Serialize(writer, args, StateSanitizer.SerializerOptions);
                }
            }
            writer.WritePropertyName("state");
            stateDoc.RootElement.WriteTo(writer);
            writer.WriteEndObject();
        }
        return Encoding.UTF8.GetString(buffer.ToArray());
    }
}
