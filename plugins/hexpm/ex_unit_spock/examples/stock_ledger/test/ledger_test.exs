defmodule StockLedger.LedgerTest do
  use ExUnit.Case, async: true
  use Spock

  alias StockLedger.{Ledger, LedgerServer}

  @spock "spec/stock_ledger.spock", model: "conserved"
  test "pure Ledger conforms via default [:spock, ...] telemetry" do
    Ledger.new(2)
    |> Ledger.reserve()
    |> Ledger.cancel()
  end

  @spock "spec/stock_ledger.spock", model: "conserved", partial: true
  test "partial scenario opts out of strict coverage" do
    Ledger.new(2)
    |> Ledger.reserve()
  end

  @spock "spec/stock_ledger.spock",
    model: "conserved",
    telemetry: [[:ledger, :init], [:ledger, :reserve], [:ledger, :cancel]]
  test "GenServer conforms via domain telemetry under async: true" do
    pid = start_supervised!({LedgerServer, 2})
    :ok = LedgerServer.reserve(pid)
    :ok = LedgerServer.cancel(pid)
  end
end
