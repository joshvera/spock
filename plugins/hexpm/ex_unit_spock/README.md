# ex_unit_spock (Elixir / ExUnit)

Elixir ExUnit `@spock` annotation and `:telemetry` bridge for [`spock trace`](https://github.com/leostera/spock), backed by the shared pure-Erlang [`:spock`](../spock/) BEAM core.

- **One-line tests**: annotate any ExUnit test with `@spock "spec/ledger.spock", model: "conserved"`.
- **Zero Spock dependency in production**: emit standard `:telemetry.execute/3` events from your modules or `GenServer`s.
- **Full `async: true` isolation**: uses `$callers` + OTP `parent` ancestry so `start_supervised!` GenServers and `Task.async` children route only to their owning test.
- **Strict coverage by default**: `require_all_actions: true`, `require_all_fields: true`, and `max_stutters: 0` are on by default (opt out with `partial: true`).

## Install

Add `:ex_unit_spock` to your test dependencies in `mix.exs`:

```elixir
def deps do
  [
    {:telemetry, "~> 1.0"},
    {:ex_unit_spock, "~> 0.17", only: :test}
  ]
end
```

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, or `config :ex_unit_spock, spock_bin: "/path/to/spock"`.
For local development against an unpublished `:spock` Erlang checkout, set `SPOCK_PATH=/path/to/spock` (or place it at `../spock`).

## Usage

### 1. Production code emits standard `:telemetry`

```elixir
defmodule Ledger do
  def new(free) do
    s = %{free: free, held: 0}
    :telemetry.execute([:spock, :init], %{}, s)
    s
  end

  def reserve(%{free: f, held: h}) do
    s = %{free: f - 1, held: h + 1}
    :telemetry.execute([:spock, :step], %{}, %{action: "reserve", state: s})
    s
  end

  def cancel(%{free: f, held: h}) do
    s = %{free: f + 1, held: h - 1}
    :telemetry.execute([:spock, :step], %{}, %{action: "cancel", state: s})
    s
  end
end
```

Or emit your own domain events (`[:ledger, :init]`, `[:ledger, :reserve]`, `[:ledger, :cancel]`) and configure them once in `config/test.exs` or `use Spock, telemetry: [[:ledger, :init], [:ledger, :reserve], [:ledger, :cancel]]`.

### 2. One-line ExUnit tests

```elixir
defmodule LedgerTest do
  use ExUnit.Case, async: true
  use Spock

  @spock "spec/stock_ledger.spock", model: "conserved"
  test "reserve and cancel conform" do
    Ledger.new(2)
    |> Ledger.reserve()
    |> Ledger.cancel()
  end

  @spock "spec/stock_ledger.spock", model: "conserved", partial: true
  test "reserve alone (partial trace)" do
    Ledger.new(2) |> Ledger.reserve()
  end
end
```

## Options

All `@spock` options also work on `Spock.assert_conforms/3`:

- `model:` — target model name in the `.spock` file
- `init:` — pre-seed the initial state map (for systems that only emit transition events, e.g. `Oban.Sonar`)
- `telemetry:` — domain `:telemetry` event list to subscribe to alongside built-in `[:spock, ...]`. Raw metadata is auto-sanitized (PIDs, refs, funs, and nested structs like `%Oban.Config{}` are dropped cleanly), and a `:start` event as line 1 is treated as `:init` automatically.
- `fields: false` — action-only mode (emits `state: {}` and disables `require_all_fields`, ideal for event-only telemetry protocols like `ThousandIsland`)
- `partial: true` — opt out of strict coverage defaults (`require_all_actions`, `require_all_fields`, `max_stutters: 0`)
- `gen_event:` — attach to an Erlang `gen_event` manager for the duration of the test
- `map:` — optional escape hatch `fn event, measurements, metadata -> {:init, state} | {:step, action, state} | :ignore end`
- `daemon:` — `true` passes `--daemon` (routes verification through `spock daemon` for warm JIT reuse), `false` passes `--no-daemon`. Also configurable via `SPOCK_DAEMON=1|0` or `config :ex_unit_spock, daemon: true`.
- `socket:` — override the `spock daemon` Unix domain socket path (`--socket`), or set `SPOCK_SOCKET`.

## Model-Driven Testing (`spock test`, `mode = drive`)

Use `Spock.Drive.serve/1` (or `Spock.drive/1`) to expose any Elixir module or GenServer to `spock test` (`mode = drive`) over line-delimited JSON stdio:

```elixir
Spock.Drive.serve(
  reset: fn _ctx -> StockLedger.new(2) end,
  step: fn ledger, action, _args ->
    case action do
      "reserve" -> StockLedger.reserve(ledger)
      "cancel" -> StockLedger.cancel(ledger)
      other -> {:error, "unknown action: #{other}"}
    end
  end,
  snapshot: &StockLedger.snapshot/1
)
```

`Spock.Drive` automatically strips qualified `"State::"` prefixes, silences `Logger` on `:stdio`, and encodes `{:error, reason}` or raised exceptions as `{"error": "..."}` replies.

## Deterministic Simulation Testing (`spock test`, `mode = dst`)

`Spock.Dst` provides a zero-dependency guest SDK that runs identically on **AtomVM WASI** (`spock-dst-wasm`) and **standard Elixir/OTP** (no `Jason`, `Poison`, `File`, `String`, `Agent`, or `GenServer` required):

- `Spock.Dst.Ctl` — `/dev/spock_ctl` host control-plane client (`vfs_power_loss/1`, `vfs_inject_write_err/2`, `vfs_inject_torn_write/2`, `vfs_set_max_bytes/2`, `vfs_corrupt_file/4`, `vfs_stats/1`, `time_now/1`, `time_advance_ms/2`, `time_jump_wall_ms/2`, `net_*`, `faults_chaos/3`, `faults_clear/1`, `trace_enable/2`, `trace_read/2`, `snapshot_save/2`, `snapshot_restore/2`). Uses `:atomvm.posix_open/2` on AtomVM WASI and `:file.open/2` on OTP.
- `Spock.Dst.Rng` — deterministic PRNG wrapping `:atomvm.random/0` on AtomVM WASI and SplitMix64 (matching `spock_trace::dst::Rng` bit-for-bit) on OTP or via `Rng.from_seed/1`.
- `Spock.Dst.Emitter` — zero-dependency JSONL trace emitter (`init/1,2`, `step/2,3,4`) with deterministic sorted object keys.
- `Spock.Dst.Spy` — process-based programmable spy (`return/2`, `call_through/1`, `push/2`, `invoke/3`, `calls/1`).
- `Spock.Dst.Barrier` — process-based cyclic deterministic race barrier (`start/2`, `arrive/3`, `order: :fifo | :reverse | :sort_by_id | {:seed, n} | [ids]`).

```elixir
alias Spock.Dst.{Ctl, Emitter, Rng}

rng = Rng.from_env()
ctl = Ctl.try_connect()
Emitter.init(%{holder: -1, epoch: 0, held: false})
{wid, rng} = Rng.int(rng, 3)
Emitter.step("BeamLease::acquire", [wid], %{holder: wid, epoch: 1, held: true})
if ctl, do: Ctl.close(ctl)
```

## Examples

- [`examples/stock_ledger`](examples/stock_ledger/) — standalone Mix project testing both a pure `Ledger` module and a `GenServer` concurrently under `async: true`:

  ```sh
  cd examples/stock_ledger
  mix deps.get && mix test
  ```

- [`examples/dst_lease`](examples/dst_lease/) — end-to-end multi-process Elixir actor system (Coordinator + Workers + ETS + `:erlang.monitor` + `:timer.sleep` virtual time-warp) verified with `spock test` (`mode = dst; runtime = wasm`) on AtomVM WASI and `mix test` on OTP.
