defmodule SpockTest do
  use ExUnit.Case, async: true
  use Spock

  @spec_path Path.expand("../examples/stock_ledger/spec/stock_ledger.spock", __DIR__)

  defmodule Ledger do
    defstruct free: 0, held: 0

    def new(free) do
      l = %__MODULE__{free: free, held: 0}
      :telemetry.execute([:spock, :init], %{}, %{free: l.free, held: l.held})
      l
    end

    def reserve(%__MODULE__{free: f, held: h}) do
      l = %__MODULE__{free: f - 1, held: h + 1}
      :telemetry.execute([:spock, :step], %{}, %{action: "reserve", state: %{free: l.free, held: l.held}})
      l
    end

    def cancel(%__MODULE__{free: f, held: h}, drop_credit \\ false) do
      l = %__MODULE__{free: if(drop_credit, do: f, else: f + 1), held: h - 1}
      :telemetry.execute([:spock, :step], %{}, %{action: "cancel", state: %{free: l.free, held: l.held}})
      l
    end
  end

  defmodule LedgerServer do
    use GenServer

    def start_link(free), do: GenServer.start_link(__MODULE__, free)
    def reserve(pid), do: GenServer.call(pid, :reserve)
    def cancel(pid), do: GenServer.call(pid, :cancel)

    @impl true
    def init(free) do
      s = %{free: free, held: 0}
      :telemetry.execute([:ledger, :init], %{}, s)
      {:ok, s}
    end

    @impl true
    def handle_call(:reserve, _from, %{free: f, held: h}) do
      s = %{free: f - 1, held: h + 1}
      :telemetry.execute([:ledger, :reserve], %{}, s)
      {:reply, :ok, s}
    end

    def handle_call(:cancel, _from, %{free: f, held: h}) do
      s = %{free: f + 1, held: h - 1}
      :telemetry.execute([:ledger, :cancel], %{}, s)
      {:reply, :ok, s}
    end
  end

  @spock @spec_path, model: "conserved"
  test "one-line @spock verifies :telemetry with strict coverage defaults" do
    Ledger.new(2)
    |> Ledger.reserve()
    |> Ledger.cancel()
  end

  @spock @spec_path, model: "conserved", partial: true
  test "partial: true opts out of strict coverage defaults" do
    Ledger.new(2)
    |> Ledger.reserve()
  end

  @spock @spec_path,
    model: "conserved",
    telemetry: [[:ledger, :init], [:ledger, :reserve], [:ledger, :cancel]]
  test "domain :telemetry from start_supervised! GenServer works under async: true" do
    pid = start_supervised!({LedgerServer, 2})
    :ok = LedgerServer.reserve(pid)
    :ok = LedgerServer.cancel(pid)
  end

  @spock @spec_path, model: "conserved"
  test "Task.async child process events route to owning test via $callers" do
    l0 = Ledger.new(2)
    l1 = Task.async(fn -> Ledger.reserve(l0) end) |> Task.await()
    _l2 = Ledger.cancel(l1)
  end

  test "dropped credit diverges at line 3 (exit 14) and strict default catches partial trace (exit 16)" do
    buggy =
      Spock.new(%{free: 2, held: 0})
      |> Spock.step("reserve", %{free: 1, held: 1})
      |> Spock.step("cancel", %{free: 1, held: 0})

    assert {:ok, report} = Spock.check(buggy, @spec_path, model: "conserved")
    assert report.exit_code == 14
    assert report.outcome["kind"] == "diverges"
    assert report.outcome["line"] == 3

    assert_raise Spock.ConformanceError, fn ->
      Spock.assert_conforms(buggy, @spec_path, model: "conserved")
    end

    partial =
      Spock.new(%{free: 2, held: 0})
      |> Spock.step("reserve", %{free: 1, held: 1})

    err =
      assert_raise Spock.ConformanceError, fn ->
        Spock.assert_conforms(partial, @spec_path, model: "conserved")
      end

    assert err.report.exit_code == 16
  end

  test "lost_unit expect does not mask invariant violation (exit 12)" do
    buggy =
      Spock.new(%{free: 2, held: 0})
      |> Spock.step("reserve", %{free: 1, held: 1})
      |> Spock.step("cancel", %{free: 1, held: 0})

    assert {:ok, report} = Spock.check(buggy, @spec_path, model: "lost_unit")
    assert report.exit_code == 12
    assert report.outcome["kind"] == "invariant"
    assert report.outcome["line"] == 3
  end

  test "missing binary returns Spock.ProtocolError" do
    trace = Spock.new(%{free: 2, held: 0})

    assert {:error, %Spock.ProtocolError{}} =
             Spock.check(trace, @spec_path,
               model: "conserved",
               spock_bin: "/nonexistent/spock-binary"
             )
  end

  @spock @spec_path,
    model: "conserved",
    init: %{free: 2, held: 0},
    telemetry: [[:raw_app, :reserve], [:raw_app, :cancel]]
  test "init: seeds initial state and auto-sanitizes non-JSON telemetry metadata" do
    :telemetry.execute([:raw_app, :reserve], %{}, %{
      free: 1,
      held: 1,
      pid: self(),
      ref: make_ref(),
      conf: %URI{host: "ignored"}
    })

    :telemetry.execute([:raw_app, :cancel], %{}, %{
      free: 2,
      held: 0,
      pid: self()
    })
  end

  @spock @spec_path,
    model: "conserved",
    fields: false,
    telemetry: [[:conn, :start], [:conn, :reserve], [:conn, :cancel]]
  test "fields: false treats :start as :init and checks action-only telemetry protocols" do
    :telemetry.execute([:conn, :start], %{}, %{handler: __MODULE__, span: make_ref()})
    :telemetry.execute([:conn, :reserve], %{}, %{data: "ignored"})
    :telemetry.execute([:conn, :cancel], %{}, %{reason: :closed})
  end

  @spock @spec_path, model: "conserved", daemon: true
  test "daemon: true routes trace verification through spockd" do
    Ledger.new(2)
    |> Ledger.reserve()
    |> Ledger.cancel()
  end

  test "daemon: false forces local execution and builds --no-daemon flag" do
    trace =
      Spock.new(%{free: 2, held: 0})
      |> Spock.step("reserve", %{free: 1, held: 1})
      |> Spock.step("cancel", %{free: 2, held: 0})

    assert {:ok, report} = Spock.check(trace, @spec_path, model: "conserved", daemon: false)
    assert report.exit_code == 0
    assert report.outcome["kind"] == "matches"

    args_on = Spock.Runner.build_args("/tmp/a.spock", %{model: "m", daemon: true, socket: "/tmp/s.sock"})
    assert "--daemon" in args_on
    assert "--socket" in args_on

    args_off = Spock.Runner.build_args("/tmp/a.spock", %{model: "m", daemon: false})
    assert "--no-daemon" in args_off
  end
end
