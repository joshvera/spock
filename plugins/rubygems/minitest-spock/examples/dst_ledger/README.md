# Ruby WASI DST Ledger Example (`Spock::Dst`)

End-to-end Deterministic Simulation Testing (DST) example running unmodified Ruby 3.4 inside `spock-dst-wasm --warm` against `spec/dst_ledger.spock`.

Exercises every component of `Spock::Dst`:

- **`Spock::Dst::Sqlite`** (`/dev/spock_sqlite`): real host SQLite 3 with transactions, `CHECK` constraints, and sub-ms per-seed `:memory:` snapshot restore.
- **`Spock::Dst::Ctl`** (`/dev/spock_ctl`): VFS power-loss recovery (`vfs_power_loss`), transient `EIO` write-fault injection (`vfs_inject_write_err`), virtual monotonic clock advance (`time_advance_ms`), backward/forward NTP wall-clock jumps (`time_jump_wall_ms`), host tracing (`trace_enable`), and named mid-run snapshots (`snapshot_save` / `snapshot_restore`).
- **`Spock::Dst::Spy`**: block-scoped programmable spy (`sequence`, `raise_error`, `call_through`) with automatic restoration.
- **`Spock::Dst::Barrier`**: deterministic Ruby `Fiber`-based race barrier coordinating concurrent debits.
- **`Spock::Dst.warm_loop`** (`/dev/spock_seed`): boots Ruby + SQLite schema once, then executes 30 deterministic seeds in seconds.

## Setup (Ruby 3.4 WASI runtime)

Download the official `ruby.wasm` WASI Preview 1 tarball (not committed to git) into `build/ruby-wasi/`:

```sh
mkdir -p build
curl -fsSL \
  https://github.com/ruby/ruby.wasm/releases/latest/download/ruby-3.4-wasm32-unknown-wasip1-full.tar.gz \
  | tar -xz -C build
mv build/ruby-3.4-wasm32-unknown-wasip1-full build/ruby-wasi
```

(If you already have an unpacked `ruby-3.4-wasm32-unknown-wasip1-full` directory locally, symlink it to `build/ruby-wasi`.)

Requires `spock` and `spock-dst-wasm` on `PATH`.

## Run

From this directory (`minitest-spock/examples/dst_ledger`):

```sh
# Run both tests:
#   1. ruby_wasi_dst_ledger            (30 seeds, coverage = strict -> PASS)
#   2. ruby_wasi_dst_ledger_toctou_bug (Fiber Barrier TOCTOU lost update, expect = diverges -> PASS)
spock test spec/dst_ledger.spock

# Deterministic single-seed replay
spock test spec/dst_ledger.spock --filter ruby_wasi_dst_ledger_toctou_bug --seed 0
spock test spec/dst_ledger.spock --filter ruby_wasi_dst_ledger --seed 17
```
