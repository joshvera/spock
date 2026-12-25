# frozen_string_literal: true

require "minitest/autorun"
require "ostruct"
require "stringio"
require_relative "../lib/spock/trace"

class SpockTraceTest < Minitest::Test
  SPEC = ENV.fetch("SPOCK_TEST_SPEC") { File.expand_path("fixtures/stock_ledger.spock", __dir__) }

  Snapshot = Struct.new(:free, :held, keyword_init: true)

  # Minimal ActiveSupport::Notifications-compatible in-memory bus for unit tests
  # (zero external gem dependency).
  class FakeNotificationsBus
    attr_reader :subscribers

    def initialize
      @subscribers = []
    end

    def subscribe(pattern, &block)
      sub = { pattern: pattern, block: block }
      @subscribers << sub
      sub
    end

    def unsubscribe(sub)
      @subscribers.delete(sub)
    end

    def instrument(name, payload = {})
      started = Time.now
      result = block_given? ? yield(payload) : nil
      finished = Time.now
      @subscribers.dup.each do |sub|
        matched = sub[:pattern].is_a?(Regexp) ? (name =~ sub[:pattern]) : (name == sub[:pattern])
        sub[:block].call(name, started, finished, "tx-1", payload) if matched
      end
      result
    end
  end

  def test_trace_builder_snapshot_immutability_and_types
    state = { free: 2, held: 0 }
    trace = Spock::Trace.new(state)
    state[:free] = 999

    assert_equal 2, trace.lines[0]["state"]["free"]
    assert_equal 0, trace.lines[0]["state"]["held"]

    trace.step(:reserve, Snapshot.new(free: 1, held: 1))
    trace.step("cancel", free: 2, held: 0, args: [])

    assert_equal 3, trace.size
    assert_equal "reserve", trace.lines[1]["action"]
    assert_equal 1, trace.lines[1]["state"]["held"]
    assert_equal [], trace.lines[2]["args"]

    report = Spock::Trace.assert_conforms(trace, SPEC, model: "conserved")
    assert report.matches?
    assert_equal 3, report.matched
  end

  def test_trace_builder_strict_validation_errors
    assert_raises(TypeError) { Spock::Trace.new("not a hash") }
    assert_raises(RangeError) { Spock::Trace.new({ free: Float::NAN }) }
    assert_raises(RangeError) { Spock::Trace.new({ free: Float::INFINITY }) }

    cyclic = {}
    cyclic["self"] = cyclic
    assert_raises(ArgumentError) { Spock::Trace.new(cyclic) }

    trace = Spock::Trace.new(free: 2, held: 0)
    assert_raises(ArgumentError) { trace.init(free: 2, held: 0) }
    assert_raises(ArgumentError) { trace.step("", free: 1, held: 1) }
  end

  def test_sanitizer_drops_non_json_values_and_normalizes_types
    cyclic = { a: 1 }
    cyclic[:loop] = cyclic

    clean = Spock::Trace::Sanitizer.sanitize_state(
      free: 2,
      held: 0,
      role: :primary,
      at: Time.utc(2026, 12, 11, 10, 0, 0),
      tags: Set.new([:a, :b]),
      bad_nan: Float::NAN,
      bad_inf: Float::INFINITY,
      bad_proc: proc { 1 },
      bad_thread: Thread.current,
      bad_err: RuntimeError.new("boom"),
      bad_cycle: cyclic
    )

    assert_equal 2, clean["free"]
    assert_equal "primary", clean["role"]
    assert_equal "2026-12-11T10:00:00.000000Z", clean["at"]
    assert_equal %w[a b], clean["tags"].sort
    refute clean.key?("bad_nan")
    refute clean.key?("bad_inf")
    refute clean.key?("bad_proc")
    refute clean.key?("bad_thread")
    refute clean.key?("bad_err")
    assert_equal({ "a" => 1 }, clean["bad_cycle"])
  end

  def test_expect_with_stdlib_logger_and_strict_defaults
    report = Spock::Trace.expect(SPEC, model: "conserved") do |rec|
      log = rec.logger
      assert_kind_of ::Logger, log

      # Standard ::Logger block form (100% compatible with real stdlib ::Logger)
      log.info("init") { { free: 2, held: 0 } }
      log.info("reserve") { { free: 1, held: 1, ignored_proc: proc {} } }
      log.info({ action: "cancel", free: 2, held: 0 })
    end

    assert report.matches?
    assert_equal 3, report.matched
  end

  def test_logger_with_prose_mapper_and_with_level
    mapper = lambda do |msg|
      case msg
      when "reserved" then [:step, "reserve", { free: 1, held: 1 }]
      when "canceled" then [:step, "cancel", { free: 2, held: 0 }]
      end
    end

    report = Spock::Trace.expect(
      SPEC,
      model: "conserved",
      init: { free: 2, held: 0 },
      logger_mapper: mapper
    ) do |rec|
      rec.logger.info { "reserved" }
      rec.logger.with_level(:error) do
        rec.logger.info { "this should be filtered out by level" }
      end
      rec.logger.info("canceled")
    end

    assert report.matches?
    assert_equal 3, report.matched
  end

  def test_notifications_bridge_auto_maps_and_detaches_cleanly
    bus = FakeNotificationsBus.new

    report = Spock::Trace.expect(
      SPEC,
      model: "conserved",
      notifications: /\.ledger\z/,
      notifications_bus: bus
    ) do
      assert_equal 1, bus.subscribers.size
      bus.instrument("init.ledger", free: 2, held: 0, obj: Object.new)
      bus.instrument("reserve.ledger", free: 1, held: 1, cb: proc {})
      bus.instrument("cancel.ledger", free: 2, held: 0)
    end

    assert report.matches?
    assert_equal 0, bus.subscribers.size
  end

  def test_emit_helpers_and_thread_scoping
    # No-op when no collector is active
    assert_nil Spock::Trace.emit_init(free: 2, held: 0)

    report = Spock::Trace.expect(SPEC, model: "conserved", scope: :thread) do
      Spock::Trace.emit_init(free: 2, held: 0)
      t = Thread.new { Spock::Trace.emit_step("cancel", free: 99, held: 99) }
      t.join
      Spock::Trace.emit_step("reserve", free: 1, held: 1)
      Spock::Trace.emit_step("cancel", free: 2, held: 0)
    end

    assert report.matches?
    assert_equal 3, report.matched
  end

  def test_expect_preserves_original_error_and_cleans_up_hooks
    bus = FakeNotificationsBus.new

    err = assert_raises(RuntimeError) do
      Spock::Trace.expect(
        SPEC,
        model: "conserved",
        notifications: /\.ledger\z/,
        notifications_bus: bus
      ) do
        assert_equal 1, bus.subscribers.size
        raise "boom inside block"
      end
    end

    assert_equal "boom inside block", err.message
    assert_equal 0, bus.subscribers.size
  end

  def test_action_only_fields_false_mode_and_partial_opt_out
    report = Spock::Trace.expect(SPEC, model: "conserved", fields: false) do |rec|
      rec.init
      rec.step("reserve")
      rec.step("cancel")
    end
    assert report.matches?

    partial_report = Spock::Trace.expect(SPEC, model: "conserved", partial: true) do |rec|
      rec.init(free: 2, held: 0)
      rec.step("reserve", free: 1, held: 1)
    end
    assert partial_report.matches?
  end

  def test_rich_failure_diagnostics_format
    # 1. Divergence diagnostic (why: + trace:)
    div_trace = Spock::Trace.new(free: 2, held: 0)
    div_trace.step("reserve", free: 1, held: 1)
    div_trace.step("cancel", free: 1, held: 0)

    div = Spock::Trace.check(div_trace, SPEC, model: "conserved")
    assert_equal 14, div.exit_code
    assert_equal "diverges", div.kind
    assert_includes div.summary, "why:"
    assert_includes div.summary, "free: spec expects 2, observed 1"
    assert_includes div.summary, "trace:"
    assert_includes div.summary, "3  x diverges here"

    # 2. Invariant violation diagnostic (lost_unit)
    inv = Spock::Trace.check(div_trace, SPEC, model: "lost_unit")
    assert_equal 12, inv.exit_code
    assert_equal "invariant", inv.kind
    assert_includes inv.summary, "violates invariant State::conservation"
    assert_includes inv.summary, "<-- invariant violated"

    # 3. Strict coverage gate failure diagnostic (coverage errors: + hint:)
    cov_trace = Spock::Trace.new(free: 2, held: 0)
    cov_trace.step("reserve", free: 1, held: 1)

    cov_err = assert_raises(Spock::Trace::ConformanceError) do
      Spock::Trace.assert_conforms(cov_trace, SPEC, model: "conserved")
    end
    assert_equal 16, cov_err.report.exit_code
    assert_equal "coverage", cov_err.report.kind
    assert_includes cov_err.message, "coverage errors:"
    assert_includes cov_err.message, "State::cancel"
    assert_includes cov_err.message, "hint: pass `partial: true` or `fields: false`"
  end

  def test_coverage_tracker_and_protocol_errors
    tracker = Spock::Trace::CoverageTracker.new

    t1 = Spock::Trace.new(free: 2, held: 0).step("reserve", free: 1, held: 1)
    Spock::Trace.assert_conforms(t1, SPEC, model: "conserved", partial: true, coverage: tracker)

    res1 = tracker.check(require_all_actions: true)
    refute res1.ok?
    assert_includes res1.missing_actions, "State::cancel"

    t2 = Spock::Trace.new(free: 2, held: 0)
                     .step("reserve", free: 1, held: 1)
                     .step("cancel", free: 2, held: 0)
    Spock::Trace.assert_conforms(t2, SPEC, model: "conserved", coverage: tracker)

    assert tracker.assert_coverage!(require_all_actions: true, require_all_fields: true, max_stutters: 0).ok?

    assert_raises(Spock::Trace::ProtocolError) do
      Spock::Trace.check("", SPEC, model: "conserved")
    end
    assert_raises(Spock::Trace::ProtocolError) do
      Spock::Trace.check(t2, SPEC, model: "conserved", spock_bin: "/nonexistent/spock-binary")
    end
  end

  def test_thread_safety_of_recorder
    rec = Spock::Trace.record(init: { free: 2, held: 0 })
    threads = 10.times.map do
      Thread.new do
        5.times { rec.step("reserve", free: 1, held: 1) }
      end
    end
    threads.each(&:join)
    assert_equal 51, rec.size
  end

  def test_coverage_tracker_rejects_zero_traces_vacuous_pass
    tracker = Spock::Trace::CoverageTracker.new

    res_actions = tracker.check(require_all_actions: true)
    refute res_actions.ok?
    assert_includes res_actions.message, "no traces recorded"

    res_fields = tracker.check(require_all_fields: true)
    refute res_fields.ok?
    assert_includes res_fields.message, "no traces recorded"

    assert_raises(Spock::Trace::ConformanceError) do
      tracker.assert_coverage!(require_all_actions: true, require_all_fields: true)
    end
  end

  def test_logger_with_level_is_thread_local_and_reentrant
    rec = Spock::Trace.record(init: { free: 2, held: 0 })
    log = rec.logger
    seen_other_thread = nil

    log.with_level(:error) do
      log.info("reserve") { { free: 1, held: 1 } }
      t = Thread.new { seen_other_thread = log.level }
      t.join
      log.with_level(:debug) do
        log.info("reserve") { { free: 1, held: 1 } }
      end
    end

    assert_equal ::Logger::DEBUG, seen_other_thread
    assert_equal ::Logger::DEBUG, log.level
    assert_equal 2, rec.size
  end

  def test_driver_dsl_protocol_prefix_stripping_and_error_recovery
    input = StringIO.new([
      JSON.generate({ op: "reset", run: 0, seed: 42, faults: { drop: 10 } }),
      JSON.generate({ op: "step", action: "State::reserve", args: [] }),
      JSON.generate({ op: "step", action: "State::unknown_op", args: [] }),
      "{not-json",
      JSON.generate({ op: "step", action: "cancel", args: [] }),
      JSON.generate({ op: "step", action: "State::cancel", args: [] }),
      JSON.generate({ op: "quit" })
    ].join("\n") + "\n")
    output = StringIO.new

    seen_ctx = nil
    free = 0
    held = 0

    Spock::Trace.drive(input: input, output: output) do |d|
      d.on_reset do |run:, seed:, faults:|
        seen_ctx = { run: run, seed: seed, faults: faults }
        free = 2
        held = 0
        { free: free, held: held }
      end

      d.on("reserve") do
        raise "no free stock" unless free > 0

        free -= 1
        held += 1
        { free: free, held: held }
      end

      d.on("cancel") do
        raise "nothing held" unless held > 0

        held -= 1
        free += 1
        { free: free, held: held }
      end
    end

    assert_equal({ run: 0, seed: 42, faults: { "drop" => 10 } }, seen_ctx)
    responses = output.string.lines.map { |l| JSON.parse(l) }
    assert_equal 6, responses.size
    assert_equal({ "state" => { "free" => 2, "held" => 0 } }, responses[0])
    assert_equal({ "state" => { "free" => 1, "held" => 1 } }, responses[1])
    assert_includes responses[2]["error"], "unknown action"
    assert_includes responses[3]["error"], "invalid JSON"
    assert_equal({ "state" => { "free" => 2, "held" => 0 } }, responses[4])
    assert_equal({ "error" => "nothing held" }, responses[5])
  end

  def test_driver_sut_and_state_extractor_dispatch
    sut_class = Class.new do
      def initialize(stock)
        @free = stock
        @held = 0
      end

      def reserve
        @free -= 1
        @held += 1
      end

      def cancel
        @held -= 1
        @free += 1
      end

      def snapshot
        { free: @free, held: @held }
      end
    end

    input = StringIO.new([
      JSON.generate({ op: "reset", run: 1, seed: 7, faults: {} }),
      JSON.generate({ op: "step", action: "State::reserve", args: [] }),
      JSON.generate({ op: "step", action: "State::cancel", args: [] }),
      JSON.generate({ op: "quit" })
    ].join("\n") + "\n")
    output = StringIO.new

    Spock::Trace.drive(
      input: input,
      output: output,
      reset: ->(run:, seed:, faults:) { sut_class.new(2) },
      state: ->(sut) { sut.snapshot }
    )

    responses = output.string.lines.map { |l| JSON.parse(l) }
    assert_equal [
      { "state" => { "free" => 2, "held" => 0 } },
      { "state" => { "free" => 1, "held" => 1 } },
      { "state" => { "free" => 2, "held" => 0 } }
    ], responses
  end

  def test_runner_daemon_flag_opt_in_and_no_daemon
    trace = Spock::Trace.new(free: 2, held: 0)
                        .step("reserve", free: 1, held: 1)
                        .step("cancel", free: 2, held: 0)

    local_report = Spock::Trace.assert_conforms(trace, SPEC, model: "conserved", daemon: false)
    assert local_report.matches?

    daemon_report = Spock::Trace.assert_conforms(trace, SPEC, model: "conserved", daemon: true)
    assert daemon_report.matches?
  end

  def test_close_cutoff_never_drops_or_appends_after_close_issue_74
    notified = []
    notify_mutex = Mutex.new
    had_as = Object.const_defined?(:ActiveSupport)
    unless had_as
      as_mod = Module.new
      notif_mod = Module.new do
        define_singleton_method(:instrument) do |name, payload|
          notify_mutex.synchronize { notified << [name, payload] }
        end
      end
      as_mod.const_set(:Notifications, notif_mod)
      Object.const_set(:ActiveSupport, as_mod)
    end

    begin
      # 1. Deterministic race: worker paused right before acquiring recorder lock;
      # close! wins, trace stays at 1, and emit falls back to ActiveSupport::Notifications.
      r = Spock::Trace::Recorder.new(init: { n: 0 }, register_emitter: true)
      paused = Queue.new
      resume = Queue.new
      t = Thread.new do
        hook = TracePoint.new(:call) do |e|
          next unless e.method_id == :__record_if_open__

          paused << true
          resume.pop
        end
        hook.enable { Spock::Trace.emit_observe(n: 1) }
      end
      paused.pop
      r.close!
      at_close = r.length
      resume << true
      t.join

      assert_equal 1, at_close
      assert_equal 1, r.length, "closed recorder must never grow after close! returns"
      assert_equal 1, notified.length, "rejected emit must take ActiveSupport fallback instead of dropping"
      assert_equal "spock.observe", notified[0][0]
      assert_equal({ "n" => 1 }, notified[0][1])

      # 2. Concurrent stress: 200 concurrent close! vs emit_observe races.
      # Every emit must land in EITHER the recorder before close! returns OR ActiveSupport;
      # trace length must never grow after close! returns.
      200.times do |i|
        notify_mutex.synchronize { notified.clear }
        rec = Spock::Trace::Recorder.new(init: { n: 0 }, register_emitter: true)
        worker = Thread.new { Spock::Trace.emit_observe(n: i + 1) }
        Thread.pass if (i % 2).zero?
        rec.close!
        len_at_close = rec.length
        worker.join
        len_after = rec.length

        assert_equal len_at_close, len_after, "trace grew after close! on iteration #{i}"
        in_trace = len_at_close - 1
        in_fallback = notify_mutex.synchronize { notified.length }
        assert_equal 1, in_trace + in_fallback,
                     "emit was dropped or duplicated on iteration #{i}: trace=#{in_trace} fallback=#{in_fallback}"
      end
    ensure
      Object.send(:remove_const, :ActiveSupport) unless had_as
    end
  end
end

class SpockTraceBudgetTest < Minitest::Test
  def test_a_run_past_max_states_is_a_checker_report_not_a_protocol_error
    require "tmpdir"
    Dir.mktmpdir do |dir|
      spec = File.join(dir, "ticking.spock")
      File.write(spec, "struct State { h: Int }\nimpl State {\n    action init() -> State { State { h: 0 } }\n    action tick(self) -> State { require self.h < 3; State { h: self.h + 1 } }\n    action next(self) -> State { self.tick() }\n}\nmodel m { init = State::init; next = State::next; deadlock = false; hidden = [State::tick]; }\n")
      report = Spock::Trace::Runner.check("{}\n{}\n", spec, max_states: 1)
      assert_equal 20, report.exit_code
    end
  end
end
