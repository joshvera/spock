# frozen_string_literal: true

require "minitest/autorun"
require "minitest/spock"
require_relative "../lib/stock_ledger"

class StockLedgerFailingExamplesTest < Minitest::Test
  SPEC = File.expand_path("../spec/stock_ledger.spock", __dir__)

  def require_failing_examples!
    return unless ENV["SPOCK_FAILING_EXAMPLES"].to_s.empty?

    skip "set SPOCK_FAILING_EXAMPLES=1 to run intentionally failing Spock examples"
  end

  def test_failing_divergence
    require_failing_examples!
    assert_spock(SPEC, model: "conserved") do |rec|
      ledger = StockLedger.new(2, logger: rec.logger)
      ledger.reserve
      ledger.cancel_buggy
    end
  end

  def test_failing_invariant_violation
    require_failing_examples!
    assert_spock(SPEC, model: "lost_unit") do |rec|
      ledger = StockLedger.new(2, logger: rec.logger)
      ledger.reserve
      ledger.cancel_buggy
    end
  end

  def test_failing_coverage_gate
    require_failing_examples!
    assert_spock(SPEC, model: "conserved") do |rec|
      ledger = StockLedger.new(2, logger: rec.logger)
      ledger.reserve
    end
  end
end
