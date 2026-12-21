defmodule Spock.Drive do
  @moduledoc """
  Line-delimited JSON stdio driver helper for `spock test` (`mode = drive`) and
  `spock trace drive`.

  Speaks the Spock drive wire protocol over stdin/stdout:

      -> {"op":"reset","run":0,"seed":0,"faults":{}}
      <- {"state":{"free":2,"held":0}}
      -> {"op":"step","action":"State::reserve","args":[]}
      <- {"state":{"free":1,"held":1}}
      -> {"op":"quit"}

  ## Callback API

      Spock.Drive.serve(
        reset: fn _ctx -> StockLedger.new(2) end,
        step: fn ledger, action, _args ->
          case action do
            "reserve" -> StockLedger.reserve(ledger)
            "cancel" -> StockLedger.cancel(ledger)
            other -> {:error, "unknown action: \#{other}"}
          end
        end,
        snapshot: &StockLedger.snapshot/1
      )

  ## Behaviour API

  Implement `@behaviour Spock.Drive` (`reset/1`, `step/3`, and optional `snapshot/1`)
  and call `Spock.Drive.serve(MyDriver)`.

  ## Options

  - `:reset` — `fn ctx -> state | {:ok, state} | {state, snapshot} | {:ok, state, snapshot} | {:error, reason}`
    where `ctx` is `%{run: integer(), seed: integer(), faults: map()}`.
  - `:step` — `fn state, action, args -> ...` (or 2-arity `fn state, action -> ...`) returning
    `{:ok, next_state}`, `{:ok, next_state, snapshot}`, `{next_state, snapshot}`,
    `{:error, reason}`, or a bare `next_state` map/struct.
  - `:snapshot` — optional `fn state -> map()` extracting the observed state map when
    `reset`/`step` don't return an explicit snapshot. Structs automatically have `:__struct__`
    stripped if no `:snapshot` function is given.
  - `:strip_prefix` — strip qualified `"State::"` prefix from `action` names (default: `true`).
  - `:silence_logger` — silence Elixir `Logger` when serving on `:stdio` so log lines never
    corrupt the JSON stdout stream (default: `true`).
  - `:input` / `:output` — IO devices (default: `:stdio`). Pass `StringIO` devices in tests.
  """

  @type reset_ctx :: %{run: integer(), seed: integer(), faults: map()}
  @type reset_result ::
          {:ok, term(), map()}
          | {:ok, term()}
          | {term(), map()}
          | {:error, term()}
          | term()
  @type step_result ::
          {:ok, term(), map()}
          | {:ok, term()}
          | {term(), map()}
          | {:error, term()}
          | term()

  @callback reset(reset_ctx()) :: reset_result()
  @callback step(state :: term(), action :: String.t(), args :: list()) :: step_result()
  @callback snapshot(state :: term()) :: map()
  @optional_callbacks [snapshot: 1]

  @doc """
  Serve the `mode = drive` JSON stdio loop until `{"op":"quit"}` or EOF.

  Accepts either a keyword list of options (`reset:`, `step:`, etc.) or a module
  implementing `@behaviour Spock.Drive`.
  """
  @spec serve(module() | keyword()) :: :ok
  def serve(module) when is_atom(module), do: serve(module, [])

  def serve(opts) when is_list(opts) do
    reset_fn = Keyword.fetch!(opts, :reset)
    step_fn = Keyword.fetch!(opts, :step)
    snapshot_fn = Keyword.get(opts, :snapshot, &default_snapshot/1)
    run_loop(reset_fn, step_fn, snapshot_fn, opts)
  end

  @doc "Serve the `mode = drive` loop using a `@behaviour Spock.Drive` callback module."
  @spec serve(module(), keyword()) :: :ok
  def serve(module, opts) when is_atom(module) and is_list(opts) do
    Code.ensure_loaded!(module)

    snapshot_fn =
      cond do
        Keyword.has_key?(opts, :snapshot) ->
          Keyword.fetch!(opts, :snapshot)

        function_exported?(module, :snapshot, 1) ->
          &module.snapshot/1

        true ->
          &default_snapshot/1
      end

    run_loop(&module.reset/1, &module.step/3, snapshot_fn, opts)
  end

  @doc """
  Strip a qualified Spock action prefix (e.g. `"State::reserve"` -> `"reserve"`).
  """
  @spec strip_action_prefix(String.t()) :: String.t()
  def strip_action_prefix(action) when is_binary(action) do
    action |> String.split("::") |> List.last()
  end

  defp run_loop(reset_fn, step_fn, snapshot_fn, opts) do
    io_in = Keyword.get(opts, :input, :stdio)
    io_out = Keyword.get(opts, :output, :stdio)
    strip_prefix = Keyword.get(opts, :strip_prefix, true)
    silence_logger = Keyword.get(opts, :silence_logger, true)

    if silence_logger and io_out == :stdio do
      Logger.configure(level: :none)
    end

    config = %{
      reset: reset_fn,
      step: step_fn,
      snapshot: snapshot_fn,
      strip_prefix: strip_prefix
    }

    loop(:uninitialized, config, io_in, io_out)
  end

  defp loop(state, config, io_in, io_out) do
    case IO.read(io_in, :line) do
      :eof ->
        :ok

      {:error, _reason} ->
        :ok

      line ->
        trimmed = String.trim(line)

        if trimmed == "" do
          loop(state, config, io_in, io_out)
        else
          case handle_line(trimmed, state, config) do
            :quit ->
              :ok

            {:reply, reply, next_state} ->
              IO.write(io_out, [JSON.encode!(reply), "\n"])
              loop(next_state, config, io_in, io_out)
          end
        end
    end
  end

  defp handle_line(line, state, config) do
    case JSON.decode(line) do
      {:ok, cmd} when is_map(cmd) ->
        dispatch(cmd, state, config)

      {:ok, other} ->
        {:reply, %{error: "expected JSON object, got: #{inspect(other)}"}, state}

      {:error, reason} ->
        {:reply, %{error: "invalid JSON: #{inspect(reason)}"}, state}
    end
  end

  defp dispatch(%{"op" => "quit"}, _state, _config), do: :quit

  defp dispatch(%{"op" => "reset"} = cmd, state, config) do
    ctx = %{
      run: Map.get(cmd, "run", 0),
      seed: Map.get(cmd, "seed", 0),
      faults: Map.get(cmd, "faults", %{})
    }

    safe_invoke(fn -> config.reset.(ctx) end, state, config.snapshot)
  end

  defp dispatch(%{"op" => "step"}, :uninitialized, _config) do
    {:reply, %{error: "step called before reset"}, :uninitialized}
  end

  defp dispatch(%{"op" => "step", "action" => action} = cmd, {:ok, impl_state} = state, config)
       when is_binary(action) do
    args = Map.get(cmd, "args", [])
    action_name = if config.strip_prefix, do: strip_action_prefix(action), else: action

    safe_invoke(
      fn -> invoke_step(config.step, impl_state, action_name, args) end,
      state,
      config.snapshot
    )
  end

  defp dispatch(%{"op" => op}, state, _config) do
    {:reply, %{error: "unknown op: #{inspect(op)}"}, state}
  end

  defp dispatch(other, state, _config) do
    {:reply, %{error: "missing op field in command: #{inspect(other)}"}, state}
  end

  defp invoke_step(fun, impl_state, action, args) when is_function(fun, 3),
    do: fun.(impl_state, action, args)

  defp invoke_step(fun, impl_state, action, _args) when is_function(fun, 2),
    do: fun.(impl_state, action)

  defp safe_invoke(fun, prev_state, snapshot_fn) do
    case fun.() do
      {:ok, next_state, snap} when is_map(snap) ->
        {:reply, %{state: sanitize_state(snap)}, {:ok, next_state}}

      {:ok, next_state} ->
        {:reply, %{state: sanitize_state(snapshot_fn.(next_state))}, {:ok, next_state}}

      {:error, reason} ->
        {:reply, %{error: format_reason(reason)}, prev_state}

      {next_state, snap} when is_map(snap) ->
        {:reply, %{state: sanitize_state(snap)}, {:ok, next_state}}

      next_state ->
        {:reply, %{state: sanitize_state(snapshot_fn.(next_state))}, {:ok, next_state}}
    end
  rescue
    err ->
      {:reply, %{error: Exception.message(err)}, prev_state}
  catch
    kind, reason ->
      {:reply, %{error: "#{kind}: #{inspect(reason)}"}, prev_state}
  end

  defp default_snapshot(%_{} = struct), do: Map.from_struct(struct)
  defp default_snapshot(map) when is_map(map), do: map

  defp default_snapshot(other) do
    raise ArgumentError,
          "expected state snapshot to be a map/struct (or provide :snapshot option), got: #{inspect(other)}"
  end

  defp sanitize_state(%_{} = struct), do: Map.from_struct(struct)
  defp sanitize_state(map) when is_map(map), do: map

  defp format_reason(reason) when is_binary(reason), do: reason
  defp format_reason(reason) when is_atom(reason), do: Atom.to_string(reason)
  defp format_reason(reason), do: inspect(reason)
end
