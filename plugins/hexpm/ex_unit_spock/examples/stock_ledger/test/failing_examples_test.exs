defmodule StockLedger.FailingExamplesTest do
  @moduledoc """
  Intentionally failing tests demonstrating Spock's error reports in ExUnit.

  Run them with:

      mix test --only failing_example
  """
  use ExUnit.Case, async: true
  use Spock

  alias StockLedger.Ledger

  @moduletag :failing_example

  @spock "spec/stock_ledger.spock", model: "conserved"
  test "divergence: buggy cancel drops a unit" do
    Ledger.new(2)
    |> Ledger.reserve()
    |> Ledger.cancel_buggy()
  end

  @spock "spec/stock_ledger.spock", model: "lost_unit"
  test "invariant violation: lost_unit breaks State::conservation" do
    Ledger.new(2)
    |> Ledger.reserve()
    |> Ledger.cancel_buggy()
  end

  @spock "spec/stock_ledger.spock", model: "conserved"
  test "coverage gate: partial run without `partial: true` fails strict defaults" do
    Ledger.new(2)
    |> Ledger.reserve()
  end
end
