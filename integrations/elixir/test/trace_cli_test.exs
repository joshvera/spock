defmodule TraceCLITest do
  use ExUnit.Case, async: true

  test "a dropped credit is a semantic rejection, not an infrastructure failure" do
    ledger = start_supervised!({StockLedger, cancellation: :drop_credit})
    result = ledger |> ObservedRun.reserve_and_cancel() |> TraceCLI.check()

    assert result.status == 14
    assert result.report["outcome"]["kind"] == "diverges"
    assert result.report["outcome"]["line"] == 3
    assert result.report["states"] == 3
    assert result.report["matched"] == 2
  end

  test "interleaved attempts have independent implementations and observations" do
    broken = start_supervised!({StockLedger, cancellation: :drop_credit}, id: :broken)
    repaired = start_supervised!({StockLedger, cancellation: :return_credit}, id: :repaired)

    # Both attempts start recording before either finishes.
    broken_initial = %{state: StockLedger.snapshot(broken)}
    repaired_initial = %{state: StockLedger.snapshot(repaired)}

    :ok = StockLedger.reserve(broken)
    broken_reserved = %{action: "reserve", args: [], state: StockLedger.snapshot(broken)}
    :ok = StockLedger.reserve(repaired)
    repaired_reserved = %{action: "reserve", args: [], state: StockLedger.snapshot(repaired)}

    :ok = StockLedger.cancel(broken)
    broken_cancelled = %{action: "cancel", args: [], state: StockLedger.snapshot(broken)}
    :ok = StockLedger.cancel(repaired)
    repaired_cancelled = %{action: "cancel", args: [], state: StockLedger.snapshot(repaired)}

    broken_records = [broken_initial, broken_reserved, broken_cancelled]
    repaired_records = [repaired_initial, repaired_reserved, repaired_cancelled]

    assert TraceCLI.check(broken_records).status == 14
    assert TraceCLI.assert_matches!(repaired_records).status == 0
    assert broken_initial.state == %{free: 2, held: 0}
    assert broken_reserved.state == %{free: 1, held: 1}
  end

  test "empty input is not a passing trace" do
    result = TraceCLI.check_ndjson("")
    assert result.status == 150
    assert result.report["outcome"]["kind"] == "error"
  end

  test "a missing source is an error, not evidence of divergence" do
    result = TraceCLI.check([%{state: %{free: 2, held: 0}}], spec: "/no-such-spock-source.spock")
    assert result.status == 150
    assert result.report["outcome"]["kind"] == "error"
  end

  test "expect never turns an invariant violation into a trace pass" do
    ledger = start_supervised!({StockLedger, cancellation: :drop_credit})
    records = ObservedRun.reserve_and_cancel(ledger)

    # Only this contract test selects lost_unit. Implementation conformance always
    # uses conserved; lost_unit has expect = invariant(State::conservation).
    result = TraceCLI.check(records, model: "lost_unit")
    assert result.status == 12

    assert result.report["outcome"] == %{
             "kind" => "invariant",
             "name" => "State::conservation",
             "line" => 3
           }
  end
end
