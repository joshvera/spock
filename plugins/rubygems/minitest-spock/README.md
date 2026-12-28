# minitest-spock (RubyGems)

Thin Minitest adapter for [`spock-trace`](../spock-trace/) and [`spock trace`](https://github.com/leostera/spock).

- **Block-scoped (`assert_spock`) & lifecycle-hook (`expect_spock`) assertions**: automatically detach hooks and check conformance on completion, skipping the check if the test already failed or skipped.
- **Zero-annotation production code**: works with stdlib `::Logger` (`rec.logger`), `ActiveSupport::Notifications` (`notifications:`), and explicit hooks (`rec.init`, `rec.step`, `rec.observe`).
- **Strict coverage by default**: `require_all_actions: true`, `require_all_fields: true`, `max_stutters: 0` (opt out with `partial: true` or `fields: false`).

## Install

```sh
gem install minitest-spock
```

Or in your `Gemfile`:

```ruby
group :test do
  gem "minitest-spock", "~> 0.17"
end
```

Requires the `spock` CLI on `PATH`, via `SPOCK_BIN`, or `spock_bin:`.

## Usage

Requiring `minitest/spock` adds `assert_spock`, `expect_spock`, and `assert_conforms_to_spec` to `Minitest::Test`:

```ruby
require "minitest/autorun"
require "minitest/spock"

class StockLedgerTest < Minitest::Test
  SPEC = "spec/stock_ledger.spock"

  # Block-scoped (returns Spock::Trace::Report)
  def test_reserve_and_cancel_conform
    assert_spock(SPEC, model: "conserved") do |rec|
      ledger = StockLedger.new(2, logger: rec.logger)
      ledger.reserve
      ledger.cancel
    end
  end

  # Lifecycle-hook style (verified automatically in before_teardown)
  def test_lifecycle_expectation
    rec = expect_spock(SPEC, model: "conserved")
    ledger = StockLedger.new(2, logger: rec.logger)
    ledger.reserve
    ledger.cancel
  end

  # Partial scenario opt-out
  def test_partial_reserve
    assert_spock(SPEC, model: "conserved", partial: true) do |rec|
      ledger = StockLedger.new(2, logger: rec.logger)
      ledger.reserve
    end
  end
end
```

## Deterministic Simulation Testing (`Spock::Dst`)

Requiring `minitest/spock` also loads and re-exports `Spock::Dst` as `Minitest::Spock::Dst` (`Ctl`, `Sqlite`, `warm_loop`, `Rng`, `Emitter`, `Spy`, `Barrier`) for running Ruby / Rails DST inside `spock-dst-wasm`.

## Examples

- [`examples/stock_ledger`](examples/stock_ledger/) — standalone Minitest trace validation example (passing tests + intentionally failing divergence, invariant, and coverage diagnostics):

```sh
cd examples/stock_ledger
ruby -I../../../spock-trace/lib -I../../lib test/stock_ledger_test.rb
SPOCK_FAILING_EXAMPLES=1 ruby -I../../../spock-trace/lib -I../../lib test/failing_examples_test.rb
```

- [`examples/dst_ledger`](examples/dst_ledger/) — end-to-end Ruby 3.4 WASI DST example (`spock test` with `mode = dst; runtime = wasm`, `--warm`, SQLite 3, VFS power loss & `EIO`, NTP clock jumps, `Spy`, and `Fiber` `Barrier` TOCTOU bug detection):

```sh
cd examples/dst_ledger
spock test spec/dst_ledger.spock
spock test spec/dst_ledger.spock --filter ruby_wasi_dst_ledger_toctou_bug --seed 0
```
