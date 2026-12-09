defmodule ObservedRun do
  @moduledoc false

  def reserve_and_cancel(ledger) do
    initial = %{state: StockLedger.snapshot(ledger)}
    :ok = StockLedger.reserve(ledger)
    reserved = %{action: "reserve", args: [], state: StockLedger.snapshot(ledger)}
    :ok = StockLedger.cancel(ledger)
    cancelled = %{action: "cancel", args: [], state: StockLedger.snapshot(ledger)}
    [initial, reserved, cancelled]
  end
end
