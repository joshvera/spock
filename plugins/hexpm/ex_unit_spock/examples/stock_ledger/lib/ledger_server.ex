defmodule StockLedger.LedgerServer do
  @moduledoc """
  Stateful GenServer emitting domain `:telemetry` events (`[:ledger, :init | :reserve | :cancel]`).
  Zero Spock dependency in production code.
  """

  use GenServer

  def start_link(initial_free), do: GenServer.start_link(__MODULE__, initial_free)
  def reserve(pid), do: GenServer.call(pid, :reserve)
  def cancel(pid), do: GenServer.call(pid, :cancel)

  @impl true
  def init(initial_free) do
    state = %{free: initial_free, held: 0}
    :telemetry.execute([:ledger, :init], %{}, state)
    {:ok, state}
  end

  @impl true
  def handle_call(:reserve, _from, %{free: f, held: h}) when f > 0 do
    state = %{free: f - 1, held: h + 1}
    :telemetry.execute([:ledger, :reserve], %{}, state)
    {:reply, :ok, state}
  end

  def handle_call(:cancel, _from, %{free: f, held: h}) when h > 0 do
    state = %{free: f + 1, held: h - 1}
    :telemetry.execute([:ledger, :cancel], %{}, state)
    {:reply, :ok, state}
  end
end
