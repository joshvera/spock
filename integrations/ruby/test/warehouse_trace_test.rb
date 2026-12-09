# frozen_string_literal: true

require "minitest/autorun"
require_relative "../lib/warehouse"
require_relative "../lib/observed_trace"

class WarehouseTraceTest < Minitest::Test
  # The same positive assertion goes red under DROP_CREDIT=1. Never change the
  # model or assertion to accommodate the injected implementation bug.
  def test_reserve_cancel_conforms
    recorder = observe_cancel(drop_credit: ENV["DROP_CREDIT"] == "1")
    result = ObservedTrace.check(recorder)

    assert_equal 0, result.exit_status, result.detail
    assert_equal "matches", result.report.fetch("outcome").fetch("kind")
    assert_equal 3, result.report.fetch("states")
    assert_equal 3, result.report.fetch("matched")
  end

  def test_dropped_credit_diverges_at_cancel
    result = ObservedTrace.check(observe_cancel(drop_credit: true))

    assert_equal 14, result.exit_status, result.detail
    assert_equal "diverges", result.report.fetch("outcome").fetch("kind")
    assert_equal 3, result.report.fetch("outcome").fetch("line")
    assert_equal 3, result.report.fetch("states")
    assert_equal 2, result.report.fetch("matched")
  end

  def test_expect_does_not_turn_a_bad_trace_into_a_pass
    result = ObservedTrace.check(observe_cancel(drop_credit: true), model: "lost_unit")

    assert_equal 12, result.exit_status, result.detail
    assert_equal "invariant", result.report.fetch("outcome").fetch("kind")
    assert_equal "State::conservation", result.report.fetch("outcome").fetch("name")
    assert_equal 3, result.report.fetch("outcome").fetch("line")
  end

  def test_interleaved_attempts_and_repair_have_independent_recorders
    healthy = Warehouse.new
    broken = Warehouse.new(drop_credit: true)
    good_trace = ObservedTrace::Recorder.new(healthy)
    bad_trace = ObservedTrace::Recorder.new(broken)
    healthy.reserve
    good_trace.step("reserve", healthy)
    broken.reserve
    bad_trace.step("reserve", broken)
    broken.cancel
    bad_trace.step("cancel", broken)
    healthy.cancel
    good_trace.step("cancel", healthy)

    bad = ObservedTrace.check(bad_trace)
    good = ObservedTrace.check(good_trace)
    repaired = ObservedTrace.check(observe_cancel(drop_credit: false))
    assert_equal 14, bad.exit_status, bad.detail
    assert_equal 0, good.exit_status, good.detail
    assert_equal 0, repaired.exit_status, repaired.detail
    assert_raises(RuntimeError) { bad_trace.step("reserve", broken) }
    assert_raises(RuntimeError) { bad_trace.finish }
  end

  def test_recorder_snapshots_at_append_time
    state = { "free" => 2, "held" => 0 }
    warehouse = Object.new
    warehouse.define_singleton_method(:snapshot) { state }
    recorder = ObservedTrace::Recorder.new(warehouse)
    state["free"] = 1
    state["held"] = 1
    recorder.step("reserve", warehouse)
    state["free"] = 999
    records = recorder.finish.lines.map { |line| JSON.parse(line) }

    assert_equal({ "free" => 2, "held" => 0 }, records[0].fetch("state"))
    assert_equal({ "free" => 1, "held" => 1 }, records[1].fetch("state"))
  end

  private

  def observe_cancel(drop_credit:)
    warehouse = Warehouse.new(drop_credit: drop_credit)
    recorder = ObservedTrace::Recorder.new(warehouse)
    warehouse.reserve
    recorder.step("reserve", warehouse)
    warehouse.cancel
    recorder.step("cancel", warehouse)
    recorder
  end
end
