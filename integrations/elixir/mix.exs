defmodule StockLedger.MixProject do
  use Mix.Project

  def project do
    [
      app: :stock_ledger,
      version: "0.1.0",
      elixir: "~> 1.18",
      test_ignore_filters: [~r"/support/"],
      deps: []
    ]
  end
end
