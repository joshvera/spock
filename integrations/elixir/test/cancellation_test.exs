defmodule CancellationTest do
  use ExUnit.Case, async: true

  test "cancelling returns the reserved unit" do
    mode = if System.get_env("E2E_DROP_CREDIT") == "1", do: :drop_credit, else: :return_credit
    ledger = start_supervised!({StockLedger, cancellation: mode})
    records = ObservedRun.reserve_and_cancel(ledger)

    # The very same positive assertion must turn red when the implementation breaks.
    result = TraceCLI.assert_matches!(records)
    coverage = result.report["coverage"]
    assert Enum.sort(coverage["actions"]) == ["State::cancel", "State::reserve"]
    assert Enum.sort(coverage["observed_fields"]) == ["free", "held"]
  end
end
