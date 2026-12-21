# frozen_string_literal: true

require "minitest/autorun"
require "minitest/spock"
require_relative "../lib/stock_ledger"

class StockLedgerTest < Minitest::Test
  SPEC = File.expand_path("../spec/stock_ledger.spock", __dir__)

  def test_conforms_via_assert_spock_and_stdlib_logger
    assert_spock(SPEC, model: "conserved") do |rec|
      ledger = StockLedger.new(2, logger: rec.logger)
      ledger.reserve
      ledger.cancel
    end
  end

  def test_conforms_via_expect_spock_lifecycle_hook
    rec = expect_spock(SPEC, model: "conserved")
    ledger = StockLedger.new(2, logger: rec.logger)
    ledger.reserve
    ledger.cancel
  end

  def test_partial_scenario_opt_out
    assert_spock(SPEC, model: "conserved", partial: true) do |rec|
      ledger = StockLedger.new(2, logger: rec.logger)
      ledger.reserve
    end
  end

  def test_action_only_mode
    assert_spock(SPEC, model: "conserved", fields: false) do |rec|
      rec.init
      rec.step("reserve")
      rec.step("cancel")
    end
  end

  def test_explicit_recorder_fallback
    assert_spock(SPEC, model: "conserved") do |rec|
      rec.init(free: 2, held: 0)
      rec.step(:reserve, free: 1, held: 1)
      rec.step(:cancel, free: 2, held: 0)
    end
  end
end
