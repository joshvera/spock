import gleeunit_spock as spock
import ledger

const spec = "spec/stock_ledger.spock"

/// Intentionally failing demo — run with:
///   gleam run -m failing_demo --target erlang
///   gleam run -m failing_demo --target javascript
pub fn main() -> Nil {
  use <- spock.expect(spec, model: "conserved")

  let _ =
    ledger.new(2)
    |> ledger.reserve()
    |> ledger.cancel_buggy()
  Nil
}
