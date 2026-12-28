# frozen_string_literal: true

require "minitest/autorun"
require "json"
require "stringio"
require_relative "../lib/spock-trace"

class SpockDstTest < Minitest::Test
  # Minimal in-memory duplex mock device for testing JSON-lines host protocols
  # (/dev/spock_ctl and /dev/spock_sqlite) without requiring WASI host devices.
  class MockDevice
    attr_reader :requests

    def initialize(&handler)
      @handler = handler
      @requests = []
      @out_lines = []
      @in_buf = +""
      @closed = false
    end

    def write(str)
      @in_buf << str
      while (idx = @in_buf.index("\n"))
        line = @in_buf.slice!(0..idx).strip
        next if line.empty?

        req = JSON.parse(line)
        @requests << req
        resp = @handler.call(req)
        @out_lines << (JSON.generate(resp) + "\n")
      end
      str.bytesize
    end

    def flush; end

    def gets
      @out_lines.shift
    end

    def close
      @closed = true
    end

    def closed?
      @closed
    end
  end

  # -- Environment helpers & warm_loop --

  def test_env_helpers_parse_and_default
    prev = {
      "SPOCK_SEED" => ENV["SPOCK_SEED"],
      "SPOCK_STEPS" => ENV["SPOCK_STEPS"],
      "SPOCK_FAULTS" => ENV["SPOCK_FAULTS"]
    }
    ENV.delete("SPOCK_SEED")
    ENV.delete("SPOCK_STEPS")
    ENV.delete("SPOCK_FAULTS")

    assert_equal 0, Spock::Dst.env_seed
    assert_equal 7, Spock::Dst.env_seed(7)
    assert_equal 20, Spock::Dst.env_steps
    assert_equal 50, Spock::Dst.env_steps(50)
    assert_equal({}, Spock::Dst.env_faults)

    ENV["SPOCK_SEED"] = "12345"
    ENV["SPOCK_STEPS"] = "40"
    ENV["SPOCK_FAULTS"] = '{"drop":15,"reorder":5}'

    assert_equal 12_345, Spock::Dst.env_seed
    assert_equal 40, Spock::Dst.env_steps
    assert_equal({ "drop" => 15, "reorder" => 5 }, Spock::Dst.env_faults)

    ENV["SPOCK_SEED"] = "not-an-int"
    ENV["SPOCK_FAULTS"] = "{bad-json"
    assert_equal 9, Spock::Dst.env_seed(9)
    assert_equal({}, Spock::Dst.env_faults)
  ensure
    prev.each { |k, v| v.nil? ? ENV.delete(k) : ENV[k] = v }
  end

  def test_warm_loop_multi_seed_protocol
    seed_input = StringIO.new([
      JSON.generate({ seed: 0, steps: 10, faults: { drop: 5 } }),
      JSON.generate({ seed: 1, steps: 15, faults: {} }),
      JSON.generate({ seed: 2, faults: { vfs: 1 } })
    ].join("\n") + "\n")
    ack_output = StringIO.new

    seen = []
    ran = Spock::Dst.warm_loop(default_steps: 25, reader: seed_input, writer: ack_output) do |seed, steps, faults|
      seen << [seed, steps, faults]
    end

    assert_equal 3, ran
    assert_equal [
      [0, 10, { "drop" => 5 }],
      [1, 15, {}],
      [2, 25, { "vfs" => 1 }]
    ], seen
    assert_equal "done\ndone\ndone\n", ack_output.string
  end

  def test_warm_loop_fallback_when_device_missing
    prev_seed = ENV["SPOCK_SEED"]
    prev_steps = ENV["SPOCK_STEPS"]
    ENV["SPOCK_SEED"] = "77"
    ENV["SPOCK_STEPS"] = "12"

    seen = []
    ran = Spock::Dst.warm_loop(path: "/nonexistent/spock_seed_for_test") do |seed, steps, faults|
      seen << [seed, steps, faults]
    end

    assert_equal 1, ran
    assert_equal [[77, 12, {}]], seen
  ensure
    prev_seed.nil? ? ENV.delete("SPOCK_SEED") : ENV["SPOCK_SEED"] = prev_seed
    prev_steps.nil? ? ENV.delete("SPOCK_STEPS") : ENV["SPOCK_STEPS"] = prev_steps
  end

  # -- SplitMix64 Rng --

  def test_rng_determinism_and_operations
    r1 = Spock::Dst::Rng.from_seed(42)
    r2 = Spock::Dst::Rng.new(42)
    r3 = Spock::Dst::Rng.new(43)

    seq1 = 8.times.map { r1.next_u64 }
    seq2 = 8.times.map { r2.next_u64 }
    seq3 = 8.times.map { r3.next_u64 }

    assert_equal seq1, seq2
    refute_equal seq1, seq3
    assert(seq1.all? { |v| v >= 0 && v < (1 << 64) })

    # Exact SplitMix64 check against Rust spock_trace::dst::Rng::from_seed(0)
    r0 = Spock::Dst::Rng.new(0)
    # state = 0 ^ 0x9e3779b97f4a7c15; next state = (2 * GAMMA) & MASK64
    expected_z = (2 * 0x9e37_79b9_7f4a_7c15) & 0xFFFF_FFFF_FFFF_FFFF
    expected_z = ((expected_z ^ (expected_z >> 30)) * 0xbf58_476d_1ce4_e5b9) & 0xFFFF_FFFF_FFFF_FFFF
    expected_z = ((expected_z ^ (expected_z >> 27)) * 0x94d0_49bb_1331_11eb) & 0xFFFF_FFFF_FFFF_FFFF
    expected_z = (expected_z ^ (expected_z >> 31)) & 0xFFFF_FFFF_FFFF_FFFF
    assert_equal expected_z, r0.next_u64

    # Bounds, ranges, floats, chance, sample, shuffle, bytes
    assert_equal 0, r1.int(0)
    assert_equal 0, r1.int(-5)
    20.times do
      f = r1.rand
      assert f >= 0.0 && f < 1.0
      v = r1.rand(1..5)
      assert v >= 1 && v <= 5
      e = r1.rand(1...5)
      assert e >= 1 && e < 5
    end
    refute r1.chance?(0)
    assert r1.chance?(100)
    assert_nil r1.sample([])
    assert_includes %w[a b c], r1.sample(%w[a b c])

    arr = [1, 2, 3, 4, 5, 6]
    s1 = Spock::Dst::Rng.new(99).shuffle(arr)
    s2 = Spock::Dst::Rng.new(99).shuffle(arr)
    assert_equal s1, s2
    assert_equal arr.sort, s1.sort

    b1 = Spock::Dst::Rng.new(7).bytes(13)
    b2 = Spock::Dst::Rng.new(7).bytes(13)
    assert_equal 13, b1.bytesize
    assert_equal Encoding::BINARY, b1.encoding
    assert_equal b1, b2
  end

  # -- Emitter --

  def test_emitter_all_call_forms
    buf = StringIO.new
    out = Spock::Dst::Emitter.new(buf, autoflush: true)

    out.init(alice: 10, bob: 10)
    out.step("State::transfer", [0, 2], { alice: 8, bob: 12 })
    out.step("State::transfer", [1, 1], alice: 9, bob: 11)
    out.step("State::tick", { alice: 9, bob: 11 })
    out.step("State::tick", alice: 9, bob: 11)
    out.step0("State::noop", state: "ok")
    out.observe(alice: 9, bob: 11)
    out.flush

    lines = buf.string.lines.map { |l| JSON.parse(l) }
    assert_equal 7, lines.length
    assert_equal({ "state" => { "alice" => 10, "bob" => 10 } }, lines[0])
    assert_equal({ "action" => "State::transfer", "args" => [0, 2], "state" => { "alice" => 8, "bob" => 12 } }, lines[1])
    assert_equal({ "action" => "State::transfer", "args" => [1, 1], "state" => { "alice" => 9, "bob" => 11 } }, lines[2])
    assert_equal({ "action" => "State::tick", "args" => [], "state" => { "alice" => 9, "bob" => 11 } }, lines[3])
    assert_equal({ "action" => "State::tick", "args" => [], "state" => { "alice" => 9, "bob" => 11 } }, lines[4])
    assert_equal({ "action" => "State::noop", "args" => [], "state" => { "state" => "ok" } }, lines[5])
    assert_equal({ "state" => { "alice" => 9, "bob" => 11 } }, lines[6])

    assert_raises(ArgumentError) { out.step("", { x: 1 }) }
  end

  # -- Ctl (/dev/spock_ctl) --

  def test_ctl_all_operations_and_error_handling
    assert_nil Spock::Dst::Ctl.try_connect(path: "/nonexistent/spock_ctl_test")

    dev = MockDevice.new do |req|
      case req["op"]
      when "ping"
        { "ok" => true, "host" => "spock-dst-wasm", "version" => "0.17.0" }
      when "vfs.power_loss"
        { "ok" => true, "power_losses" => 3 }
      when "vfs.inject_write_err", "vfs.inject_torn_write", "net.partition", "net.heal",
           "net.set_faults", "faults.clear", "trace.enable", "trace.disable"
        { "ok" => true }
      when "vfs.set_max_bytes"
        { "ok" => true, "max_bytes" => req["bytes"] }
      when "vfs.corrupt_file"
        { "ok" => true, "changed" => true }
      when "vfs.stats"
        {
          "ok" => true, "writes" => 10, "reads" => 5, "syncs" => 2, "ioerrs" => 1,
          "enospc" => 0, "torn_writes" => 1, "power_losses" => 3, "corrupts" => 1,
          "total_bytes" => 512, "dirty_files" => 1
        }
      when "time.now"
        { "ok" => true, "wall_ns" => 1_735_689_601_000_000_000, "wall_ms" => 1_735_689_601_000,
          "mono_ns" => 1_000_000_000, "mono_ms" => 1000, "warped_ms" => 500 }
      when "time.advance_ms"
        { "ok" => true, "wall_ms" => 1_735_689_602_000, "mono_ms" => 2000 }
      when "time.jump_wall_ms"
        { "ok" => true, "wall_ms" => 1_735_689_592_000, "mono_ms" => 2000 }
      when "net.stats"
        { "ok" => true, "sent" => 8, "dropped" => 2, "duplicated" => 1, "delivered" => 7 }
      when "faults.chaos"
        { "ok" => true, "intensity" => req["intensity"], "vfs_write_err_pct" => 12, "net_drop_pct" => 12 }
      when "trace.read"
        { "ok" => true, "events" => [{ "channel" => req["channel"] || "vfs", "at_ms" => 100, "event" => { "op" => "fsync" } }] }
      when "snapshot.save"
        { "ok" => true, "name" => req["name"] }
      when "snapshot.restore"
        if req["name"] == "missing"
          { "ok" => false, "error" => "unknown snapshot: missing" }
        else
          { "ok" => true, "name" => req["name"] }
        end
      else
        { "ok" => false, "error" => "unknown op" }
      end
    end

    ctl = Spock::Dst::Ctl.new(io: dev)
    assert_equal "spock-dst-wasm", ctl.ping["host"]
    assert_equal 3, ctl.vfs_power_loss
    ctl.vfs_inject_write_err(2)
    ctl.vfs_inject_torn_write(16)
    ctl.vfs_set_max_bytes(4096)
    ctl.vfs_set_max_bytes(nil)
    assert_equal true, ctl.vfs_corrupt_file("/tmp/wal", 4, 0x0F)

    stats = ctl.vfs_stats
    assert_equal 10, stats.writes
    assert_equal 3, stats.power_losses
    assert_equal 512, stats.total_bytes

    t = ctl.time_now
    assert_equal 1000, t.mono_ms
    assert_equal 500, t.warped_ms
    assert_equal 1_735_689_602_000, ctl.time_advance_ms(1000)
    assert_equal 1_735_689_592_000, ctl.time_jump_wall_ms(-10_000)

    ctl.net_partition(1)
    ctl.net_partition(from: 1, to: 2, blocked: true, asymmetric: true)
    ctl.net_set_faults(drop_pct: 10, reorder_pct: 20, duplicate_pct: 5)
    ctl.net_heal
    nstats = ctl.net_stats
    assert_equal 8, nstats.sent
    assert_equal 2, nstats.dropped

    chaos = ctl.faults_chaos(:medium, domains: [:vfs])
    assert_equal "medium", chaos["intensity"]
    assert_raises(ArgumentError) { ctl.faults_chaos(:extreme) }
    ctl.faults_clear

    ctl.trace_enable(%i[vfs clock])
    events = ctl.trace_read(:vfs)
    assert_equal 1, events.length
    assert_equal "vfs", events[0]["channel"]
    ctl.trace_disable

    ctl.snapshot_save("boot")
    ctl.snapshot_restore("boot")

    err = assert_raises(Spock::Dst::CtlError) { ctl.snapshot_restore("missing") }
    assert_includes err.message, "unknown snapshot: missing"
    assert_equal false, err.response["ok"]

    # Verify exact wire payloads
    ops = dev.requests.map { |r| r["op"] }
    assert_includes ops, "vfs.power_loss"
    assert_includes ops, "vfs.inject_write_err"
    assert_includes ops, "vfs.inject_torn_write"
    assert_includes ops, "vfs.set_max_bytes"
    assert_includes ops, "vfs.corrupt_file"
    assert_includes ops, "time.jump_wall_ms"
    assert_includes ops, "net.partition"
    assert_includes ops, "faults.chaos"
    assert_includes ops, "snapshot.restore"

    ctl.close
    assert ctl.closed?
    assert_raises(Spock::Dst::CtlError) { ctl.ping }
  end

  # -- Sqlite (/dev/spock_sqlite) --

  def test_sqlite_client_protocol_transactions_blobs_and_snapshots
    assert_nil Spock::Dst::Sqlite.try_open(path: "/nonexistent/spock_sqlite_test")

    in_tx = false
    dev = MockDevice.new do |req|
      case req["op"]
      when "open"
        { "ok" => true, "db" => 1 }
      when "version"
        { "ok" => true, "version" => "3.49.1", "version_number" => 3_049_001 }
      when "exec_batch"
        { "ok" => true, "changes" => 0, "total_changes" => 0, "last_insert_row_id" => 0, "in_transaction" => in_tx }
      when "exec"
        sql = req["sql"]
        if sql.start_with?("BEGIN")
          in_tx = true
          { "ok" => true, "columns" => [], "types" => [], "rows" => [], "changes" => 0, "total_changes" => 0, "last_insert_row_id" => 0, "in_transaction" => true }
        elsif sql == "COMMIT" || sql == "ROLLBACK"
          in_tx = false
          { "ok" => true, "columns" => [], "types" => [], "rows" => [], "changes" => 0, "total_changes" => 0, "last_insert_row_id" => 0, "in_transaction" => false }
        elsif sql.include?("FAIL_CONSTRAINT")
          { "ok" => false, "code" => 19, "extended_code" => 2067, "error" => "UNIQUE constraint failed" }
        elsif sql.start_with?("SELECT")
          {
            "ok" => true,
            "columns" => %w[id payload],
            "types" => [nil, nil],
            "rows" => [[1, { "__blob" => [0xDE, 0xAD, 0xBE, 0xEF] }]],
            "changes" => 0, "total_changes" => 1, "last_insert_row_id" => 1, "in_transaction" => in_tx
          }
        else
          {
            "ok" => true, "columns" => [], "types" => [], "rows" => [],
            "changes" => 1, "total_changes" => 1, "last_insert_row_id" => 1, "in_transaction" => in_tx
          }
        end
      when "in_transaction"
        { "ok" => true, "in_transaction" => in_tx }
      when "create_sql_function", "snapshot", "restore", "close"
        { "ok" => true }
      else
        { "ok" => false, "code" => 1, "error" => "unknown op" }
      end
    end

    db = Spock::Dst::Sqlite.new(io: dev)
    assert_equal 1, db.db_id
    assert_equal "3.49.1", db.version
    assert_equal 3_049_001, db.version_number

    db.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, payload BLOB);")
    db.execute("INSERT INTO t VALUES (?, ?)", 1, Spock::Dst::Sqlite.blob("\xDE\xAD\xBE\xEF"))
    assert_equal 1, db.changes
    assert_equal 1, db.last_insert_row_id

    insert_req = dev.requests.find { |r| r["op"] == "exec" && r["sql"].start_with?("INSERT") }
    assert_equal [1, { "__blob" => [0xDE, 0xAD, 0xBE, 0xEF] }], insert_req["params"]

    res = db.query("SELECT id, payload FROM t WHERE id = ?", [1])
    assert_equal %w[id payload], res.columns
    assert_equal 1, res.size
    assert_equal "\xDE\xAD\xBE\xEF".b, res.first[1]
    assert_equal Encoding::BINARY, res.first[1].encoding
    assert_equal [{ "id" => 1, "payload" => "\xDE\xAD\xBE\xEF".b }], res.hashes

    assert_equal 1, db.query_value("SELECT id, payload FROM t")

    db.results_as_hash = true
    assert_equal({ "id" => 1, "payload" => "\xDE\xAD\xBE\xEF".b }, db.query_one("SELECT id, payload FROM t"))
    db.results_as_hash = false

    # Successful transaction commits
    val = db.transaction do
      assert db.in_transaction?
      db.execute("INSERT INTO t VALUES (?, ?)", 2, "ok")
      :committed
    end
    assert_equal :committed, val
    refute db.in_transaction?

    # Failing transaction rolls back and re-raises
    assert_raises(RuntimeError) do
      db.transaction do
        assert db.in_transaction?
        raise "abort tx"
      end
    end
    refute db.in_transaction?
    assert_equal "ROLLBACK", dev.requests.select { |r| r["op"] == "exec" }.last["sql"]

    # Non-local return inside transaction still closes the transaction cleanly
    early_return_helper = lambda do
      db.transaction do
        assert db.in_transaction?
        return :early
      end
    end
    assert_equal :early, early_return_helper.call
    refute db.in_transaction?

    # SQLite error preserves code
    err = assert_raises(Spock::Dst::SqliteError) { db.execute("FAIL_CONSTRAINT") }
    assert_equal 19, err.code
    assert_equal 2067, err.extended_code

    db.create_sql_function("double_it", 1, "SELECT ?1 * 2")
    db.snapshot
    db.restore
    db.close
    assert db.closed?
    assert_raises(Spock::Dst::SqliteError) { db.execute("SELECT 1") }
  end

  # -- Spy (Module#prepend / singleton auto-restore) --

  class SampleGateway
    attr_reader :real_calls

    def initialize
      @real_calls = []
    end

    def charge(amount, currency: "USD")
      @real_calls << [amount, currency]
      yield(amount) if block_given?
      "charged:#{amount}:#{currency}"
    end

    def self.ping(tag)
      "pong:#{tag}"
    end
  end

  def test_spy_instance_sequence_call_through_return_raise_and_auto_restore
    gw = SampleGateway.new

    Spock::Dst::Spy.on(gw, :charge) do |spy|
      spy.sequence(
        :call_through,
        [:return, "cached:ok"],
        [:raise, IOError, "network timeout"],
        Spock::Dst::Spy.call_through
      )

      r1 = gw.charge(10, currency: "EUR")
      assert_equal "charged:10:EUR", r1

      r2 = gw.charge(20, currency: "USD")
      assert_equal "cached:ok", r2

      err = assert_raises(IOError) { gw.charge(30) }
      assert_equal "network timeout", err.message

      yielded = nil
      r4 = gw.charge(40) { |v| yielded = v }
      assert_equal 40, yielded
      assert_equal "charged:40:USD", r4

      # Sequence exhausted -> falls back to default (:call_through)
      assert_equal "charged:50:USD", gw.charge(50)

      assert_equal 5, spy.call_count
      assert spy.called?
      assert_equal [10], spy.calls[0].args
      assert_equal({ currency: "EUR" }, spy.calls[0].kwargs)
      assert_equal :call_through, spy.calls[0].mode
      assert_equal :return, spy.calls[1].mode
      assert_equal :raise, spy.calls[2].mode
      assert_kind_of IOError, spy.calls[2].error
      assert_equal [[10], [20], [30], [40], [50]], spy.args_list
    end

    # Restored automatically after block!
    assert_equal "charged:60:USD", gw.charge(60)
    assert_equal 4, gw.real_calls.length
  end

  def test_spy_class_method_and_zero_ancestor_growth_across_seeds
    # Spying on a class's singleton method
    Spock::Dst::Spy.on(SampleGateway, :ping) do |spy|
      spy.return_value("stubbed")
      assert_equal "stubbed", SampleGateway.ping("a")
      assert_equal 1, spy.call_count
    end
    assert_equal "pong:b", SampleGateway.ping("b")

    # Repeated Spy.on across many warm seeds must NOT grow the ancestor chain
    klass = Class.new do
      def work(x)
        x + 1
      end
    end
    obj = klass.new

    Spock::Dst::Spy.on(klass, :work) { |s| s.return_value(99); assert_equal 99, obj.work(1) }
    ancestors_after_first = klass.ancestors.length

    25.times do
      Spock::Dst::Spy.on(klass, :work) do |s|
        s.raise_error("boom")
        assert_raises(RuntimeError) { obj.work(1) }
      end
    end

    assert_equal ancestors_after_first, klass.ancestors.length
    assert_equal 2, obj.work(1)
  end

  # -- Barrier (deterministic Fiber race barrier) --

  def test_barrier_deterministic_interleaving_and_race_reproduction
    run_once = lambda do |seed|
      rng = Spock::Dst::Rng.new(seed)
      log = []
      barrier = Spock::Dst::Barrier.new(2, rng: rng)

      barrier.spawn(:alice) do |b|
        log << [:alice, :before]
        b.arrive(:midpoint)
        log << [:alice, :after]
        :alice_ok
      end

      barrier.spawn(:bob) do |b|
        log << [:bob, :before]
        b.arrive(:midpoint)
        log << [:bob, :after]
        :bob_ok
      end

      results = barrier.run
      { results: results, log: log, release: barrier.release_order(:midpoint), order: barrier.order }
    end

    # Same seed -> bit-for-bit identical interleaving
    a1 = run_once.call(17)
    a2 = run_once.call(17)
    assert_equal a1, a2
    assert_equal({ alice: :alice_ok, bob: :bob_ok }, a1[:results])

    # Rendezvous invariant: BOTH :before entries happen strictly before ANY :after entry!
    before_indices = a1[:log].each_index.select { |i| a1[:log][i][1] == :before }
    after_indices = a1[:log].each_index.select { |i| a1[:log][i][1] == :after }
    assert before_indices.max < after_indices.min

    # Across seeds, both release orders ([:alice, :bob] and [:bob, :alice]) are explored!
    seen_releases = (0..20).map { |s| run_once.call(s)[:release] }.uniq
    assert_includes seen_releases, %i[alice bob]
    assert_includes seen_releases, %i[bob alice]
  end

  def test_barrier_race_shorthand_and_error_capture
    rng = Spock::Dst::Rng.new(5)
    balance = 10

    # Classic TOCTOU bug deterministically reproduced via Barrier.race!
    Spock::Dst::Barrier.race(
      {
        f1: lambda do |b|
          cur = balance
          b.arrive(:after_read)
          balance = cur - 4
        end,
        f2: lambda do |b|
          cur = balance
          b.arrive(:after_read)
          balance = cur - 3
        end
      },
      rng: rng
    )
    # Lost update: balance is 6 or 7 instead of 3!
    assert_includes [6, 7], balance

    # Error propagation and capture_errors: true
    b_err = Spock::Dst::Barrier.new
    b_err.spawn(:bad) { raise "fiber boom" }
    assert_raises(RuntimeError) { b_err.run }

    b_cap = Spock::Dst::Barrier.new
    b_cap.spawn(:bad) { raise "captured boom" }
    b_cap.spawn(:good) { :ok }
    res = b_cap.run(capture_errors: true)
    assert_equal :ok, res[:good]
    assert_equal "captured boom", b_cap.errors[:bad].message
  end
end
