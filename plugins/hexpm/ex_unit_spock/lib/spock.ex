defmodule Spock do
  @moduledoc """
  ExUnit `@spock` annotation and `:telemetry` bridge for `spock trace` conformance,
  backed by the shared pure-Erlang `:spock` BEAM core.

  ## Quick start

      defmodule LedgerTest do
        use ExUnit.Case, async: true
        use Spock

        @spock "spec/stock_ledger.spock", model: "conserved"
        test "reserve and cancel conform" do
          Ledger.new(2) |> Ledger.reserve() |> Ledger.cancel()
        end
      end

  By default, `@spock` and `Spock.assert_conforms/3` enforce strict coverage:
  `require_all_actions: true`, `require_all_fields: true`, and `max_stutters: 0`.
  Pass `partial: true` (or individual overrides) for partial scenario tests.
  """

  alias Spock.{ConformanceError, Drive, ProtocolError, Runner}

  defmacro __using__(default_opts \\ []) do
    quote do
      import Kernel, except: [@: 1]
      import Spock, only: [@: 1, assert_conforms: 2, assert_conforms: 3]

      @spock_module_defaults unquote(default_opts)

      setup context do
        case context[:spock] do
          nil ->
            :ok

          test_opts ->
            Spock.__setup_ex_unit__(@spock_module_defaults, test_opts)
        end
      end
    end
  end

  defmacro @({:spock, _meta, [spec, opts]}) when is_list(opts) do
    quote do
      Kernel.@(tag(spock: Keyword.put(unquote(opts), :spec, unquote(spec))))
    end
  end

  defmacro @({:spock, _meta, [arg]}) do
    quote do
      Kernel.@(tag(spock: Spock.__normalize_tag__(unquote(arg))))
    end
  end

  defmacro @(other) do
    quote do: Kernel.@(unquote(other))
  end

  @doc false
  def __normalize_tag__(opts) when is_list(opts), do: opts
  def __normalize_tag__(spec) when is_binary(spec), do: [spec: spec]

  @doc false
  def __setup_ex_unit__(module_defaults, test_opts) do
    app_defaults = Application.get_all_env(:ex_unit_spock)

    merged =
      app_defaults
      |> Keyword.merge(module_defaults)
      |> Keyword.merge(test_opts)

    spec = Keyword.fetch!(merged, :spec)
    erl_opts = to_erl_opts(merged)
    handle = :spock.start_collector(erl_opts)

    ExUnit.Callbacks.on_exit(fn ->
      case :spock.finish_collector(handle) do
        :aborted ->
          :ok

        ndjson ->
          case check_strict(ndjson, spec, merged) do
            {:ok, report} ->
              unless :spock.matches(report) do
                ExUnit.Assertions.flunk(:spock.summary(report))
              end

            {:error, err} ->
              ExUnit.Assertions.flunk(Exception.message(err))
          end
      end
    end)

    :ok
  end

  # ------------------------------------------------------------------
  # Production / Scoped Emission API (forwards to `:telemetry`)
  # ------------------------------------------------------------------

  @doc "Emit an initial state observation via `:telemetry` (`[:spock, :init]`)."
  @spec emit_init(map()) :: :ok
  def emit_init(state) when is_map(state), do: :spock.emit_init(state)

  @doc "Emit an action step and post-state via `:telemetry` (`[:spock, :step]`)."
  @spec emit_step(String.t() | atom(), map()) :: :ok
  def emit_step(action, state) when is_map(state), do: :spock.emit_step(action, state)

  @doc "Emit an action step with positional args and post-state via `:telemetry`."
  @spec emit_step(String.t() | atom(), [term()], map()) :: :ok
  def emit_step(action, args, state) when is_list(args) and is_map(state),
    do: :spock.emit_step(action, args, state)

  @doc "Emit an unlabeled state observation via `:telemetry` (`[:spock, :observe]`)."
  @spec emit_observe(map()) :: :ok
  def emit_observe(state) when is_map(state), do: :spock.emit_observe(state)

  # ------------------------------------------------------------------
  # Explicit Trace Builder & Verification API
  # ------------------------------------------------------------------

  @doc "Create an empty trace builder."
  def new, do: :spock.new()

  @doc "Create a trace builder with an initial observed state."
  def new(initial_state) when is_map(initial_state), do: :spock.new(initial_state)

  @doc "Record the initial observed state."
  def init(trace, state) when is_map(state), do: :spock.init(trace, state)

  @doc "Record a named action step and observed post-state."
  def step(trace, action, state) when is_map(state), do: :spock.step(trace, action, state)

  @doc "Record a named action step with positional args and observed post-state."
  def step(trace, action, args, state) when is_list(args) and is_map(state),
    do: :spock.step(trace, action, state, args)

  @doc "Record an unlabeled state observation."
  def observe(trace, state) when is_map(state), do: :spock.observe(trace, state)

  @doc "Serialize a trace builder to NDJSON."
  def to_ndjson(trace), do: :spock.to_ndjson(trace)

  @doc "Serve a `spock test` (`mode = drive`) stdio driver loop. See `Spock.Drive.serve/1`."
  @spec drive(module() | keyword()) :: :ok
  def drive(module_or_opts), do: Drive.serve(module_or_opts)

  @doc "Serve a `spock test` (`mode = drive`) stdio driver loop for a callback module. See `Spock.Drive.serve/2`."
  @spec drive(module(), keyword()) :: :ok
  def drive(module, opts), do: Drive.serve(module, opts)

  @doc "Check a trace against `spec` without enforcing strict coverage defaults unless requested."
  @spec check(term(), Path.t(), keyword()) :: {:ok, map()} | {:error, ProtocolError.t()}
  def check(trace, spec, opts \\ []) do
    run_check(trace, spec, to_erl_opts(opts))
  end

  @doc """
  Assert that `trace` conforms to `spec` with strict coverage defaults
  (`require_all_actions: true`, `require_all_fields: true`, `max_stutters: 0`).
  Pass `partial: true` to relax coverage gates.
  """
  @spec assert_conforms(term(), Path.t(), keyword()) :: map()
  def assert_conforms(trace, spec, opts \\ []) do
    case check_strict(trace, spec, opts) do
      {:ok, report} ->
        if :spock.matches(report) do
          report
        else
          raise ConformanceError, message: :spock.summary(report), report: report
        end

      {:error, err} ->
        raise err
    end
  end

  defp check_strict(trace, spec, opts) do
    erl_opts = opts |> to_erl_opts() |> :spock_runner.apply_strict_defaults()
    run_check(trace, spec, erl_opts)
  end

  defp run_check(trace, spec, erl_opts) do
    result =
      if Runner.daemon_requested?(erl_opts) do
        ndjson =
          case trace do
            bin when is_binary(bin) -> bin
            other -> :spock.to_ndjson(other)
          end

        Runner.check(ndjson, spec, erl_opts)
      else
        :spock.check(trace, spec, erl_opts)
      end

    case result do
      {:ok, report} -> {:ok, report}
      {:error, {:protocol_error, reason}} -> {:error, protocol_error(reason)}
    end
  end

  defp to_erl_opts(opts) when is_list(opts) do
    opts
    |> Keyword.delete(:spec)
    |> Enum.reject(fn {_k, v} -> is_nil(v) end)
    |> Map.new()
  end

  defp to_erl_opts(opts) when is_map(opts), do: Map.delete(opts, :spec)

  defp protocol_error({:no_json_report, code, stderr}) do
    ProtocolError.exception(
      message: "spock trace exited with status #{code} and wrote no JSON report: #{stderr}",
      exit_code: code,
      stderr: to_string(stderr)
    )
  end

  defp protocol_error(reason) when is_list(reason) or is_binary(reason) do
    ProtocolError.exception(message: to_string(reason))
  end

  defp protocol_error(reason) do
    ProtocolError.exception(message: "spock protocol error: #{inspect(reason)}")
  end
end
