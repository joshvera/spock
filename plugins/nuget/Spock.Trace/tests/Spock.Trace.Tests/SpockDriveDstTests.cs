using System.Text.Json;
using System.Text.Json.Nodes;
using Spock.Trace;
using Xunit;

namespace Spock.Trace.Tests;

public sealed class SpockDriveDstTests
{
    private sealed record LedgerState(int Free, int Held);

    private sealed class LedgerDriver : ISpockDriver
    {
        public List<DriveResetContext> Contexts { get; } = new();
        private int _free = 2;
        private int _held;

        public object Reset(DriveResetContext context)
        {
            Contexts.Add(context);
            _free = 2;
            _held = 0;
            return new LedgerState(_free, _held);
        }

        public DriveStepResult Step(string action, IReadOnlyList<JsonElement> args)
        {
            switch (action)
            {
                case "reserve":
                {
                    var delta = args.Count > 0 ? args[0].GetInt32() : 1;
                    if (_free < delta)
                    {
                        return new DriveStepResult(new LedgerState(_free, _held), DriveOutcome.Refused);
                    }
                    _free -= delta;
                    _held += delta;
                    return new DriveStepResult(new LedgerState(_free, _held));
                }
                case "cancel":
                {
                    if (_held <= 0) throw new SpockDriveException("no held stock");
                    _held -= 1;
                    _free += 1;
                    return new DriveStepResult(new LedgerState(_free, _held));
                }
                default:
                    throw new SpockDriveException($"unknown action: {action}");
            }
        }
    }

    [Fact]
    public void SpockDrive_HandlesResetStepRefusalErrorAndQuit()
    {
        var input = string.Join("\n", new[]
        {
            """{"op":"reset","run":2,"seed":42,"faults":{"drop":10}}""",
            """{"op":"step","action":"State::reserve","args":[1]}""",
            """{"op":"step","action":"State::reserve","args":[5]}""",
            """{"op":"step","action":"State::cancel","args":[]}""",
            """{"op":"step","action":"State::bogus","args":[]}""",
            """{"op":"quit"}""",
            """{"op":"step","action":"State::reserve","args":[]}""",
        }) + "\n";

        var driver = new LedgerDriver();
        using var reader = new StringReader(input);
        using var writer = new StringWriter();
        SpockDrive.Serve(driver, reader, writer);

        var lines = writer.ToString()
            .Split('\n', StringSplitOptions.RemoveEmptyEntries)
            .Select(l => JsonNode.Parse(l)!.AsObject())
            .ToList();

        Assert.Equal(5, lines.Count);
        Assert.Single(driver.Contexts);
        Assert.Equal(42L, driver.Contexts[0].Seed);
        Assert.Equal(2, lines[0]["state"]!["free"]!.GetValue<int>());
        Assert.Equal("took", lines[1]["outcome"]!.GetValue<string>());
        Assert.Equal(1, lines[1]["state"]!["held"]!.GetValue<int>());
        Assert.Equal("refused", lines[2]["outcome"]!.GetValue<string>());
        Assert.Equal(2, lines[3]["state"]!["free"]!.GetValue<int>());
        Assert.Contains("unknown action", lines[4]["error"]!.GetValue<string>());
    }

    [Fact]
    public void DstSdk_EnvRngEmitterAndCtlWorkDeterministically()
    {
        var env = new Dictionary<string, string>
        {
            ["SPOCK_SEED"] = "42",
            ["SPOCK_STEPS"] = "25",
            ["SPOCK_FAULTS"] = """{"crash":20}""",
        };
        Assert.Equal(42UL, DstEnv.Seed(env: env));
        Assert.Equal(25, DstEnv.Steps(env: env));
        Assert.Equal(20, DstEnv.FaultPct("crash", env));
        Assert.Equal(0, DstEnv.FaultPct("missing", env));
        Assert.True(DstEnv.IsDst(env));

        var rngA = new DstRng(42UL);
        var rngB = new DstRng(42UL);
        Assert.Equal(rngA.NextUInt64(), rngB.NextUInt64());
        var items = new List<int> { 1, 2, 3, 4 };
        rngA.Shuffle(items);
        Assert.Equal(new HashSet<int> { 1, 2, 3, 4 }, items.ToHashSet());

        using var sw = new StringWriter();
        var emitter = new DstEmitter(sw);
        emitter.EmitInit(new LedgerState(2, 0));
        emitter.EmitStep("reserve", new LedgerState(1, 1), new object?[] { 1 });
        var emitted = sw.ToString().Split('\n', StringSplitOptions.RemoveEmptyEntries);
        Assert.Equal(2, emitted.Length);
        Assert.Contains("\"free\":2", emitted[0]);
        Assert.Contains("\"action\":\"reserve\"", emitted[1]);

        using var ctl = new DstCtl(req =>
        {
            if (req.Contains("\"op\":\"ping\"")) return """{"ok":true,"host":"spock-dst-wasm"}""";
            if (req.Contains("\"op\":\"time.advance\"")) return """{"ok":true,"wall_ms":100}""";
            return """{"ok":false,"error":"unsupported"}""";
        });
        Assert.Equal("spock-dst-wasm", ctl.Ping()["host"]!.GetValue<string>());
        Assert.Equal(100, ctl.TimeAdvance(100)["wall_ms"]!.GetValue<int>());
        Assert.Throws<DstCtlException>(() => ctl.VfsPowerLoss());
    }
}
