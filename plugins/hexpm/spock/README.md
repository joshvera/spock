# spock (Erlang / BEAM core)

Shared pure-Erlang/OTP 27+ Hex package for [`spock trace`](https://github.com/leostera/spock) conformance and [`spock test` (`mode = drive`)](https://github.com/leostera/spock) across the BEAM (used directly by Erlang, and as the shared backend for Elixir's `ex_unit_spock` and Gleam's `gleeunit_spock`).

- **Zero required dependencies** (uses OTP 27+ stdlib `json`).
- **Automatic `:telemetry` integration** when `telemetry` is running, with `$callers` / `parent` ownership so parallel tests and spawned child processes never cross-contaminate.
- **Strict coverage by default**: `?SPOCK` / `spock:expect/3` / `spock:assert_conforms/2` enforce `require_all_actions => true`, `require_all_fields => true`, and `max_stutters => 0` out of the box (opt out with `#{partial => true}`).
- **Built-in `spock_drive` (`spock:drive/1,2`) helper** for `spock test` (`mode = drive`) stdio JSON drivers (escript / rebar3).

## Install

In `rebar.config`:

```erlang
{profiles, [
    {test, [
        {deps, [{spock, "0.17.0"}]}
    ]}
]}.
```

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, or `spock_bin => "/path/to/spock"`.

## Usage

### 1. Emit observations from your code (via `:telemetry` or `spock:emit_*`)

Production code needs zero Spock dependency when emitting standard `:telemetry` events:

```erlang
telemetry:execute([spock, init], #{}, #{free => 2, held => 0}),
telemetry:execute([spock, step], #{}, #{action => <<"reserve">>, state => #{free => 1, held => 1}}).
```

Or use `spock:emit_init/1` and `spock:emit_step/2,3`, which automatically forward to `:telemetry` when running (and no-op in production when no test collector is active).

### 2. Verify with `?SPOCK` in EUnit (or `spock:expect/3` in Common Test)

```erlang
-module(ledger_tests).
-include_lib("eunit/include/eunit.hrl").
-include_lib("spock/include/spock.hrl").

conforms_test() ->
    ?SPOCK("spec/stock_ledger.spock", <<"conserved">>, fun() ->
        L0 = ledger:new(2),
        L1 = ledger:reserve(L0),
        ledger:cancel(L1)
    end).
```

### 3. Model-driven testing with `spock:drive/1,2` (`spock test`, `mode = drive`)

Write an escript (e.g. via `rebar3 escriptize`) calling `spock:drive/1`:

```erlang
main(_Args) ->
    spock:drive(#{
        reset => fun(_Meta) ->
            S = #{free => 2, held => 0},
            {ok, S, S}
        end,
        step => fun
            (<<"reserve">>, [], #{free := F, held := H}) when F > 0 ->
                S = #{free => F - 1, held => H + 1},
                {ok, S, S};
            (<<"cancel">>, [], #{free := F, held := H}) when H > 0 ->
                S = #{free => F + 1, held => H - 1},
                {ok, S, S};
            (Action, _Args, _S) ->
                {error, <<"invalid action: ", Action/binary>>}
        end
    }).
```

`spock_drive` strips `"State::"` prefixes by default (set `#{strip_prefix => false}` to keep qualified names), sanitizes state maps, and catches callback exceptions cleanly. Reference your escript in `.spock` with `runtime = exec;`:

```spock
test ledger_drive {
    model = conserved;
    mode = drive;
    runtime = exec;
    entry = "./_build/default/bin/my_driver";
    seeds = 20;
    steps = 30;
    coverage = strict;
}
```

### 4. Deterministic Simulation Testing (`spock_dst`, `mode = dst`)

`spock_dst` is a zero-dependency Erlang DST guest SDK compatible with both **AtomVM WASI** (`spock-dst-wasm`) and **standard Erlang/OTP**:

- **PRNG**: `rng_from_env/0`, `rng_from_seed/1` (SplitMix64), `rng_from_atomvm/0`, `rng_int/2`, `rng_range/3`, `rng_chance_pct/2`, `rng_choose/2`, `rng_shuffle/2`.
- **JSONL Trace Emitter**: `emit_init/1,2`, `emit_step/2,3,4`, `emitter_stdout/0`, `emitter_new/1` (zero external JSON dependency, sorted object keys).
- **`/dev/spock_ctl` Host Control Plane**: `ctl_connect/0,1`, `ctl_try_connect/0,1`, `ctl_vfs_*`, `ctl_time_*`, `ctl_net_*`, `ctl_faults_chaos/3`, `ctl_faults_clear/1`, `ctl_trace_*`, `ctl_snapshot_*` (uses `atomvm:posix_open/2` on AtomVM WASI and `file:open/2` on OTP).
- **Concurrency helpers**: process-based `spy_*` and cyclic deterministic `barrier_*`.

```erlang
R0 = spock_dst:rng_from_env(),
Ctl = spock_dst:ctl_try_connect(),
ok = spock_dst:emit_init(#{holder => -1, epoch => 0, held => false}),
{Wid, _R1} = spock_dst:rng_int(R0, 3),
ok = spock_dst:emit_step(<<"BeamLease::acquire">>, [Wid], #{holder => Wid, epoch => 1, held => true}),
case Ctl of undefined -> ok; _ -> spock_dst:ctl_close(Ctl) end.
```

### 5. Options (`?SPOCK/4`, `spock:expect/4`, `spock:assert_conforms/3`)

| Option | Default | Meaning |
| --- | --- | --- |
| `partial` | `false` | Set `true` to relax strict coverage defaults for partial scenarios |
| `require_all_actions` | `true` | Fail unless every leaf action in the model ran |
| `require_all_fields` | `true` | Fail unless every `State` field was observed |
| `max_stutters` | `0` | Maximum allowed pure-stutter observations |
| `init` | `undefined` | Pre-seed initial state when the system only emits transition events |
| `fields` | `true` | Set `false` for action-only mode (disables `require_all_fields`, emits `{}` states) |
| `telemetry` | `[spock]` | Domain event list (e.g. `[[ledger, init], [ledger, reserve]]`) or prefix atom |
| `gen_event` | `undefined` | Attach a scoped `spock_gen_event` handler to a `gen_event` manager |
| `map` | built-in | `fun(Event, Measurements, Metadata) -> {init, State} \| {step, Action, State} \| ignore` |
| `daemon` | `undefined` | `true` passes `--daemon` (warm `spock daemon` JIT reuse); `false` passes `--no-daemon` |
| `socket` | `undefined` | Explicit `spock daemon` Unix domain socket path (`--socket <PATH>`) |
| `spock_bin` | `$SPOCK_BIN` / `PATH` | Explicit path to the `spock` executable |
| `timeout` | `30000` | Subprocess timeout in ms |

## Example

See [`examples/stock_ledger`](examples/stock_ledger/) for a complete runnable Erlang project checked against `stock_ledger.spock`:

```sh
cd examples/stock_ledger
rebar3 eunit
rebar3 as failing eunit --module=failing_examples
```
