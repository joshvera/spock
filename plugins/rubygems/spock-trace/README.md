# spock-trace (RubyGems)

Zero-dependency pure-Ruby core bridging stdlib `::Logger`, `ActiveSupport::Notifications`, and explicit state hooks to [`spock trace`](https://github.com/leostera/spock).

- **Zero runtime dependencies** (stdlib only; compatible with Ruby 2.6+ and Ruby 3.x).
- **Zero-annotation production code**: inject `rec.logger` (a real `::Logger` subclass), subscribe to `ActiveSupport::Notifications` with `notifications:`, or feed thread-safe `rec.init` / `rec.step` / `rec.observe` from custom hooks (e.g. `Semian.subscribe`, `Sidekiq::JobRetry`).
- **Strict coverage by default**: `Spock::Trace.expect` and `Spock::Trace.assert_conforms` enforce `require_all_actions: true`, `require_all_fields: true`, and `max_stutters: 0` automatically (opt out with `partial: true` or `fields: false`).
- **Rich multi-line diagnostics**: formats `why:` field diffs, `trace:` step timelines, and coverage `hint:` messages.

## Install

```sh
gem install spock-trace
```

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, or `spock_bin:`.

## Usage

### 1. With stdlib `::Logger` (zero Spock dependency in production code)

```ruby
require "spock/trace"

Spock::Trace.expect("spec/stock_ledger.spock", model: "conserved") do |rec|
  ledger = StockLedger.new(2, logger: rec.logger)
  ledger.reserve
  ledger.cancel
end
```

### 2. With prose logs (`logger_mapper:`) — e.g. Sidekiq / Semian

```ruby
mapper = lambda do |msg|
  case msg
  when "start" then [:step, "start", { status: "Running" }]
  when "done"  then [:step, "done",  { status: "Idle" }]
  end
end

Spock::Trace.expect(
  "spec/job.spock",
  model: "job_retry",
  init: { status: "Idle" },
  logger_mapper: mapper
) do |rec|
  config.logger = rec.logger
  run_job!
end
```

### 3. With `ActiveSupport::Notifications` (Rails / Solid Queue)

```ruby
Spock::Trace.expect(
  "spec/queue.spock",
  model: "queue",
  init: { ready: 2, claimed: 0, finished: 0 },
  notifications: /\.solid_queue\z/
) do
  SolidQueue::ClaimedExecution.claim(job_ids)
end
```

Non-JSON Ruby objects in notification payloads (`ActiveRecord` records, `Time`, `Exception`, `Proc`, `Thread`, `Float::NAN`) are automatically sanitized or safely dropped.

### 4. Model-driven testing (`spock test` with `mode = drive`)

```ruby
require "spock/trace"

Spock::Trace.drive(
  reset: ->(run:, seed:, faults:) { StockLedger.new(2) },
  state: ->(ledger) { ledger.snapshot }
)
```

Or with explicit action handlers (automatically strips `State::` prefixes and recovers errors into `{"error": ...}`):

```ruby
Spock::Trace.drive do |d|
  ledger = nil
  d.on_reset { ledger = StockLedger.new(2); ledger.snapshot }
  d.on("reserve") { ledger.reserve; ledger.snapshot }
  d.on("cancel")  { ledger.cancel; ledger.snapshot }
end
```

### Options

| Option | Default | Meaning |
| --- | --- | --- |
| `model:` | `nil` | Named model in the `.spock` file (`--model`) |
| `partial:` | `false` | Relax strict coverage defaults for partial scenarios |
| `fields:` | `true` | Pass `false` for action-only mode (emits `{}` states, disables `require_all_fields`) |
| `init:` | `nil` | Pre-seed initial state for systems without an `init` event |
| `logger_mapper:` | `nil` | Translate prose `Logger` messages into Spock events |
| `notifications:` | `nil` | Subscribe to `ActiveSupport::Notifications` pattern(s) (or `true` for `/\Aspock\./`) |
| `mapper:` | `nil` | Translate notification/log events into `[:init, state]`, `[:step, action, state]`, or `nil` |
| `coverage:` | `nil` | Suite-wide `Spock::Trace::CoverageTracker` |
| `spock_bin:` | `$SPOCK_BIN` / `PATH` | Explicit path to the `spock` executable |
| `daemon:` | `nil` / `$SPOCK_DAEMON` | Pass `true` (`--daemon`) to reuse warm `spock daemon`, or `false` (`--no-daemon`) |
| `socket:` | `nil` | Override the `spock daemon` Unix socket path (`--socket`) |
| `timeout:` | `30` | Subprocess timeout in seconds |

### 5. Deterministic Simulation Testing (`Spock::Dst` for `spock-dst-wasm`)

`spock-trace` ships a zero-dependency pure-Ruby DST SDK under `Spock::Dst` (compatible with Ruby 2.6+ and `ruby.wasm`):

- **`Spock::Dst::Ctl`**: `/dev/spock_ctl` JSON-lines client (`vfs_power_loss`, `vfs_inject_write_err`, `vfs_inject_torn_write`, `vfs_set_max_bytes`, `vfs_corrupt_file`, `vfs_stats`, `time_now`, `time_advance_ms`, `time_jump_wall_ms`, `net_partition`, `net_heal`, `faults_chaos`, `faults_clear`, `trace_enable`, `trace_read`, `snapshot_save`, `snapshot_restore`).
- **`Spock::Dst::Sqlite`**: deterministic pure-Ruby client for `/dev/spock_sqlite` (host SQLite 3 with transactions, SQL UDFs, BLOBs, and sub-ms `:memory:` snapshot/restore).
- **`Spock::Dst.warm_loop`**: `/dev/spock_seed` loop for `--warm` (boots Ruby/Rails once, yields `seed, steps, faults` per seed; falls back to `SPOCK_SEED`/`SPOCK_STEPS` natively).
- **`Spock::Dst::Rng` & `Spock::Dst::Emitter`**: deterministic SplitMix64 PRNG and JSONL `init`/`step` trace emitter.
- **`Spock::Dst::Spy`**: `Module#prepend` / singleton-method programmable spy with block-scoped auto-restore (`call_through`, `return_value`, `raise_error`, `sequence`, `calls`).
- **`Spock::Dst::Barrier`**: deterministic Ruby `Fiber`-based race barrier (`spawn`, `arrive`/`wait`, `yield`, `run`, `Barrier.race`).

```ruby
require "spock/dst"

ctl = Spock::Dst::Ctl.connect
db  = Spock::Dst::Sqlite.open
db.execute_batch("CREATE TABLE accounts (id TEXT PRIMARY KEY, balance INTEGER NOT NULL);")
ctl.snapshot_save("boot")

Spock::Dst.warm_loop(default_steps: 25) do |seed, steps, _faults|
  ctl.snapshot_restore("boot")
  rng = Spock::Dst::Rng.from_seed(seed)
  out = Spock::Dst::Emitter.stdout

  Spock::Dst::Spy.on(notifier, :emit) do |spy|
    spy.sequence([:raise, IOError, "timeout"], :call_through)
    # ... run deterministic simulation steps & emit JSONL ...
  end

  Spock::Dst::Barrier.race(
    {
      a: ->(b) { b.arrive(:go); debit(db, 1) },
      b: ->(b) { b.arrive(:go); debit(db, 2) }
    },
    rng: rng
  )
  out.flush
end
```
