defmodule ExUnitSpock.MixProject do
  use Mix.Project

  @version "0.17.0"
  @source_url "https://github.com/leostera/spock"

  def project do
    [
      app: :ex_unit_spock,
      version: @version,
      elixir: "~> 1.18",
      start_permanent: Mix.env() == :prod,
      description: "ExUnit `@spock` macro and `:telemetry` bridge for `spock trace` conformance.",
      package: package(),
      deps: deps(),
      source_url: @source_url
    ]
  end

  def application do
    [extra_applications: [:logger]]
  end

  defp package do
    [
      name: "ex_unit_spock",
      licenses: ["MIT"],
      files: ~w(lib examples .formatter.exs mix.exs README.md LICENSE),
      links: %{
        "GitHub" => @source_url,
        "Package Directory" => "#{@source_url}/tree/main/plugins/hexpm/ex_unit_spock"
      }
    ]
  end

  defp deps do
    [
      spock_dep(),
      {:telemetry, "~> 1.0"}
    ]
  end

  defp spock_dep do
    cond do
      System.get_env("HEX_PUBLISH") ->
        {:spock, "~> 0.17"}

      path = System.get_env("SPOCK_PATH") ->
        {:spock, path: path}

      File.dir?(Path.expand("../spock", __DIR__)) ->
        {:spock, path: "../spock"}

      true ->
        {:spock, "~> 0.17"}
    end
  end
end
