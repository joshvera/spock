defmodule DstLease.Coordinator do
  @moduledoc """
  Multi-process lease coordinator backed by a private `:ets` table and
  `:erlang.monitor/2` process monitors.

  Grants exclusive, TTL-bounded leases to worker processes with monotonically
  increasing fencing epochs. When a monitored worker crashes (`:DOWN`), the
  coordinator immediately revokes any lease held by that worker.
  """

  alias Spock.Dst.Spy

  @default_ttl_ms 10_000

  @spec start(boolean(), pos_integer(), pid() | nil) :: pid()
  def start(bug_mode \\ false, ttl_ms \\ @default_ttl_ms, grant_spy \\ nil) do
    spawn(fn ->
      ets = :ets.new(:leases, [:set, :private])
      :ets.insert(ets, {:lease, :none, 0, 0})
      loop(ets, bug_mode, ttl_ms, grant_spy, %{})
    end)
  end

  defp loop(ets, bug_mode, ttl_ms, grant_spy, awaiters) do
    receive do
      {:register_worker, from, wid, wpid} ->
        ref = :erlang.monitor(:process, wpid)
        :ets.insert(ets, {{:mon, ref}, wid, wpid})
        send(from, :registered)
        loop(ets, bug_mode, ttl_ms, grant_spy, awaiters)

      {:expect_down, from, wid} ->
        send(from, :armed)
        loop(ets, bug_mode, ttl_ms, grant_spy, :maps.put(wid, from, awaiters))

      {:acquire, from, wid} ->
        now = :erlang.monotonic_time(:millisecond)
        [{:lease, cur_holder, cur_epoch, cur_exp}] = :ets.lookup(ets, :lease)
        expired = cur_holder != :none and now >= cur_exp

        cond do
          cur_holder == :none or expired ->
            new_epoch = cur_epoch + 1
            new_exp = now + ttl_ms
            reply = record_grant(grant_spy, wid, fn _ -> {:ok, new_epoch} end)
            :ets.insert(ets, {:lease, wid, new_epoch, new_exp})
            send(from, reply)

          bug_mode and cur_holder != wid ->
            # Intentional bug for `expect = diverges`:
            # Steals an active lease from another worker without bumping the fencing epoch!
            :ets.insert(ets, {:lease, wid, cur_epoch, now + ttl_ms})
            send(from, {:ok, cur_epoch})

          true ->
            send(from, {:error, :busy})
        end

        loop(ets, bug_mode, ttl_ms, grant_spy, awaiters)

      {:release, from, wid} ->
        now = :erlang.monotonic_time(:millisecond)
        [{:lease, cur_holder, cur_epoch, cur_exp}] = :ets.lookup(ets, :lease)

        if cur_holder == wid and now < cur_exp do
          :ets.insert(ets, {:lease, :none, cur_epoch, 0})
          send(from, :released)
        else
          send(from, :noop)
        end

        loop(ets, bug_mode, ttl_ms, grant_spy, awaiters)

      {:renew, from, wid} ->
        now = :erlang.monotonic_time(:millisecond)
        [{:lease, cur_holder, cur_epoch, cur_exp}] = :ets.lookup(ets, :lease)

        if cur_holder == wid and now < cur_exp do
          :ets.insert(ets, {:lease, wid, cur_epoch, now + ttl_ms})
          send(from, :renewed)
        else
          send(from, :expired)
        end

        loop(ets, bug_mode, ttl_ms, grant_spy, awaiters)

      {:status, from} ->
        now = :erlang.monotonic_time(:millisecond)
        [{:lease, cur_holder, cur_epoch, cur_exp}] = :ets.lookup(ets, :lease)

        active_holder =
          if cur_holder != :none and now < cur_exp do
            cur_holder
          else
            :none
          end

        send(from, {:status, active_holder, cur_epoch})
        loop(ets, bug_mode, ttl_ms, grant_spy, awaiters)

      {:DOWN, ref, :process, _pid, _reason} ->
        awaiters1 =
          case :ets.lookup(ets, {:mon, ref}) do
            [{{:mon, ^ref}, wid, _wpid}] ->
              :ets.delete(ets, {:mon, ref})
              [{:lease, cur_holder, cur_epoch, _cur_exp}] = :ets.lookup(ets, :lease)

              if cur_holder == wid do
                :ets.insert(ets, {:lease, :none, cur_epoch, 0})
              end

              case :maps.find(wid, awaiters) do
                {:ok, waiter} ->
                  send(waiter, {:down_handled, wid})
                  :maps.remove(wid, awaiters)

                :error ->
                  awaiters
              end

            [] ->
              awaiters
          end

        loop(ets, bug_mode, ttl_ms, grant_spy, awaiters1)

      :stop ->
        :ets.delete(ets)
        :ok
    end
  end

  defp record_grant(nil, wid, real_fn), do: real_fn.(wid)
  defp record_grant(spy, wid, real_fn), do: Spy.invoke(spy, wid, real_fn)
