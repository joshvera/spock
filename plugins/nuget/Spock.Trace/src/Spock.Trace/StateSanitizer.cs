using System.Collections;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;

namespace Spock.Trace;

/// <summary>
/// Safely converts C# state objects, dictionaries, log property bags, and Activity tags
/// into JSON-serializable structures, automatically encoding enums as strings and
/// dropping non-JSON-encodable values (delegates, CancellationTokens, EndPoints,
/// non-finite floats, cyclic graphs, etc.).
/// </summary>
internal static class StateSanitizer
{
    internal static readonly JsonSerializerOptions SerializerOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
        Converters = { new JsonStringEnumConverter() },
    };

    /// <summary>
    /// Converts an arbitrary key/value bag (from ILogger properties or Activity tags)
    /// into a JSON-safe dictionary, silently dropping non-JSON values.
    /// </summary>
    internal static Dictionary<string, object?> SanitizeDictionary(
        IEnumerable<KeyValuePair<string, object?>> entries,
        bool camelCaseKeys = false)
    {
        var result = new Dictionary<string, object?>(StringComparer.Ordinal);
        foreach (var (rawKey, rawValue) in entries)
        {
            if (string.IsNullOrEmpty(rawKey) || rawKey == "{OriginalFormat}")
            {
                continue;
            }
            if (TrySanitizeValue(rawValue, 0, out var clean))
            {
                var key = camelCaseKeys ? ToCamelCase(rawKey) : rawKey;
                result[key] = clean;
            }
        }
        return result;
    }

    internal static JsonDocument SerializeStateToDocument(object state)
    {
        ArgumentNullException.ThrowIfNull(state);

        if (state is JsonDocument doc)
        {
            if (doc.RootElement.ValueKind != JsonValueKind.Object)
            {
                throw new ArgumentException("Spock.Trace: state must serialize to a JSON object.", nameof(state));
            }
            return JsonDocument.Parse(doc.RootElement.GetRawText());
        }

        if (state is JsonElement el)
        {
            if (el.ValueKind != JsonValueKind.Object)
            {
                throw new ArgumentException("Spock.Trace: state must serialize to a JSON object.", nameof(state));
            }
            return JsonDocument.Parse(el.GetRawText());
        }

        if (state is JsonObject jsonObj)
        {
            return JsonDocument.Parse(jsonObj.ToJsonString());
        }

        if (state is IEnumerable<KeyValuePair<string, object?>> kvps)
        {
            var sanitized = SanitizeDictionary(kvps, camelCaseKeys: false);
            return JsonSerializer.SerializeToDocument(sanitized, SerializerOptions);
        }

        if (state is IDictionary dict)
        {
            var pairs = new List<KeyValuePair<string, object?>>();
            foreach (DictionaryEntry entry in dict)
            {
                if (entry.Key is string key)
                {
                    pairs.Add(new KeyValuePair<string, object?>(key, entry.Value));
                }
            }
            var sanitized = SanitizeDictionary(pairs, camelCaseKeys: false);
            return JsonSerializer.SerializeToDocument(sanitized, SerializerOptions);
        }

        var serialized = JsonSerializer.SerializeToDocument(state, SerializerOptions);
        if (serialized.RootElement.ValueKind != JsonValueKind.Object)
        {
            serialized.Dispose();
            throw new ArgumentException("Spock.Trace: state must serialize to a JSON object.", nameof(state));
        }
        return serialized;
    }

    internal static bool TrySanitizeValue(object? value, int depth, out object? sanitized)
    {
        if (depth > 8)
        {
            sanitized = null;
            return false;
        }

        if (value is null)
        {
            sanitized = null;
            return true;
        }

        switch (value)
        {
            case bool or byte or sbyte or short or ushort or int or uint or long or ulong or decimal or string:
                sanitized = value;
                return true;
            case char c:
                sanitized = c.ToString();
                return true;
            case float f:
                if (float.IsNaN(f) || float.IsInfinity(f))
                {
                    sanitized = null;
                    return false;
                }
                sanitized = f;
                return true;
            case double d:
                if (double.IsNaN(d) || double.IsInfinity(d))
                {
                    sanitized = null;
                    return false;
                }
                sanitized = d;
                return true;
            case Enum e:
                sanitized = e.ToString();
                return true;
            case Guid g:
                sanitized = g.ToString("D");
                return true;
            case DateTime dt:
                sanitized = dt.ToString("O");
                return true;
            case DateTimeOffset dto:
                sanitized = dto.ToString("O");
                return true;
            case TimeSpan ts:
                sanitized = ts.ToString("c");
                return true;
            case Uri uri:
                sanitized = uri.ToString();
                return true;
            case JsonElement el:
                sanitized = el.Clone();
                return true;
            case JsonNode node:
                sanitized = node.DeepClone();
                return true;
            case Delegate or Type or System.Reflection.MemberInfo or CancellationToken or Exception or nint or nuint:
                sanitized = null;
                return false;
        }

        if (value is IEnumerable<KeyValuePair<string, object?>> kvps)
        {
            var map = new Dictionary<string, object?>(StringComparer.Ordinal);
            foreach (var (k, v) in kvps)
            {
                if (!string.IsNullOrEmpty(k) && TrySanitizeValue(v, depth + 1, out var cleanVal))
                {
                    map[k] = cleanVal;
                }
            }
            sanitized = map;
            return true;
        }

        if (value is IDictionary dict)
        {
            var map = new Dictionary<string, object?>(StringComparer.Ordinal);
            foreach (DictionaryEntry entry in dict)
            {
                if (entry.Key is string k && TrySanitizeValue(entry.Value, depth + 1, out var cleanVal))
                {
                    map[k] = cleanVal;
                }
            }
            sanitized = map;
            return true;
        }

        if (value is IEnumerable seq)
        {
            var list = new List<object?>();
            foreach (var item in seq)
            {
                if (TrySanitizeValue(item, depth + 1, out var cleanItem))
                {
                    list.Add(cleanItem);
                }
            }
            sanitized = list;
            return true;
        }

        // Probe arbitrary POCOs/structs safely; drop types that fail JSON serialization
        // (e.g., System.Net.EndPoint, sockets, streams, cyclic graphs).
        try
        {
            using var probe = JsonSerializer.SerializeToDocument(value, SerializerOptions);
            sanitized = probe.RootElement.Clone();
            return true;
        }
        catch
        {
            sanitized = null;
            return false;
        }
    }

    internal static string ToCamelCase(string name)
    {
        if (string.IsNullOrEmpty(name) || !char.IsUpper(name[0]))
        {
            return name;
        }
        return JsonNamingPolicy.CamelCase.ConvertName(name);
    }
}
