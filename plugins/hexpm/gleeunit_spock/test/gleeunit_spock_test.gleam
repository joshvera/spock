import gleam/option.{None, Some}
import gleam/string
import gleeunit
import gleeunit_spock.{
  Coverage, Diverges, DriveIgnore, DriveReply, DriveStop, Invariant, JsonInt,
  JsonString, ProtocolError,
} as spock
import gleeunit_spock/dst

const spec_path = "examples/stock_ledger/spec/stock_ledger.spock"

pub fn main() -> Nil {
  gleeunit.main()
}

type Ledger {
  Ledger(free: Int, held: Int)
}

fn snapshot(l: Ledger) {
  [#("free", spock.int(l.free)), #("held", spock.int(l.held))]
}

fn ledger_new(free: Int) -> Ledger {
  let l = Ledger(free: free, held: 0)
  spock.emit_init(snapshot(l))
  l
}

fn ledger_reserve(l: Ledger) -> Ledger {
  let next = Ledger(free: l.free - 1, held: l.held + 1)
  spock.emit_step("reserve", snapshot(next))
  next
}

fn ledger_cancel(l: Ledger) -> Ledger {
  let next = Ledger(free: l.free + 1, held: l.held - 1)
  spock.emit_step("cancel", snapshot(next))
  next
}

pub fn use_expect_passes_strict_defaults_test() {
  use <- spock.expect(spec_path, model: "conserved")

  let _ =
    ledger_new(2)
    |> ledger_reserve()
    |> ledger_cancel()
  Nil
}

pub fn use_expect_with_partial_opt_out_test() {
  let opts = spock.defaults() |> spock.with_model("conserved") |> spock.partial()
  use <- spock.expect_with(spec_path, opts)

  let _ =
    ledger_new(2)
    |> ledger_reserve()
  Nil
}

pub fn daemon_and_no_daemon_options_pass_test() {
  let trace =
    spock.new()
    |> spock.init([#("free", spock.int(2)), #("held", spock.int(0))])
    |> spock.step("reserve", [#("free", spock.int(1)), #("held", spock.int(1))])
    |> spock.step("cancel", [#("free", spock.int(2)), #("held", spock.int(0))])

  let local_opts =
    spock.defaults()
    |> spock.with_model("conserved")
    |> spock.without_daemon()
  let assert Ok(local_report) = spock.check(trace, spec_path, local_opts)
  assert spock.matches(local_report)

  let daemon_opts =
    spock.defaults()
    |> spock.with_model("conserved")
    |> spock.with_daemon()
  let assert Ok(daemon_report) = spock.check(trace, spec_path, daemon_opts)
  assert spock.matches(daemon_report)
}

pub fn dropped_credit_diverges_at_line_3_test() {
  let trace =
    spock.new()
    |> spock.init([#("free", spock.int(2)), #("held", spock.int(0))])
    |> spock.step("reserve", [#("free", spock.int(1)), #("held", spock.int(1))])
    |> spock.step("cancel", [#("free", spock.int(1)), #("held", spock.int(0))])

  let opts = spock.defaults() |> spock.with_model("conserved") |> spock.partial()
  let assert Ok(report) = spock.check(trace, spec_path, opts)
  assert report.exit_code == 14
  assert report.outcome == Diverges(3)
  assert report.matched == 2
  assert string.contains(spock.summary(report), "free: spec expects 2, observed 1")
}

pub fn strict_default_catches_partial_coverage_test() {
  let trace =
    spock.new()
    |> spock.init([#("free", spock.int(2)), #("held", spock.int(0))])
    |> spock.step("reserve", [#("free", spock.int(1)), #("held", spock.int(1))])

  let opts = spock.defaults() |> spock.with_model("conserved")
  let assert Ok(report) = spock.check(trace, spec_path, opts)
  assert report.exit_code == 16
  let assert Coverage(_) = report.outcome
}

pub fn lost_unit_expect_does_not_mask_invariant_violation_test() {
  let trace =
    spock.new()
    |> spock.init([#("free", spock.int(2)), #("held", spock.int(0))])
    |> spock.step("reserve", [#("free", spock.int(1)), #("held", spock.int(1))])
    |> spock.step("cancel", [#("free", spock.int(1)), #("held", spock.int(0))])

  let opts = spock.defaults() |> spock.with_model("lost_unit") |> spock.partial()
  let assert Ok(report) = spock.check(trace, spec_path, opts)
  assert report.exit_code == 12
  let assert Invariant(_, 3) = report.outcome
}

pub fn missing_binary_returns_protocol_error_test() {
  let trace =
    spock.new()
    |> spock.init([#("free", spock.int(2)), #("held", spock.int(0))])

  let opts =
    spock.defaults()
    |> spock.with_model("conserved")
    |> spock.with_spock_bin("/nonexistent/spock-binary")
  let assert Error(ProtocolError(_)) = spock.check(trace, spec_path, opts)
}

pub fn json_control_char_escaping_test() {
  let assert Ok(bs) = string.utf_codepoint(8)
  let assert Ok(ff) = string.utf_codepoint(12)
  let assert Ok(nul) = string.utf_codepoint(0)
  let raw = "a\"b\\c\nd\te" <> string.from_utf_codepoints([bs, ff, nul])
  let trace =
    spock.new()
    |> spock.init([#("msg", spock.string(raw))])
  let ndjson = spock.to_ndjson(trace)
  assert string.contains(ndjson, "\\\"b\\\\c\\nd\\te\\b\\f\\u0000")
}

pub fn strip_action_prefix_test() {
  assert spock.strip_action_prefix("State::reserve") == "reserve"
  assert spock.strip_action_prefix("reserve") == "reserve"
  assert spock.strip_action_prefix("Mod::State::take") == "take"
}

pub fn drive_line_protocol_roundtrip_test() {
  let driver =
    spock.Driver(
      reset: fn(ctx) {
        let initial = Ledger(free: 2, held: 0)
        assert ctx.run == 3
        assert ctx.seed == 42
        assert ctx.faults == [#("drop", 10)]
        Ok(#(initial, snapshot(initial)))
      },
      step: fn(l, action, args) {
        case action, args {
          "reserve", [] ->
            case l.free > 0 {
              True -> {
                let next = Ledger(free: l.free - 1, held: l.held + 1)
                Ok(#(next, snapshot(next)))
              }
              False -> Error("free is zero")
            }
          "reserve_with", [JsonInt(n), JsonString("ok")] -> {
            let next = Ledger(free: l.free - n, held: l.held + n)
            Ok(#(next, snapshot(next)))
          }
          "cancel", [] ->
            case l.held > 0 {
              True -> {
                let next = Ledger(free: l.free + 1, held: l.held - 1)
                Ok(#(next, snapshot(next)))
              }
              False -> Error("held is zero")
            }
          other, _ -> Error("unknown: " <> other)
        }
      },
    )

  // Step before reset returns an error response
  let assert DriveReply(None, err_before_reset) =
    spock.drive_line(
      driver,
      None,
      "{\"op\":\"step\",\"action\":\"State::reserve\",\"args\":[]}",
    )
  assert err_before_reset == "{\"error\":\"received step before reset\"}"

  // Blank line is ignored
  let assert DriveIgnore(None) = spock.drive_line(driver, None, "   ")

  // Reset initializes state and passes run/seed/faults
  let assert DriveReply(Some(s0), reset_reply) =
    spock.drive_line(
      driver,
      None,
      "{\"op\":\"reset\",\"run\":3,\"seed\":42,\"faults\":{\"drop\":10}}",
    )
  assert reset_reply == "{\"state\":{\"free\":2,\"held\":0}}"

  // Step strips State:: prefix and updates state
  let assert DriveReply(Some(s1), step1_reply) =
    spock.drive_line(
      driver,
      Some(s0),
      "{\"op\":\"step\",\"action\":\"State::reserve\",\"args\":[]}",
    )
  assert step1_reply == "{\"state\":{\"free\":1,\"held\":1}}"

  // Step with typed JSON args works
  let assert DriveReply(Some(s2), step2_reply) =
    spock.drive_line(
      driver,
      Some(s1),
      "{\"op\":\"step\",\"action\":\"State::reserve_with\",\"args\":[1,\"ok\"]}",
    )
  assert step2_reply == "{\"state\":{\"free\":0,\"held\":2}}"

  // Error from handler returns {"error":...} and keeps prior state intact
  let assert DriveReply(Some(s3), err_reply) =
    spock.drive_line(
      driver,
      Some(s2),
      "{\"op\":\"step\",\"action\":\"State::reserve\",\"args\":[]}",
    )
  assert err_reply == "{\"error\":\"free is zero\"}"
  assert s3 == s2

  // Invalid JSON returns {"error":...} without crashing
  let assert DriveReply(Some(s4), invalid_reply) =
    spock.drive_line(driver, Some(s3), "{not json")
  assert string.contains(invalid_reply, "\"error\"")
  assert s4 == s3

  // Quit terminates the driver loop
  let assert DriveStop = spock.drive_line(driver, Some(s4), "{\"op\":\"quit\"}")
  Nil
}

pub fn dst_sdk_rng_format_and_ctl_test() {
  let r1 = dst.rng_new(42)
  let r2 = dst.rng_new(42)
  let #(a1, r1) = dst.rng_next_u32(r1)
  let #(a2, _r2) = dst.rng_next_u32(r2)
  assert a1 == a2
  let #(n, r1) = dst.rng_int(r1, 10)
  assert n >= 0 && n < 10
  let #(always, _r1) = dst.rng_chance_pct(r1, 100)
  assert always == True

  let init_line = dst.format_init([#("free", JsonInt(2)), #("held", JsonInt(0))])
  assert init_line == "{\"state\":{\"free\":2,\"held\":0}}"
  let step_line =
    dst.format_step("reserve", [#("free", JsonInt(1)), #("held", JsonInt(1))])
  assert step_line == "{\"action\":\"reserve\",\"state\":{\"free\":1,\"held\":1}}"

  let assert Ok(reply) =
    dst.ctl_exchange(
      fn(req) {
        assert string.contains(req, "\"op\":\"ping\"")
        Ok("{\"ok\":true,\"host\":\"spock-dst-wasm\"}")
      },
      "ping",
      [],
    )
  assert string.contains(reply, "spock-dst-wasm")

  let assert Error(err) =
    dst.ctl_exchange(
      fn(_req) { Ok("{\"ok\":false,\"error\":\"boom\"}") },
      "vfs.power_loss",
      [],
    )
  assert string.contains(err, "vfs.power_loss")
}
