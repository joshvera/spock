defmodule TraceCLI do
  @moduledoc false

  import ExUnit.Assertions

  @model_spec Path.expand("../../spec/stock_ledger.spock", __DIR__)
  @timeout 3_000
  @output_limit 65_536
  @exits %{
    "matches" => 0,
    "invariant" => 12,
    "step_property" => 13,
    "diverges" => 14,
    "coverage" => 16,
    "error" => 150
  }

  # Each call owns an immutable list of observations and a private scratch directory.
  def check(records, opts \\ []) do
    ndjson = Enum.map_join(records, "", &(JSON.encode!(&1) <> "\n"))
    check_ndjson(ndjson, opts)
  end

  def check_ndjson(ndjson, opts \\ []) do
    executable = System.fetch_env!("SPOCK_BIN")
    model = Keyword.get(opts, :model, "conserved")
    spec = Keyword.get(opts, :spec, @model_spec)

    scratch =
      Path.join(
        System.tmp_dir!(),
        "spock-elixir-#{System.pid()}-#{System.unique_integer([:positive])}"
      )

    File.mkdir!(scratch)
    File.chmod!(scratch, 0o700)

    try do
      input = Path.join(scratch, "observed.ndjson")
      errors = Path.join(scratch, "stderr")
      File.write!(input, ndjson)

      # BEAM ports cannot half-close stdin. This fixed POSIX shim redirects a
      # per-attempt file to stdin, then execs the CLI. All paths remain argv data.
      args = ["trace", spec, "-", "--model", model, "--json", "--max-states", "100"]
      {stdout, status} = run(executable, args, input, errors)
      stderr = File.read!(errors) |> binary_part_up_to(@output_limit)
      report = decode!(stdout, status, model, stderr)
      %{status: status, report: report}
    after
      File.rm_rf!(scratch)
    end
  end

  def assert_matches!(records) do
    result = check(records)
    report = result.report
    outcome = report["outcome"]
    line = if outcome["line"], do: " at line #{outcome["line"]}", else: ""

    assert result.status == 0 and outcome["kind"] == "matches" and
             report["states"] == length(records) and report["matched"] == length(records),
           "spock trace: #{outcome["kind"]}#{line} " <>
             "(matched #{report["matched"]}/#{report["states"]}, exit #{result.status})"

    result
  end

  defp run(executable, args, input, errors) do
    shim = ~S(input=$1; errors=$2; shift 2; exec "$@" < "$input" 2> "$errors")

    port =
      Port.open({:spawn_executable, "/bin/sh"}, [
        :binary,
        :exit_status,
        :eof,
        :hide,
        args: ["-c", shim, "spock-trace", input, errors, executable | args]
      ])

    try do
      deadline = System.monotonic_time(:millisecond) + @timeout
      collect(port, deadline, "", nil, false)
    catch
      kind, reason ->
        terminate(port)
        :erlang.raise(kind, reason, __STACKTRACE__)
    after
      if Port.info(port), do: Port.close(port)
    end
  end

  defp collect(_port, _deadline, output, status, true) when is_integer(status),
    do: {output, status}

  defp collect(port, deadline, output, status, eof) do
    remaining = max(0, deadline - System.monotonic_time(:millisecond))

    receive do
      {^port, {:data, data}} ->
        if byte_size(output) + byte_size(data) > @output_limit do
          raise "spock trace exceeded the stdout limit"
        end

        collect(port, deadline, output <> data, status, eof)

      {^port, {:exit_status, code}} ->
        collect(port, deadline, output, code, eof)

      {^port, :eof} ->
        collect(port, deadline, output, status, true)
    after
      remaining -> raise "spock trace exceeded #{@timeout}ms"
    end
  end

  defp terminate(port) do
    if info = Port.info(port, :os_pid) do
      {:os_pid, pid} = info
      System.cmd("/bin/kill", ["-KILL", Integer.to_string(pid)], stderr_to_stdout: true)

      receive do
        {^port, {:exit_status, _}} -> :ok
      after
        1_000 -> :ok
      end
    end
  end

  defp decode!(stdout, status, model, stderr) do
    report = JSON.decode!(stdout)

    case report do
      %{
        "version" => 1,
        "model" => ^model,
        "states" => states,
        "matched" => matched,
        "outcome" => %{"kind" => kind}
      }
      when is_integer(states) and states >= 0 and is_integer(matched) and matched >= 0 and
             matched <= states and is_map_key(@exits, kind) ->
        if @exits[kind] != status do
          raise "spock trace status/outcome mismatch: #{status}/#{kind}"
        end

        report

      _ ->
        raise "invalid spock trace report (exit #{status}): #{stderr}"
    end
  end

  defp binary_part_up_to(binary, size), do: binary_part(binary, 0, min(byte_size(binary), size))
end
