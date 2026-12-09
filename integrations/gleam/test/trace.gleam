import gleam/dynamic.{type Dynamic}
import gleam/dynamic/decode
import gleam/int
import stock_ledger.{type Cancellation, type Snapshot}

pub type Report {
  Report(
    status: Int,
    version: Int,
    model: String,
    states: Int,
    matched: Int,
    kind: String,
    line: Int,
  )
}

// This is a fixture-specific subprocess seam, not a second checker.
@external(javascript, "./spock_ffi.mjs", "run")
fn run(input: String) -> Dynamic

@external(javascript, "./spock_ffi.mjs", "drop_credit")
pub fn drop_credit() -> Bool

fn state_json(state: Snapshot) -> String {
  "{\"free\":"
  <> int.to_string(state.free)
  <> ",\"held\":"
  <> int.to_string(state.held)
  <> "}"
}

pub fn observe(cancellation: Cancellation) -> String {
  // Every invocation owns fresh application state and immutable observations.
  let warehouse = stock_ledger.new()
  let initial =
    "{\"state\":" <> state_json(stock_ledger.snapshot(warehouse)) <> "}\n"
  let assert Ok(warehouse) = stock_ledger.reserve(warehouse)
  let reserved =
    "{\"action\":\"reserve\",\"args\":[],\"state\":"
    <> state_json(stock_ledger.snapshot(warehouse))
    <> "}\n"
  let assert Ok(warehouse) = stock_ledger.cancel(warehouse, cancellation)
  let cancelled =
    "{\"action\":\"cancel\",\"args\":[],\"state\":"
    <> state_json(stock_ledger.snapshot(warehouse))
    <> "}\n"
  initial <> reserved <> cancelled
}

pub fn check(input: String) -> Report {
  let decoder = {
    use status <- decode.field("status", decode.int)
    use report <- decode.field("report", {
      use version <- decode.field("version", decode.int)
      use model <- decode.field("model", decode.string)
      use states <- decode.field("states", decode.int)
      use matched <- decode.field("matched", decode.int)
      use outcome <- decode.field("outcome", {
        use kind <- decode.field("kind", decode.string)
        use line <- decode.optional_field("line", -1, decode.int)
        decode.success(#(kind, line))
      })
      decode.success(#(version, model, states, matched, outcome))
    })
    let #(version, model, states, matched, #(kind, line)) = report
    decode.success(Report(status, version, model, states, matched, kind, line))
  }
  let assert Ok(report) = decode.run(run(input), decoder)
  assert report.version == 1
  assert report.model == "conserved"
  assert report.states == 3
  report
}

pub fn assert_matches(input: String) -> Nil {
  let report = check(input)
  assert report.status == 0
  assert report.kind == "matches"
  assert report.matched == 3
  Nil
}
