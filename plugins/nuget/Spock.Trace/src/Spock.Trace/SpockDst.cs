using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Spock.Trace;

/// <summary>Chaos intensity presets understood by the Spock DST host control plane.</summary>
public enum DstIntensity
{
    Low,
    Medium,
    High,
}

/// <summary>
/// Environment helpers reading <c>SPOCK_SEED</c>, <c>SPOCK_STEPS</c>, and <c>SPOCK_FAULTS</c>
/// injected by <c>spock test</c> (<c>mode = dst</c>).
/// </summary>
public static class DstEnv
{
    public const string CtlPath = "/dev/spock_ctl";

    public static ulong Seed(ulong defaultSeed = 0, IReadOnlyDictionary<string, string>? env = null)
    {
        var raw = GetVar("SPOCK_SEED", env);
        return raw is not null && ulong.TryParse(raw.Trim(), out var parsed) ? parsed : defaultSeed;
    }

    public static int Steps(int defaultSteps = 50, IReadOnlyDictionary<string, string>? env = null)
    {
        var raw = GetVar("SPOCK_STEPS", env);
        return raw is not null && int.TryParse(raw.Trim(), out var parsed) && parsed > 0
            ? parsed
            : defaultSteps;
    }

    public static IReadOnlyDictionary<string, int> Faults(IReadOnlyDictionary<string, string>? env = null)
    {
        var raw = GetVar("SPOCK_FAULTS", env);
        if (string.IsNullOrWhiteSpace(raw))
        {
            return new Dictionary<string, int>();
        }

        try
        {
            using var doc = JsonDocument.Parse(raw);
            if (doc.RootElement.ValueKind != JsonValueKind.Object)
            {
                return new Dictionary<string, int>();
            }
            var result = new Dictionary<string, int>(StringComparer.Ordinal);
            foreach (var prop in doc.RootElement.EnumerateObject())
            {
                if (prop.Value.ValueKind == JsonValueKind.Number && prop.Value.TryGetInt32(out var val))
                {
                    result[prop.Name] = val;
                }
            }
            return result;
        }
        catch
        {
            return new Dictionary<string, int>();
        }
    }

    public static int FaultPct(string key, IReadOnlyDictionary<string, string>? env = null)
    {
        var map = Faults(env);
        return map.TryGetValue(key, out var v) ? Math.Clamp(v, 0, 100) : 0;
    }

    public static bool IsDst(IReadOnlyDictionary<string, string>? env = null) =>
        GetVar("SPOCK_SEED", env) is not null || File.Exists(CtlPath);

    private static string? GetVar(string name, IReadOnlyDictionary<string, string>? env)
    {
        if (env is not null)
        {
            return env.TryGetValue(name, out var v) ? v : null;
        }
        return Environment.GetEnvironmentVariable(name);
    }
}

/// <summary>
/// Deterministic SplitMix64 PRNG seeded from <c>SPOCK_SEED</c> with zero OS entropy.
/// Output sequence is bit-identical to <c>spock_trace::dst::Rng</c> and <c>spock-dst-wasm</c>.
/// </summary>
public sealed class DstRng
{
    private const ulong Gamma = 0x9e3779b97f4a7c15UL;
    private const ulong Mul1 = 0xbf58476d1ce4e5b9UL;
    private const ulong Mul2 = 0x94d049bb133111ebUL;

    private ulong _state;

    public DstRng(ulong seed)
    {
        _state = seed ^ Gamma;
    }

    public static DstRng FromEnv(IReadOnlyDictionary<string, string>? env = null) =>
        new(DstEnv.Seed(env: env));

    public ulong NextUInt64()
    {
        unchecked
        {
            _state += Gamma;
            var z = _state;
            z = (z ^ (z >> 30)) * Mul1;
            z = (z ^ (z >> 27)) * Mul2;
            return z ^ (z >> 31);
        }
    }

    public uint NextUInt32() => (uint)(NextUInt64() >> 32);

    public int NextInt(int bound)
    {
        if (bound <= 0) return 0;
        return (int)(NextUInt64() % (ulong)bound);
    }

    public bool ChancePct(int pct)
    {
        if (pct <= 0) return false;
        if (pct >= 100)
        {
            _ = NextUInt64();
            return true;
        }
        return (int)(NextUInt64() % 100UL) < pct;
    }

    public void Shuffle<T>(IList<T> items)
    {
        for (var i = items.Count - 1; i > 0; i--)
        {
            var j = NextInt(i + 1);
            (items[i], items[j]) = (items[j], items[i]);
        }
    }
}

