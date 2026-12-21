# frozen_string_literal: true

require "logger"

# Production stock ledger with ZERO Spock dependency —
# it only accepts a standard Ruby ::Logger.
class StockLedger
  attr_reader :free, :held

  def initialize(initial_free, logger: ::Logger.new(nil))
    @free = initial_free
    @held = 0
    @logger = logger
    @logger.info("init") { snapshot }
  end

  def reserve
    @free -= 1
    @held += 1
    @logger.info("reserve") { snapshot }
  end

  def cancel
    @held -= 1
    @free += 1
    @logger.info("cancel") { snapshot }
  end

  # Intentionally drops a unit (forgets to restore @free).
  def cancel_buggy
    @held -= 1
    @logger.info("cancel") { snapshot }
  end

  def snapshot
    { free: @free, held: @held }
  end
end
