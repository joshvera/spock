defmodule StockLedgerExample.MixProject do
  use Mix.Project

  def project do
    [
      app: :stock_ledger_example,
      version: "0.1.0",
      elixir: "~> 1.18",
      deps: deps()
    ]
  end

  def application do
    [extra_applications: [:logger]]
  end

  defp deps do
    [
      {:telemetry, "~> 1.0"},
      {:ex_unit_spock, path: "../..", only: :test}
    ]
  end
end