/// <summary>NDJSON trace emitter for <c>spock test</c> (<c>mode = dst</c>) simulations.</summary>
public sealed class DstEmitter
{
    private static readonly JsonSerializerOptions SerializerOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    };

    private readonly object _gate = new();
    private readonly TextWriter _writer;

    public DstEmitter(TextWriter? writer = null)
    {
        _writer = writer ?? Console.Out;
    }

    public void EmitInit(object state)
    {
        var env = new JsonObject
        {
            ["state"] = JsonNode.Parse(JsonSerializer.Serialize(state, SerializerOptions)),
        };
        WriteLine(env);
    }

    public void EmitStep(string action, object state, IReadOnlyList<object?>? args = null)
    {
        var env = new JsonObject
        {
            ["action"] = action,
        };
        if (args is { Count: > 0 })
        {
            env["args"] = JsonNode.Parse(JsonSerializer.Serialize(args, SerializerOptions));
        }
        env["state"] = JsonNode.Parse(JsonSerializer.Serialize(state, SerializerOptions));
        WriteLine(env);
    }

    private void WriteLine(JsonObject obj)
    {
        var line = obj.ToJsonString();
        lock (_gate)
        {
            _writer.WriteLine(line);
            _writer.Flush();
        }
    }
}

/// <summary>Error thrown when a <c>/dev/spock_ctl</c> control-plane RPC fails.</summary>
public sealed class DstCtlException : Exception
{
    public string Op { get; }

    public DstCtlException(string op, string message) : base($"DstCtl({op}): {message}")
    {
        Op = op;
    }
}

/// <summary>Client for the Spock DST host control plane (<c>/dev/spock_ctl</c> JSON-lines protocol).</summary>
public sealed class DstCtl : IDisposable
{
    private readonly object _gate = new();
    private readonly Func<string, string> _exchange;
    private readonly Action? _onDispose;

    public DstCtl(Func<string, string> exchange, Action? onDispose = null)
    {
        _exchange = exchange ?? throw new ArgumentNullException(nameof(exchange));
        _onDispose = onDispose;
    }

    public static DstCtl Connect(string path = DstEnv.CtlPath)
    {
        var fs = new FileStream(path, FileMode.Open, FileAccess.ReadWrite, FileShare.ReadWrite);
        var reader = new StreamReader(fs, Encoding.UTF8, detectEncodingFromByteOrderMarks: false, leaveOpen: true);
        var writer = new StreamWriter(fs, new UTF8Encoding(false), leaveOpen: true) { AutoFlush = true };
        return new DstCtl(
            exchange: reqLine =>
            {
                writer.WriteLine(reqLine);
                var reply = reader.ReadLine();
                if (reply is null)
                {
                    throw new DstCtlException("read", $"empty response from {path}");
                }
                return reply;
            },
            onDispose: () =>
            {
                writer.Dispose();
                reader.Dispose();
                fs.Dispose();
            });
    }

    public JsonObject Call(string op, IReadOnlyDictionary<string, JsonNode?>? parameters = null)
    {
        var req = new JsonObject { ["op"] = op };
        if (parameters is not null)
        {
            foreach (var (k, v) in parameters)
            {
                req[k] = v?.DeepClone();
            }
        }

        string replyLine;
        lock (_gate)
        {
            replyLine = _exchange(req.ToJsonString());
        }

        JsonObject? parsed;
        try
        {
            parsed = JsonNode.Parse(replyLine) as JsonObject;
        }
        catch (Exception ex)
        {
            throw new DstCtlException(op, $"invalid JSON response: {ex.Message}");
        }

        if (parsed is null)
        {
            throw new DstCtlException(op, $"expected JSON object response, got: {replyLine}");
        }

        var ok = parsed["ok"]?.GetValue<bool>() == true;
        if (!ok)
        {
            var errMsg = parsed["error"]?.GetValue<string>() ?? "control-plane returned ok=false";
            throw new DstCtlException(op, errMsg);
        }

        return parsed;
    }

    public JsonObject Ping() => Call("ping");
    public JsonObject TimeNow() => Call("time.now");
    public JsonObject TimeAdvance(long ms) =>
        Call("time.advance", new Dictionary<string, JsonNode?> { ["ms"] = JsonValue.Create(ms) });
    public JsonObject VfsStats() => Call("vfs.stats");
    public JsonObject VfsPowerLoss() => Call("vfs.power_loss");
    public JsonObject NetStats() => Call("net.stats");
    public JsonObject NetHeal() => Call("net.heal");
    public JsonObject FaultsChaos(DstIntensity intensity) =>
        Call("faults.chaos", new Dictionary<string, JsonNode?>
        {
            ["intensity"] = JsonValue.Create(intensity.ToString().ToLowerInvariant()),
        });
    public JsonObject FaultsClear() => Call("faults.clear");
    public JsonObject TraceRead() => Call("trace.read");
    public JsonObject TraceClear() => Call("trace.clear");

    public void Dispose()
    {
        _onDispose?.Invoke();
    }
}
