defmodule DstLeaseExample.MixProject do
  use Mix.Project

  def project do
    [
      app: :dst_lease_example,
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
      {:ex_unit_spock, path: "../.."}
    ]
  end
end
