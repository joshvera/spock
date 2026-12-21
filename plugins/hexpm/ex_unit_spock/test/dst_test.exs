defmodule Spock.DstTest do
  use ExUnit.Case, async: true

  alias Spock.Dst
  alias Spock.Dst.{Barrier, Ctl, Emitter, Rng, Spy}

  describe "Spock.Dst JSON & env helpers" do
    test "round-trips nested JSON with sorted deterministic keys" do
      input = %{
        "ok" => true,
        "flag" => false,
        "empty" => nil,
        "neg" => -42,
        "big" => 1_735_689_601_000_000_000,
        "flt" => 1.5,
        "str" => "hello \"world\"\nline2\\end",
        "arr" => [1, "two", %{"nested" => true}]
      }

      encoded = Dst.encode_json(input)
      assert {:ok, ^input} = Dst.decode_json(encoded)

      # Deterministic sorted key order
      assert Dst.encode_json(%{z: 1, a: 2, m: 3}) == ~s({"a":2,"m":3,"z":1})

      # Strips __struct__ automatically
      assert Dst.encode_json(%URI{scheme: "https", host: "example.com"})
             |> Dst.decode_json()
             |> then(fn {:ok, m} -> not Map.has_key?(m, "__struct__") and m["host"] == "example.com" end)
    end

    test "decodes unicode escapes, surrogate pairs, and exponents" do
      assert {:ok, "A"} = Dst.decode_json(~s("\\u0041"))
      assert {:ok, "😀"} = Dst.decode_json(~s("\\uD83D\\uDE00"))
      assert {:ok, 1000.0} = Dst.decode_json("1e3")
      assert {:error, _} = Dst.decode_json("{\"bad\":")
    end

    test "atomvm?/0 is false on standard OTP" do
      refute Dst.atomvm?()
      assert Dst.ctl_path() == "/dev/spock_ctl"
    end
  end

  describe "Spock.Dst.Rng" do
    test "SplitMix64 matches Rust spock_trace::dst::Rng bit-for-bit" do
      r0 = Rng.from_seed(42)
      {v1, r1} = Rng.next_u64(r0)
      assert v1 == 2_949_826_092_126_892_291
      {v2, _r2} = Rng.next_u64(r1)

      {v1_again, r1_again} = Rng.next_u64(Rng.from_seed(42))
      {v2_again, _} = Rng.next_u64(r1_again)
      assert v1 == v1_again
      assert v2 == v2_again
    end

    test "int, range, chance_pct, choose, and shuffle are deterministic" do
      r0 = Rng.from_seed(7)
      {n, r1} = Rng.int(r0, 5)
      assert n in 0..4
      assert {0, r2} = Rng.int(r1, 0)

      {x, r3} = Rng.range(r2, 10, 20)
      assert x in 10..20

      assert {false, r4} = Rng.chance_pct(r3, 0)
      assert {true, r5} = Rng.chance_pct(r4, 100)

      assert {nil, r6} = Rng.choose(r5, [])
      {picked, r7} = Rng.choose(r6, [:a, :b, :c])
      assert picked in [:a, :b, :c]

      {shuffled1, _} = Rng.shuffle(r7, [1, 2, 3, 4, 5])
      {shuffled2, _} = Rng.shuffle(r7, [1, 2, 3, 4, 5])
      assert Enum.sort(shuffled1) == [1, 2, 3, 4, 5]
      assert shuffled1 == shuffled2
    end
  end

  describe "Spock.Dst.Emitter" do
    test "emits deterministic JSONL lines via callback and StringIO" do
      parent = self()
      em = Emitter.new(fn line -> send(parent, {:line, line}) end)

      :ok = Emitter.init(em, %{holder: -1, epoch: 0, held: false})
      :ok = Emitter.step(em, "BeamLease::acquire", [0], %{holder: 0, epoch: 1, held: true})
      :ok = Emitter.step(em, "BeamLease::advance_time", %{holder: -1, epoch: 1, held: false})

      assert_receive {:line, ~s({"state":{"epoch":0,"held":false,"holder":-1}})}
      assert_receive {:line, ~s({"action":"BeamLease::acquire","args":[0],"state":{"epoch":1,"held":true,"holder":0}})}
      assert_receive {:line, ~s({"action":"BeamLease::advance_time","args":[],"state":{"epoch":1,"held":false,"holder":-1}})}

      {:ok, io} = StringIO.open("")
      io_em = Emitter.new(io)
      :ok = Emitter.init(io_em, %{ok: true})
      :ok = Emitter.step(io_em, :tick, [1], %{ok: true})
      {_in, out} = StringIO.contents(io)
      assert out == ~s({"state":{"ok":true}}\n{"action":"tick","args":[1],"state":{"ok":true}}\n)
    end
  end

  describe "Spock.Dst.Ctl" do
    test "speaks full /dev/spock_ctl JSON-lines protocol" do
      mock = start_mock_ctl()

      ctl =
        Ctl.from_transport(
          fn bin ->
            send(mock, {:write, bin})
            :ok
          end,
          fn ->
            ref = make_ref()
            send(mock, {:read, self(), ref})

            receive do
              {^ref, reply} -> reply
            after
              1000 -> {:error, :timeout}
            end
          end,
          fn ->
            send(mock, :stop)
            :ok
          end
        )

      try do
        assert {:ok, %{"host" => "spock-dst-wasm"}} = Ctl.ping(ctl)
        assert {:ok, 1} = Ctl.vfs_power_loss(ctl)
        assert :ok = Ctl.vfs_inject_write_err(ctl, 2)
        assert :ok = Ctl.vfs_inject_torn_write(ctl, 16)
        assert :ok = Ctl.vfs_set_max_bytes(ctl, 4096)
        assert :ok = Ctl.vfs_set_max_bytes(ctl, nil)
        assert {:ok, true} = Ctl.vfs_corrupt_file(ctl, "/data.db", 4, 0xFF)
        assert {:ok, %{writes: 3, power_losses: 1}} = Ctl.vfs_stats(ctl)
        assert {:ok, %{wall_ms: 1_735_689_601_000, mono_ms: 1000}} = Ctl.time_now(ctl)
        assert {:ok, 1_735_689_606_000} = Ctl.time_advance_ms(ctl, 5000)
        assert {:ok, 1_735_689_605_000} = Ctl.time_jump_wall_ms(ctl, -1000)
        assert :ok = Ctl.net_partition_node(ctl, 1, true)
        assert :ok = Ctl.net_partition_link(ctl, 0, 1, true, true)
        assert :ok = Ctl.net_heal(ctl)
        assert :ok = Ctl.net_set_faults(ctl, 10, 20, 5)
        assert {:ok, %{sent: 0}} = Ctl.net_stats(ctl)
        assert {:ok, %{"intensity" => "high"}} = Ctl.faults_chaos(ctl, :high, [:vfs, :net])
        assert :ok = Ctl.faults_clear(ctl)
        assert :ok = Ctl.trace_enable(ctl, [:vfs, :clock])
        assert {:ok, [%{"channel" => "clock"}]} = Ctl.trace_read(ctl, :clock)
        assert :ok = Ctl.trace_disable(ctl)
        assert :ok = Ctl.snapshot_save(ctl, "s1")
        assert :ok = Ctl.snapshot_restore(ctl, "s1")
        assert {:error, "unknown snapshot: missing"} = Ctl.snapshot_restore(ctl, "missing")
      after
        assert :ok = Ctl.close(ctl)
      end
    end

    test "try_connect returns nil outside spock-dst-wasm" do
      assert Ctl.try_connect("/nonexistent/spock_ctl") == nil
    end
  end

  describe "Spock.Dst.Spy" do
    test "queues overrides FIFO and records call history" do
      {:ok, spy} = Spy.start_link()
      :ok = Spy.return(spy, {:error, :eio})
      :ok = Spy.call_through(spy)
      :ok = Spy.push(spy, {:apply, fn x -> x * 10 end})

      real = fn x -> x + 1 end
      assert {:error, :eio} = Spy.invoke(spy, 1, real)
      assert 3 = Spy.invoke(spy, 2, real)
      assert 30 = Spy.invoke(spy, 3, real)
      assert 5 = Spy.invoke(spy, 4, real)

      assert Spy.call_count(spy) == 4
      assert Spy.calls(spy) == [1, 2, 3, 4]

      :ok = Spy.reset(spy)
      assert Spy.call_count(spy) == 0
      assert Spy.calls(spy) == []
      :ok = Spy.stop(spy)
    end
  end

  describe "Spock.Dst.Barrier" do
    test "synchronizes concurrent processes across multiple rounds and supports timeouts" do
      {:ok, barrier} = Barrier.start_link(3, order: :sort_by_id)
      parent = self()

      for id <- [2, 0, 1] do
        spawn_link(fn ->
          :ok = Barrier.arrive(barrier, id)
          send(parent, {:r1, id})
          :ok = Barrier.arrive(barrier, id)
          send(parent, {:r2, id})
        end)
      end

      r1 = for _ <- 1..3, do: receive(do: ({:r1, id} -> id))
      r2 = for _ <- 1..3, do: receive(do: ({:r2, id} -> id))
      assert Enum.sort(r1) == [0, 1, 2]
      assert Enum.sort(r2) == [0, 1, 2]
      assert %{parties: 3, waiting: 0, rounds: 2} = Barrier.stats(barrier)

      # Single arriver times out cleanly and cancels its waiter entry
      assert {:error, :timeout} = Barrier.arrive(barrier, :solo, 20)
      assert %{waiting: 0} = Barrier.stats(barrier)
      :ok = Barrier.stop(barrier)
    end

    test "supports seeded and explicit release orders" do
      {:ok, b1} = Barrier.start_link(2, order: {:seed, 99})
      parent = self()
      spawn_link(fn -> :ok = Barrier.arrive(b1, :a); send(parent, :a_done) end)
      :ok = Barrier.arrive(b1, :b)
      assert_receive :a_done
      assert %{rounds: 1} = Barrier.stats(b1)
      :ok = Barrier.stop(b1)

      {:ok, b2} = Barrier.start_link(2, order: [:second, :first])
      spawn_link(fn -> :ok = Barrier.arrive(b2, :first); send(parent, :first_done) end)
      :ok = Barrier.arrive(b2, :second)
      assert_receive :first_done
      :ok = Barrier.stop(b2)
    end
  end

  defp start_mock_ctl do
    spawn_link(fn ->
      mock_loop(%{wall_ms: 1_735_689_601_000, power_losses: 0, snaps: %{}}, [])
    end)
  end

  defp mock_loop(state, out_queue) do
    receive do
      {:write, bin} ->
        {:ok, req} = Dst.decode_json(String.trim(bin))
        {resp, state1} = handle_mock(req, state)
        line = Dst.encode_json(resp) <> "\n"
        mock_loop(state1, out_queue ++ [line])

      {:read, from, ref} ->
        case out_queue do
          [chunk | rest] ->
            send(from, {ref, {:ok, chunk}})
            mock_loop(state, rest)

          [] ->
            send(from, {ref, :eof})
            mock_loop(state, [])
        end

      :stop ->
        :ok
    end
  end

  defp handle_mock(%{"op" => "ping"}, s),
    do: {%{"ok" => true, "host" => "spock-dst-wasm", "version" => "0.17.0"}, s}

  defp handle_mock(%{"op" => "vfs.power_loss"}, %{power_losses: p} = s),
    do: {%{"ok" => true, "power_losses" => p + 1}, %{s | power_losses: p + 1}}

  defp handle_mock(%{"op" => "vfs.inject_write_err"}, s), do: {%{"ok" => true}, s}
  defp handle_mock(%{"op" => "vfs.inject_torn_write"}, s), do: {%{"ok" => true}, s}
  defp handle_mock(%{"op" => "vfs.set_max_bytes"}, s), do: {%{"ok" => true}, s}
  defp handle_mock(%{"op" => "vfs.corrupt_file"}, s), do: {%{"ok" => true, "changed" => true}, s}

  defp handle_mock(%{"op" => "vfs.stats"}, %{power_losses: p} = s) do
    {%{"ok" => true, "writes" => 3, "reads" => 1, "syncs" => 1, "ioerrs" => 0, "enospc" => 0,
       "torn_writes" => 0, "power_losses" => p, "corrupts" => 0, "total_bytes" => 128,
       "dirty_files" => 0}, s}
  end

  defp handle_mock(%{"op" => "time.now"}, %{wall_ms: w} = s) do
    {%{"ok" => true, "wall_ns" => w * 1_000_000, "wall_ms" => w, "mono_ns" => 1_000_000_000,
       "mono_ms" => 1000, "warped_ms" => 0}, s}
  end

  defp handle_mock(%{"op" => "time.advance_ms", "ms" => ms}, %{wall_ms: w} = s),
    do: {%{"ok" => true, "wall_ms" => w + ms, "mono_ms" => 1000 + ms}, %{s | wall_ms: w + ms}}

  defp handle_mock(%{"op" => "time.jump_wall_ms", "delta_ms" => d}, %{wall_ms: w} = s),
    do: {%{"ok" => true, "wall_ms" => w + d, "mono_ms" => 1000}, %{s | wall_ms: w + d}}

  defp handle_mock(%{"op" => "net.partition"}, s), do: {%{"ok" => true}, s}
  defp handle_mock(%{"op" => "net.heal"}, s), do: {%{"ok" => true}, s}
  defp handle_mock(%{"op" => "net.set_faults"}, s), do: {%{"ok" => true}, s}

  defp handle_mock(%{"op" => "net.stats"}, s),
    do: {%{"ok" => true, "sent" => 0, "dropped" => 0, "duplicated" => 0, "delivered" => 0}, s}

  defp handle_mock(%{"op" => "faults.chaos", "intensity" => i}, s),
    do: {%{"ok" => true, "intensity" => i}, s}

  defp handle_mock(%{"op" => "faults.clear"}, s), do: {%{"ok" => true}, s}
  defp handle_mock(%{"op" => "trace.enable"}, s), do: {%{"ok" => true}, s}
  defp handle_mock(%{"op" => "trace.disable"}, s), do: {%{"ok" => true}, s}

  defp handle_mock(%{"op" => "trace.read"}, s),
    do: {%{"ok" => true, "events" => [%{"channel" => "clock"}]}, s}

  defp handle_mock(%{"op" => "snapshot.save", "name" => name}, %{snaps: snaps} = s),
    do: {%{"ok" => true, "name" => name}, %{s | snaps: Map.put(snaps, name, true)}}

  defp handle_mock(%{"op" => "snapshot.restore", "name" => name}, %{snaps: snaps} = s) do
    if Map.has_key?(snaps, name) do
      {%{"ok" => true, "name" => name}, s}
    else
      {%{"ok" => false, "error" => "unknown snapshot: #{name}"}, s}
    end
  end
end
