# C# / xUnit

Check an observed warehouse run with the existing `spock trace` CLI. `Warehouse` is the implementation; `TraceRecorder` copies its fields after each call. Every attempt allocates its own warehouse and recorder. The spec is an unchanged copy of `examples/stock_ledger.spock`; checks select `conserved`, never the bug model.

## Run

Requires .NET SDK **11.0.100** or a later 11.0 feature band, and Spock 0.13.0 on `PATH` (or an executable path in `SPOCK_BIN`). No package is published by this sample.

```sh
cd integrations/csharp
dotnet test Spock.Trace.csproj --disable-build-servers

# Intentional red xUnit run: drops the free-unit credit on cancel.
SPOCK_DROP_CREDIT=1 dotnet test Spock.Trace.csproj --no-restore \
  --filter FullyQualifiedName~Cancelling_returns_the_reserved_unit --disable-build-servers

# Repair: return the unit again; the same assertion passes with a fresh attempt.
SPOCK_DROP_CREDIT=0 dotnet test Spock.Trace.csproj --no-restore --disable-build-servers
```

The full suite also checks healthy → dropped-credit → repaired attempts in one test, recorder isolation and sealing, and a malformed trace (checker error, not evidence of divergence). The injected cancel is rejected at record 3 with exit 14 against `conserved`. Missing executables, malformed reports, usage errors, and checker errors cannot satisfy that negative assertion. The subprocess uses an argv list, drains both output streams, and kills/reaps the child on cancellation or its 20-second deadline. It buffers these small sample traces; this is not a general-purpose streaming client or RFD0013's proposed runner-neutral core.

The emitted NDJSON starts with `{"state":{"free":2,"held":0}}`; subsequent lines contain `action`, `args: []`, and the observed post-state. The command is:

```sh
spock trace stock_ledger.spock - --model conserved --json
```

**CLI finding:** `spock trace` on the frozen 0.13.0 binary does not accept `--no-cache`: after the subcommand it exits 2 without a report; before it, `trace` is misread as a suite path. Trace does not use the suite cache, so the integration omits that flag, not the check.

The decoder checks version 1, model, counters, and the exit/outcome pair: `0/matches`, `14/diverges`, `12/invariant`, `13/step_property`, `16/coverage`, `150/error`. `expect` does not turn a rejected observation into a pass. A finite match is **not an all-runs or liveness proof**.

### Isolated SDK installation

If .NET is missing, install it without changing the system. Keep downloads and caches local (use your trial runner around installation and test commands when required):

```sh
export CSHARP_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/spock-csharp"
mkdir -p "$CSHARP_CACHE/tmp" "$CSHARP_CACHE/config"
export TMPDIR="$CSHARP_CACHE/tmp"
export XDG_CONFIG_HOME="$CSHARP_CACHE/config"
export DOTNET_ROOT="$CSHARP_CACHE/dotnet"
export DOTNET_CLI_HOME="$CSHARP_CACHE/dotnet-home"
export NUGET_PACKAGES="$CSHARP_CACHE/nuget"
export NUGET_HTTP_CACHE_PATH="$CSHARP_CACHE/nuget-http"
export DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1 DOTNET_NOLOGO=1
export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_MULTILEVEL_LOOKUP=0
export MSBUILDDISABLENODEREUSE=1
curl -fsSL https://dot.net/v1/dotnet-install.sh -o "$CSHARP_CACHE/dotnet-install.sh"
bash "$CSHARP_CACHE/dotnet-install.sh" --version 11.0.100 \
  --install-dir "$DOTNET_ROOT" --architecture arm64 --no-path
export PATH="$DOTNET_ROOT:$PATH"
```

Use `--architecture x64` instead on an x64 host. Tested on macOS arm64 with SDK 11.0.100, xUnit 2.9.3, its VS adapter 3.1.5, and Microsoft.NET.Test.Sdk 17.14.1.
