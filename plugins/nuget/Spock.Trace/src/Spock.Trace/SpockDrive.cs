using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Spock.Trace;

/// <summary>
/// Context delivered to <see cref="ISpockDriver.Reset"/> at the start of each <c>mode = drive</c> run.
/// </summary>
public sealed record DriveResetContext(int Run, long Seed, JsonObject Faults);

/// <summary>
/// Outcome returned by <see cref="ISpockDriver.Step"/> in <c>mode = drive</c>.
/// </summary>
public enum DriveOutcome
{
    Took,
    Refused,
    Unsupported,
}

/// <summary>
/// Step result returned by <see cref="ISpockDriver.Step"/>.
/// </summary>
public sealed record DriveStepResult(
    object State,
    DriveOutcome Outcome = DriveOutcome.Took,
    IReadOnlyList<object>? Saw = null);

/// <summary>
/// Error thrown by an <see cref="ISpockDriver"/> and forwarded to <c>spock test</c> as <c>{"error":"..."}</c>.
/// </summary>
public sealed class SpockDriveException : Exception
{
    public SpockDriveException(string message) : base(message) { }
}

/// <summary>
/// Implementation target driven by <c>spock test</c> (<c>mode = drive</c>).
/// </summary>
public interface ISpockDriver
{
    object Reset(DriveResetContext context);
    DriveStepResult Step(string action, IReadOnlyList<JsonElement> args);
}

/// <summary>
/// Runs the line-delimited JSON stdio loop compatible with <c>spock test</c> (<c>mode = drive</c>).
/// </summary>
public static class SpockDrive
{
    private static readonly JsonSerializerOptions SerializerOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    };

    /// <summary>
    /// Runs <paramref name="driver"/> over <see cref="Console.In"/> / <see cref="Console.Out"/>
    /// until <c>{"op":"quit"}</c> or EOF.
    /// </summary>
    public static void Run(ISpockDriver driver, bool stripActionPrefix = true)
    {
        Serve(driver, Console.In, Console.Out, stripActionPrefix);
    }

    /// <summary>
    /// Runs <paramref name="driver"/> over custom <paramref name="reader"/> and <paramref name="writer"/>
    /// streams (ideal for unit tests).
    /// </summary>
    public static void Serve(
        ISpockDriver driver,
        TextReader reader,
        TextWriter writer,
        bool stripActionPrefix = true)
    {
        ArgumentNullException.ThrowIfNull(driver);
        ArgumentNullException.ThrowIfNull(reader);
        ArgumentNullException.ThrowIfNull(writer);

        string? rawLine;
        while ((rawLine = reader.ReadLine()) is not null)
        {
            var trimmed = rawLine.Trim();
            if (trimmed.Length == 0)
            {
                continue;
            }

            string replyJson;
            try
            {
                using var doc = JsonDocument.Parse(trimmed);
                if (doc.RootElement.ValueKind != JsonValueKind.Object)
                {
                    replyJson = EncodeError("invalid command: expected JSON object");
                }
                else
                {
                    var root = doc.RootElement;
                    var op = root.TryGetProperty("op", out var opEl) && opEl.ValueKind == JsonValueKind.String
                        ? opEl.GetString() ?? string.Empty
                        : string.Empty;

                    if (op == "quit")
                    {
                        return;
                    }

                    if (op == "reset")
                    {
                        var run = root.TryGetProperty("run", out var runEl) && runEl.TryGetInt32(out var r) ? r : 0;
                        var seed = root.TryGetProperty("seed", out var seedEl) && seedEl.TryGetInt64(out var s) ? s : 0L;
                        var faults = new JsonObject();
                        if (root.TryGetProperty("faults", out var faultsEl) && faultsEl.ValueKind == JsonValueKind.Object)
                        {
                            var node = JsonNode.Parse(faultsEl.GetRawText()) as JsonObject;
                            if (node is not null)
                            {
                                faults = node;
                            }
                        }

                        var state = driver.Reset(new DriveResetContext(run, seed, faults));
                        var env = new JsonObject
                        {
                            ["state"] = SerializeState(state),
                        };
                        replyJson = env.ToJsonString();
                    }
                    else if (op == "step")
                    {
                        if (!root.TryGetProperty("action", out var actEl) || actEl.ValueKind != JsonValueKind.String)
                        {
                            throw new SpockDriveException("missing action field");
                        }

                        var rawAction = actEl.GetString() ?? string.Empty;
                        var action = stripActionPrefix
                            ? StripPrefix(rawAction)
                            : rawAction;

                        var argsList = new List<JsonElement>();
                        if (root.TryGetProperty("args", out var argsEl) && argsEl.ValueKind == JsonValueKind.Array)
                        {
                            foreach (var item in argsEl.EnumerateArray())
                            {
                                argsList.Add(item.Clone());
                            }
                        }

                        var result = driver.Step(action, argsList);
                        var env = new JsonObject
                        {
                            ["outcome"] = OutcomeWireName(result.Outcome),
                            ["state"] = SerializeState(result.State),
                        };
                        if (result.Saw is { Count: > 0 })
                        {
                            var sawArr = new JsonArray();
                            foreach (var mid in result.Saw)
                            {
                                sawArr.Add(SerializeState(mid));
                            }
                            env["saw"] = sawArr;
                        }
                        replyJson = env.ToJsonString();
                    }
                    else
                    {
                        replyJson = EncodeError($"unknown op: {op}");
                    }
                }
            }
            catch (Exception ex)
            {
                replyJson = EncodeError(ex.Message);
            }

            writer.WriteLine(replyJson);
            writer.Flush();
        }
    }

    private static string StripPrefix(string action)
    {
        var idx = action.LastIndexOf("::", StringComparison.Ordinal);
        return idx >= 0 ? action[(idx + 2)..] : action;
    }

    private static string OutcomeWireName(DriveOutcome outcome) => outcome switch
    {
        DriveOutcome.Took => "took",
        DriveOutcome.Refused => "refused",
        DriveOutcome.Unsupported => "unsupported",
        _ => "took",
    };

    private static JsonNode SerializeState(object state)
    {
        var raw = JsonSerializer.Serialize(state, SerializerOptions);
        var node = JsonNode.Parse(raw);
        if (node is not JsonObject)
        {
            throw new SpockDriveException("state must serialize to a JSON object");
        }
        return node;
    }

    private static string EncodeError(string message)
    {
        var obj = new JsonObject { ["error"] = message };
        return obj.ToJsonString();
    }
}
