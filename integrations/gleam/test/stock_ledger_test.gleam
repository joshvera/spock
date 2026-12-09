import gleeunit
import stock_ledger.{DropCredit, ReturnUnit}
import trace

pub fn main() -> Nil {
  gleeunit.main()
}

// Run this same assertion healthy, with the injected fault, then repaired.
pub fn reservation_conforms_test() {
  let cancellation = case trace.drop_credit() {
    True -> DropCredit
    False -> ReturnUnit
  }
  trace.observe(cancellation)
  |> trace.assert_matches
}

pub fn dropped_credit_diverges_at_cancel_test() {
  let report = trace.observe(DropCredit) |> trace.check
  assert report.status == 14
  assert report.kind == "diverges"
  assert report.line == 3
  assert report.matched == 2
}

pub fn independent_attempts_match_after_repair_test() {
  let healthy = trace.observe(ReturnUnit)
  let broken = trace.observe(DropCredit)
  let repaired = trace.observe(ReturnUnit)
  trace.assert_matches(healthy)
  let report = trace.check(broken)
  assert report.status == 14
  assert report.kind == "diverges"
  assert report.line == 3
  assert report.matched == 2
  trace.assert_matches(repaired)
  // A later attempt cannot overwrite an earlier observation.
  assert healthy == repaired
  assert broken != repaired
}

pub fn warehouse_rejects_unavailable_units_test() {
  assert stock_ledger.cancel(stock_ledger.new(), ReturnUnit) == Error(Nil)
  let assert Ok(one) = stock_ledger.reserve(stock_ledger.new())
  let assert Ok(two) = stock_ledger.reserve(one)
  assert stock_ledger.reserve(two) == Error(Nil)
}
