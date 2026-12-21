# frozen_string_literal: true

require "minitest/autorun"
require_relative "../../spock-trace/lib/spock/trace"
require_relative "../lib/minitest/spock"

class MinitestSpockTest < Minitest::Test
  SPEC = ENV.fetch("SPOCK_TEST_SPEC") { File.expand_path("../examples/stock_ledger/spec/stock_ledger.spock", __dir__) }

  class Warehouse
    def initialize(initial_free, logger: nil, drop_credit: false)
      @free = initial_free
      @held = 0
      @logger = logger
      @drop_credit = drop_credit
      @logger.info("init") { snapshot } if @logger
    end

    def snapshot
      { "free" => @free, "held" => @held }
    end

    def reserve
      @free -= 1
      @held += 1
      @logger.info("reserve") { snapshot } if @logger
    end

    def cancel
      @held -= 1
      @free += 1 unless @drop_credit
      @logger.info("cancel") { snapshot } if @logger
    end
  end

  def test_assert_spock_block_with_logger_strict
    report = assert_spock(SPEC, model: "conserved") do |rec|
      w = Warehouse.new(2, logger: rec.logger)
      w.reserve
      w.cancel
    end

    assert_equal 3, report.matched
    assert_equal 3, report.states
  end

  def test_expect_spock_lifecycle_hook_strict
    rec = expect_spock(SPEC, model: "conserved")
    w = Warehouse.new(2, logger: rec.logger)
    w.reserve
    w.cancel
  end

  def test_expect_spock_partial_and_fields_false
    rec1 = expect_spock(SPEC, model: "conserved", partial: true)
    w = Warehouse.new(2, logger: rec1.logger)
    w.reserve

    rec2 = expect_spock(SPEC, model: "conserved", fields: false)
    rec2.init
    rec2.step("reserve")
    rec2.step("cancel")
  end

  def test_assert_conforms_to_spec_strict_defaults_and_tracker
    w = Warehouse.new(2)
    trace = Minitest::Spock.new(w.snapshot)
    w.reserve
    trace.step("reserve", w.snapshot, args: [])
    w.cancel
    trace.step("cancel", w.snapshot, args: [])

    tracker = Minitest::Spock::CoverageTracker.new
    report = assert_conforms_to_spec(trace, SPEC, model: "conserved", coverage: tracker)
    assert_equal 3, report.matched
    assert tracker.assert_coverage!(require_all_actions: true, require_all_fields: true, max_stutters: 0).ok?
  end

  def test_strict_coverage_fails_assert_conforms_to_spec_unless_partial
    trace = Minitest::Spock.new(free: 2, held: 0).step("reserve", free: 1, held: 1)

    err = assert_raises(Minitest::Assertion) do
      assert_conforms_to_spec(trace, SPEC, model: "conserved")
    end
    assert_includes err.message, "coverage errors:"
    assert_includes err.message, "hint: pass `partial: true`"

    # Explicit opt-out passes
    report = assert_conforms_to_spec(trace, SPEC, model: "conserved", partial: true)
    assert report.matches?
  end

  def test_dropped_credit_diverges_at_line_3
    w = Warehouse.new(2, drop_credit: true)
    trace = Minitest::Spock.new(w.snapshot)
    w.reserve
    trace.step("reserve", w.snapshot, args: [])
    w.cancel
    trace.step("cancel", w.snapshot, args: [])

    report = Minitest::Spock.check(trace, SPEC, model: "conserved")
    assert_equal 14, report.exit_code
    assert_equal "diverges", report.kind
    assert_equal 3, report.line
    assert_equal 2, report.matched
    assert_includes report.summary, "why:"
    assert_includes report.summary, "trace:"

    assert_raises(Minitest::Spock::ConformanceError) do
      Minitest::Spock.assert_conforms(trace, SPEC, model: "conserved")
    end
  end

  def test_lost_unit_expect_does_not_mask_invariant_violation
    w = Warehouse.new(2, drop_credit: true)
    trace = Minitest::Spock.new(w.snapshot)
    w.reserve
    trace.step("reserve", w.snapshot, args: [])
    w.cancel
    trace.step("cancel", w.snapshot, args: [])

    report = Minitest::Spock.check(trace, SPEC, model: "lost_unit")
    assert_equal 12, report.exit_code
    assert_equal "invariant", report.kind
    assert_equal 3, report.line
    assert_includes report.summary, "<-- invariant violated"
  end

  def test_expect_spock_does_not_mask_prior_test_failure
    # Simulate a failing Minitest::Test where expect_spock has an empty trace:
    # before_teardown must NOT raise ProtocolError("cannot check an empty trace")
    # when the test already failed.
    klass = Class.new(Minitest::Test) do
      def test_fails_early
        expect_spock(MinitestSpockTest::SPEC, model: "conserved")
        flunk "original failure"
      end
    end

    result = klass.new(:test_fails_early).run
    assert_equal 1, result.failures.size
    assert_equal "original failure", result.failures.first.message
  end

  def test_snapshot_immutability_and_missing_binary
    state = { "free" => 2, "held" => 0 }
    trace = Minitest::Spock.new(state)
    state["free"] = 999
    assert_equal 2, trace.lines[0]["state"]["free"]

    assert_raises(RangeError) { Minitest::Spock.new({ "free" => Float::NAN }) }

    assert_raises(Minitest::Spock::ProtocolError) do
      Minitest::Spock.check(trace, SPEC, model: "conserved", spock_bin: "/nonexistent/spock-binary")
    end
  end

  def test_minitest_spock_drive_reexport
    require "stringio"
    input = StringIO.new(
      "{\"op\":\"reset\",\"run\":0,\"seed\":1,\"faults\":{}}\n" \
      "{\"op\":\"step\",\"action\":\"State::reserve\",\"args\":[]}\n" \
      "{\"op\":\"quit\"}\n"
    )
    output = StringIO.new

    Minitest::Spock.drive(input: input, output: output) do |d|
      w = nil
      d.on_reset { w = Warehouse.new(2); w.snapshot }
      d.on("reserve") { w.reserve; w.snapshot }
    end

    lines = output.string.lines.map { |l| JSON.parse(l) }
    assert_equal [
      { "state" => { "free" => 2, "held" => 0 } },
      { "state" => { "free" => 1, "held" => 1 } }
    ], lines
  end

  def test_minitest_spock_dst_reexport
    assert_same Spock::Dst, Minitest::Spock::Dst
    assert_same Spock::Dst::Ctl, Minitest::Spock::Dst::Ctl
    assert_same Spock::Dst::Sqlite, Minitest::Spock::Dst::Sqlite
    assert_same Spock::Dst::Rng, Minitest::Spock::Dst::Rng
    assert_same Spock::Dst::Emitter, Minitest::Spock::Dst::Emitter
    assert_same Spock::Dst::Spy, Minitest::Spock::Dst::Spy
    assert_same Spock::Dst::Barrier, Minitest::Spock::Dst::Barrier

    rng = Minitest::Spock::Dst::Rng.from_seed(11)
    order = Minitest::Spock::Dst::Barrier.race(
      { a: ->(b) { b.arrive(:go); 1 }, b: ->(b) { b.arrive(:go); 2 } },
      rng: rng
    )
    assert_equal({ a: 1, b: 2 }, order)
  end
end
