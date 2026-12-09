# frozen_string_literal: true

class Warehouse
  def initialize(drop_credit: false)
    @free = 2
    @held = 0
    @drop_credit = drop_credit
  end

  def reserve
    raise "no free units" if @free.zero?
    @free -= 1
    @held += 1
  end

  def cancel
    raise "no reserved units" if @held.zero?
    @held -= 1
    @free += 1 unless @drop_credit # Fault injection: forget the credit.
  end

  def snapshot
    { "free" => @free, "held" => @held }
  end
end
