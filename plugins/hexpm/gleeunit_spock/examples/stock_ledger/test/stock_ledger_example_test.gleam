import gleeunit
import gleeunit_spock as spock
import ledger

const spec = "spec/stock_ledger.spock"

pub fn main() -> Nil {
  gleeunit.main()
}

pub fn reserve_and_cancel_conforms_test() {
  use <- spock.expect(spec, model: "conserved")

  let _ =
    ledger.new(2)
    |> ledger.reserve()
    |> ledger.cancel()
  Nil
}

pub fn partial_run_passes_when_opted_in_test() {
  let opts = spock.defaults() |> spock.with_model("conserved") |> spock.partial()
  use <- spock.expect_with(spec, opts)

  let _ =
    ledger.new(2)
    |> ledger.reserve()
  Nil
}
