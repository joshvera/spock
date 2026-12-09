defmodule StockLedger do
  @moduledoc """
  A two-unit warehouse. The fault option deliberately drops the cancel credit.
  """

  use Agent

  def start_link(opts) do
    cancellation = Keyword.get(opts, :cancellation, :return_credit)

    if cancellation not in [:return_credit, :drop_credit] do
      raise ArgumentError, "unknown cancellation mode"
    end

    Agent.start_link(fn -> %{free: 2, held: 0, cancellation: cancellation} end)
  end

  def reserve(ledger) do
    Agent.get_and_update(ledger, fn
      %{free: 0} = state ->
        {{:error, :out_of_stock}, state}

      state ->
        {:ok, %{state | free: state.free - 1, held: state.held + 1}}
    end)
  end

  def cancel(ledger) do
    Agent.get_and_update(ledger, fn
      %{held: 0} = state ->
        {{:error, :nothing_reserved}, state}

      state ->
        free = if state.cancellation == :return_credit, do: state.free + 1, else: state.free
        {:ok, %{state | free: free, held: state.held - 1}}
    end)
  end

  def snapshot(ledger) do
    Agent.get(ledger, &Map.take(&1, [:free, :held]))
  end
end
