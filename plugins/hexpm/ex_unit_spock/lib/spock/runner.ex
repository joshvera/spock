defmodule Spock.Runner do
  @moduledoc false

  # Direct subprocess runner for `spock trace` when `daemon:` / `socket:` /
  # `SPOCK_DAEMON` options are requested (falling back to `:spock_runner`
  # otherwise). Always passes an absolute spec path so `spockd` resolves the
  # intended spec regardless of the daemon's working directory.

  @default_timeout_ms 30_000
  @max_stdout_bytes 4_194_304

  @spec check(binary(), Path.t(), map()) :: {:ok, map()} | {:error, {:protocol_error, term()}}
  def check(ndjson, spec, opts) when is_binary(ndjson) and is_map(opts) do
    if String.trim(ndjson) == "" do
      {:error, {:protocol_error, "cannot check an empty trace"}}
    else
      with {:ok, spock_bin} <- :spock_runner.find_binary(Map.get(opts, :spock_bin) || :undefined),
           spec_abs = Path.expand(to_string(spec)),
           {:ok, stdout, stderr, exit_code} <- run_subprocess(spock_bin, spec_abs, ndjson, opts) do
        expected_model =
          case Map.get(opts, :model) do
            nil -> nil
            m -> to_string(m)
          end

        parse_report(stdout, stderr, exit_code, expected_model)
      end
    end
  end

  @spec daemon_requested?(map()) :: boolean()
  def daemon_requested?(opts) when is_map(opts) do
    Map.has_key?(opts, :daemon) or Map.has_key?(opts, :socket) or
      not is_nil(System.get_env("SPOCK_DAEMON")) or
      not is_nil(System.get_env("SPOCK_SOCKET"))
  end

  @doc false
  def build_args(spec_abs, opts) do
    []
    |> Kernel.++(["trace", spec_abs, "-"])
    |> maybe_opt("--model", Map.get(opts, :model))
    |> maybe_root(Map.get(opts, :root))
    |> maybe_int_opt("--max-states", Map.get(opts, :max_states))
    |> maybe_flag("--require-all-actions", Map.get(opts, :require_all_actions, false))
    |> maybe_csv_opt("--require-actions", Map.get(opts, :require_actions, []))
    |> maybe_flag("--require-all-fields", Map.get(opts, :require_all_fields, false))
    |> maybe_csv_opt("--require-fields", Map.get(opts, :require_fields, []))
    |> maybe_int_opt("--max-stutters", Map.get(opts, :max_stutters))
    |> maybe_daemon(opts)
    |> maybe_opt("--socket", resolve_socket(opts))
    |> Kernel.++(["--json"])
  end

  defp maybe_daemon(args, opts) do
    case resolve_daemon(opts) do
      true -> args ++ ["--daemon"]
      false -> args ++ ["--no-daemon"]
      nil -> args
    end
  end

  defp resolve_daemon(opts) do
    case Map.fetch(opts, :daemon) do
      {:ok, val} when is_boolean(val) ->
        val

      _ ->
        case System.get_env("SPOCK_DAEMON") do
          v when v in ["1", "true", "TRUE", "yes"] -> true
          v when v in ["0", "false", "FALSE", "no"] -> false
          _ -> nil
        end
    end
  end

  defp resolve_socket(opts) do
    case Map.get(opts, :socket) do
      nil -> System.get_env("SPOCK_SOCKET")
      path -> Path.expand(to_string(path))
    end
  end

  defp maybe_opt(args, _flag, nil), do: args
  defp maybe_opt(args, flag, val), do: args ++ [flag, to_string(val)]

  defp maybe_root(args, nil), do: args
  defp maybe_root(args, root), do: args ++ ["--root", Path.expand(to_string(root))]

  defp maybe_int_opt(args, _flag, nil), do: args
  defp maybe_int_opt(args, flag, val) when is_integer(val), do: args ++ [flag, Integer.to_string(val)]

  defp maybe_flag(args, flag, true), do: args ++ [flag]
  defp maybe_flag(args, _flag, _), do: args

  defp maybe_csv_opt(args, _flag, []), do: args
  defp maybe_csv_opt(args, _flag, nil), do: args

  defp maybe_csv_opt(args, flag, list) when is_list(list) do
    args ++ [flag, Enum.map_join(list, ",", &to_string/1)]
  end

  defp run_subprocess(bin, spec_abs, ndjson, opts) do
    timeout = Map.get(opts, :timeout, @default_timeout_ms)
    tmp_dir = Path.join(System.tmp_dir!(), "spock_trace_#{System.unique_integer([:positive, :monotonic])}")
    File.mkdir_p!(tmp_dir)
    stdin_file = Path.join(tmp_dir, "trace.ndjson")
    stderr_file = Path.join(tmp_dir, "stderr.log")
    File.write!(stdin_file, ndjson)

    args = build_args(spec_abs, opts)
    sh = System.find_executable("sh") || "/bin/sh"

    script =
      ~S(stdin="$1"; stderr="$2"; bin="$3"; shift 3; exec "$bin" "$@" <"$stdin" 2>"$stderr")

    try do
      port =
        Port.open({:spawn_executable, sh}, [
          :binary,
          :exit_status,
          :hide,
          {:env, [{~c"NO_COLOR", ~c"1"}]},
          {:args, ["-c", script, "spock", stdin_file, stderr_file, to_string(bin) | args]}
        ])

      case collect_port(port, [], 0, timeout) do
        {:ok, stdout, exit_code} ->
          stderr =
            case File.read(stderr_file) do
              {:ok, data} -> data
              _ -> ""
            end

          {:ok, stdout, stderr, exit_code}

        {:error, reason} ->
          {:error, {:protocol_error, reason}}
      end
    after
      File.rm_rf(tmp_dir)
    end
  end

  defp collect_port(port, acc, size, timeout) do
    receive do
      {^port, {:data, chunk}} ->
        new_size = size + byte_size(chunk)

        if new_size > @max_stdout_bytes do
          safe_close(port)
          {:error, "spock trace stdout exceeded limit"}
        else
          collect_port(port, [chunk | acc], new_size, timeout)
        end

      {^port, {:exit_status, status}} ->
        {:ok, acc |> Enum.reverse() |> IO.iodata_to_binary(), status}
    after
      timeout ->
        safe_close(port)
        {:error, "spock trace timed out after #{timeout}ms"}
    end
  end

  defp safe_close(port) do
    Port.close(port)
  rescue
    _ -> :ok
  end

  # A run past --max-states is an error with cause "budget", exit 20.
  defp exit_for_outcome("error", %{"cause" => "budget"}), do: {:ok, 20}
  defp exit_for_outcome(kind, _), do: exit_for_kind(kind)

  defp exit_for_kind("matches"), do: {:ok, 0}
  defp exit_for_kind("invariant"), do: {:ok, 12}
  defp exit_for_kind("step_property"), do: {:ok, 13}
  defp exit_for_kind("diverges"), do: {:ok, 14}
  defp exit_for_kind("coverage"), do: {:ok, 16}
  defp exit_for_kind("error"), do: {:ok, 150}
  defp exit_for_kind(_), do: :error

  defp parse_report(stdout, stderr, exit_code, expected_model) do
    trimmed = String.trim(stdout)

    if trimmed == "" do
      {:error, {:protocol_error, {:no_json_report, exit_code, String.trim(stderr)}}}
    else
      case JSON.decode(trimmed) do
        {:ok, %{"version" => version, "outcome" => %{"kind" => raw_kind} = raw_outcome} = doc}
        when is_integer(version) and version >= 1 and version <= 3 and is_binary(raw_kind) ->
          kind = if raw_kind == "gate_failed", do: "coverage", else: raw_kind
          outcome = Map.put(raw_outcome, "kind", kind)

          case exit_for_outcome(kind, outcome) do
            :error ->
              {:error, {:protocol_error, {:unknown_outcome, kind}}}

            {:ok, expected_exit} when exit_code != expected_exit ->
              {:error, {:protocol_error, {:exit_mismatch, exit_code, kind, expected_exit}}}

            {:ok, _} ->
              model = Map.get(doc, "model")

              if not is_nil(expected_model) and kind != "error" and model != expected_model do
                {:error, {:protocol_error, {:model_mismatch, model, expected_model}}}
              else
                {:ok,
                 %{
                   version: version,
                   spec: Map.get(doc, "spec", ""),
                   model: model,
                   trace: Map.get(doc, "trace", ""),
                   outcome: outcome,
                   states: Map.get(doc, "states", 0),
                   matched: Map.get(doc, "matched", 0),
                   most: Map.get(doc, "most", 0),
                   generated: Map.get(doc, "generated", 0),
                   seconds: Map.get(doc, "seconds", 0.0),
                   behavior: Map.get(doc, "behavior", []),
                   coverage: Map.get(doc, "coverage"),
                   exit_code: exit_code
                 }}
              end
          end

        {:ok, _} ->
          {:error, {:protocol_error, {:invalid_report_shape, exit_code}}}

        {:error, reason} ->
          {:error, {:protocol_error, {:invalid_json, reason, exit_code}}}
      end
    end
  end
end
