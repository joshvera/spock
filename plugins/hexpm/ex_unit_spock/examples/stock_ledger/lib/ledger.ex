defmodule StockLedger.Ledger do
  @moduledoc """
  Pure functional stock ledger emitting standard `:telemetry` events
  (zero Spock dependency in production code).
  """

  defstruct free: 0, held: 0

  def new(initial_free) when initial_free >= 0 do
    ledger = %__MODULE__{free: initial_free, held: 0}
    :telemetry.execute([:spock, :init], %{}, snapshot(ledger))
    ledger
  end

  def reserve(%__MODULE__{free: f, held: h}) when f > 0 do
    ledger = %__MODULE__{free: f - 1, held: h + 1}
    :telemetry.execute([:spock, :step], %{}, %{action: "reserve", state: snapshot(ledger)})
    ledger
  end

  def cancel(%__MODULE__{free: f, held: h}) when h > 0 do
    ledger = %__MODULE__{free: f + 1, held: h - 1}
    :telemetry.execute([:spock, :step], %{}, %{action: "cancel", state: snapshot(ledger)})
    ledger
  end

  @doc "Intentionally buggy cancel: forgets to restore `free`."
  def cancel_buggy(%__MODULE__{free: f, held: h}) when h > 0 do
    ledger = %__MODULE__{free: f, held: h - 1}
    :telemetry.execute([:spock, :step], %{}, %{action: "cancel", state: snapshot(ledger)})
    ledger
  end

  def snapshot(%__MODULE__{free: f, held: h}), do: %{free: f, held: h}
end
