# gleeunit_spock (Gleam)

Zero-dependency, dual-target (Erlang & JavaScript) Gleam Hex package bridging `gleeunit` with [`spock trace`](https://github.com/leostera/spock) and [`spock test` (`mode = drive`)](https://github.com/leostera/spock).

- **One-line trace tests**: `use <- spock.expect("spec/stock_ledger.spock", model: "conserved")`.
- **Model-driven `mode = drive` stdio helper**: `spock.drive(spock.Driver(reset: ..., step: ...))` works on both Erlang (OTP 27+) and JavaScript (Node).
- **Optional `spock daemon` control**: `spock.defaults() |> spock.with_daemon()` (`--daemon`) or `spock.without_daemon()` (`--no-daemon`).
- **Optional BEAM `:telemetry` forwarding**: on Erlang, `spock.emit_init` / `spock.emit_step` / `spock.emit_observe` forward to `:telemetry` when loaded without requiring `:telemetry` as a dependency.
- **Strict coverage by default**: `require_all_actions: True`, `require_all_fields: True`, and `max_stutters: Some(0)` are on by default (opt out with `spock.defaults() |> spock.partial()`).

## Install

```sh
gleam add --dev gleeunit_spock
```

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, or `spock.with_spock_bin` (and Erlang/OTP 27+ on the Erlang target for built-in `json`).

## Usage

### 1. Emit observations from your module (`spock trace`)

```gleam
import gleeunit_spock as spock

pub type Ledger {
  Ledger(free: Int, held: Int)
}

fn snapshot(l: Ledger) {
  [#("free", spock.int(l.free)), #("held", spock.int(l.held))]
}

pub fn new(free: Int) -> Ledger {
  let l = Ledger(free: free, held: 0)
  spock.emit_init(snapshot(l))
  l
}

pub fn reserve(l: Ledger) -> Ledger {
  let next = Ledger(free: l.free - 1, held: l.held + 1)
  spock.emit_step("reserve", snapshot(next))
  next
}

pub fn cancel(l: Ledger) -> Ledger {
  let next = Ledger(free: l.free + 1, held: l.held - 1)
  spock.emit_step("cancel", snapshot(next))
  next
}
```

### 2. One-line `gleeunit` test

```gleam
import gleeunit_spock as spock
import ledger

pub fn conforms_test() {
  use <- spock.expect("spec/stock_ledger.spock", model: "conserved")

  let _ =
    ledger.new(2)
    |> ledger.reserve()
    |> ledger.cancel()
  Nil
}
```

### 3. Model-driven testing (`spock test` with `mode = drive`)

```gleam
import gleam/list
import gleam/result
import gleeunit_spock as spock
import ledger

pub fn main() -> Nil {
  let buggy = list.contains(spock.cli_args(), "--buggy")
  spock.drive(spock.Driver(
    reset: fn(_ctx) {
      let l = ledger.new(2)
      Ok(#(l, ledger.snapshot(l)))
    },
    step: fn(l, action, _args) {
      let next = case action {
        "reserve" -> Ok(ledger.reserve(l))
        "cancel" -> Ok(case buggy {
          True -> ledger.cancel_buggy(l)
          False -> ledger.cancel(l)
        })
        other -> Error("unknown action: " <> other)
      }
      result.map(next, fn(n) { #(n, ledger.snapshot(n)) })
    },
  ))
}
```

## Example

See [`examples/stock_ledger`](examples/stock_ledger/) for a standalone runnable Gleam project tested on both Erlang and JavaScript:

```sh
cd examples/stock_ledger
gleam test --target erlang
gleam test --target javascript
```