end

defmodule DstLease.Worker do
  @moduledoc """
  Worker actor that synchronizes on `Spock.Dst.Barrier` during startup and
  handles lease operations against `DstLease.Coordinator`.
  """

  alias Spock.Dst.Barrier

  @spec start(non_neg_integer(), pid() | nil) :: pid()
  def start(wid, barrier \\ nil) do
    spawn(fn ->
      if barrier != nil do
        :ok = Barrier.arrive(barrier, wid)
      end

      loop()
    end)
  end

  defp loop do
    receive do
      {:ping, from} ->
        send(from, :pong)
        loop()

      :stop ->
        :ok
    end
  end
end

defmodule DstLease.Sim do
  @moduledoc """
  Deterministic Simulation Testing harness for `DstLease` using `Spock.Dst`.

  Runs identically on AtomVM WASI (`spock test`, `mode = dst; runtime = wasm`)
  and standard Elixir/OTP (`mix test`).
  """

  alias Spock.Dst
  alias Spock.Dst.{Barrier, Ctl, Emitter, Rng, Spy}
  alias DstLease.{Coordinator, Worker}

  @default_steps 30
  @default_ttl_ms 10_000
  @default_sleep_ms 12_000

  @doc "AtomVM WASI entry point for the conforming `beam_lease` DST suite."
  def start do
    run(bug_mode: false)
  end

  @doc """
  Run a deterministic simulation of the multi-process lease system.

  Options:
  - `:bug_mode` (boolean, default `false`) — enable the lease-steal bug.
  - `:steps` (non_neg_integer, default `SPOCK_STEPS` or `30`) — simulation steps.
  - `:rng` (`Spock.Dst.Rng.t()`, default `Rng.from_env()`).
  - `:emitter` (`Spock.Dst.Emitter.t()`, default `Emitter.stdout()`).
  - `:ttl_ms` (pos_integer, default `10_000`).
  - `:sleep_ms` (pos_integer, default `12_000`).
  """
  def run(opts \\ []) do
    bug_mode = get_opt(opts, :bug_mode, false)
    steps = get_opt(opts, :steps, Dst.env_steps(@default_steps))
    rng = get_opt(opts, :rng, Rng.from_env())
    emitter = get_opt(opts, :emitter, Emitter.stdout())
    ttl_ms = get_opt(opts, :ttl_ms, @default_ttl_ms)
    sleep_ms = get_opt(opts, :sleep_ms, @default_sleep_ms)

    ctl = Ctl.try_connect()
    {:ok, grant_spy} = Spy.start()
    {:ok, startup_barrier} = Barrier.start(4, order: :sort_by_id)

    coord = Coordinator.start(bug_mode, ttl_ms, grant_spy)
    w0 = Worker.start(0, startup_barrier)
    w1 = Worker.start(1, startup_barrier)
    w2 = Worker.start(2, startup_barrier)
    :ok = Barrier.arrive(startup_barrier, :driver)
    :ok = Barrier.stop(startup_barrier)

    register_worker(coord, 0, w0)
    register_worker(coord, 1, w1)
    register_worker(coord, 2, w2)
    workers = {w0, w1, w2}

    # Observe initial virtual clock via /dev/spock_ctl when running inside spock-dst-wasm.
    if ctl != nil do
      {:ok, %{mono_ms: _}} = Ctl.time_now(ctl)
    end

    Emitter.init(emitter, status_state(coord))
    {_rng, workers_final} = step_loop(steps, rng, coord, workers, emitter, sleep_ms, ctl)

    send(coord, :stop)
    send(:erlang.element(1, workers_final), :stop)
    send(:erlang.element(2, workers_final), :stop)
    send(:erlang.element(3, workers_final), :stop)
    :ok = Spy.stop(grant_spy)
    if ctl != nil, do: :ok = Ctl.close(ctl)
    :ok
  end

  defp step_loop(0, rng, _coord, workers, _emitter, _sleep_ms, _ctl), do: {rng, workers}

  defp step_loop(n, rng, coord, workers, emitter, sleep_ms, ctl) do
    {op, rng1} = Rng.int(rng, 5)
    {wid, rng2} = Rng.int(rng1, 3)

    workers1 =
      case op do
        0 ->
          send(coord, {:acquire, self(), wid})
          receive do _ -> :ok end
          Emitter.step(emitter, "BeamLease::acquire", [wid], status_state(coord))
          workers

        1 ->
          send(coord, {:release, self(), wid})
          receive do _ -> :ok end
          Emitter.step(emitter, "BeamLease::release", [wid], status_state(coord))
          workers

        2 ->
          send(coord, {:renew, self(), wid})
          receive do _ -> :ok end
          Emitter.step(emitter, "BeamLease::renew", [wid], status_state(coord))
          workers

        3 ->
          # Crash worker process with :kill, verify coordinator's :DOWN monitor
          # immediately revokes its lease, then respawn & re-register a replacement.
          wpid = :erlang.element(wid + 1, workers)
          send(coord, {:expect_down, self(), wid})
          receive do :armed -> :ok end
          :erlang.exit(wpid, :kill)
          receive do {:down_handled, ^wid} -> :ok end
          new_wpid = Worker.start(wid)
          register_worker(coord, wid, new_wpid)
          Emitter.step(emitter, "BeamLease::crash_worker", [wid], status_state(coord))
          :erlang.setelement(wid + 1, workers, new_wpid)

        4 ->
          # On AtomVM WASI (`spock-dst-wasm`), :timer.sleep triggers WASI poll_oneoff
          # -> instant virtual time-warp (12s > 10s lease TTL in ~0.001ms wall time!).
          :timer.sleep(sleep_ms)
          Emitter.step(emitter, "BeamLease::advance_time", [], status_state(coord))
          workers
      end

    step_loop(n - 1, rng2, coord, workers1, emitter, sleep_ms, ctl)
  end

  defp register_worker(coord, wid, wpid) do
    send(coord, {:register_worker, self(), wid, wpid})
    receive do :registered -> :ok end
  end

  defp status_state(coord) do
    send(coord, {:status, self()})

    receive do
      {:status, holder, epoch} ->
        %{
          holder: holder_int(holder),
          epoch: epoch,
          held: holder != :none
        }
    end
  end

  defp holder_int(:none), do: -1
  defp holder_int(id), do: id

  defp get_opt(opts, key, default) do
    case :lists.keyfind(key, 1, opts) do
      {^key, val} -> val
      false -> default
    end
  end
end

defmodule DstLease.SimBuggy do
  @moduledoc "AtomVM WASI entry point exercising the lease-steal bug (`expect = diverges`)."

  def start do
    DstLease.Sim.run(bug_mode: true)
  end
end
