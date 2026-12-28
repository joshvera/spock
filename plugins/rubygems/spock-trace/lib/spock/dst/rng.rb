# frozen_string_literal: true

module Spock
  module Dst
    # Deterministic SplitMix64 PRNG seeded from SPOCK_SEED (zero OS entropy).
    # Produces the exact same 64-bit sequence as spock-dst-wasm and spock_trace::dst::Rng.
    class Rng
      MASK64 = 0xFFFF_FFFF_FFFF_FFFF
      GAMMA  = 0x9e37_79b9_7f4a_7c15
      MUL1   = 0xbf58_476d_1ce4_e5b9
      MUL2   = 0x94d0_49bb_1331_11eb

      def self.from_seed(seed)
        new(seed)
      end

      def self.from_env
        new(Dst.env_seed)
      end

      def initialize(seed = 0)
        @state = (seed.to_i & MASK64) ^ GAMMA
      end

      def next_u64
        @state = (@state + GAMMA) & MASK64
        z = @state
        z = ((z ^ (z >> 30)) * MUL1) & MASK64
        z = ((z ^ (z >> 27)) * MUL2) & MASK64
        (z ^ (z >> 31)) & MASK64
      end

      def next_u32
        (next_u64 >> 32) & 0xFFFF_FFFF
      end

      # Uniform Float in [0.0, 1.0) with 53 bits of precision.
      def next_float
        (next_u64 >> 11) * (1.0 / (1 << 53))
      end

      # Uniform Integer in 0...bound (returns 0 if bound <= 0).
      def int(bound)
        b = bound.to_i
        return 0 if b <= 0

        next_u64 % b
      end
      alias usize int

      # Uniform Integer in min..max (inclusive).
      def range(min, max)
        lo = min.to_i
        hi = max.to_i
        raise ArgumentError, "Spock::Dst::Rng#range: min (#{lo}) > max (#{hi})" if lo > hi

        lo + int(hi - lo + 1)
      end

      # Ruby-idiomatic rand:
      #   rng.rand          -> Float in [0.0, 1.0)
      #   rng.rand(n)       -> Integer in 0...n
      #   rng.rand(a..b)    -> Integer in a..b
      #   rng.rand(a...b)   -> Integer in a...b
      def rand(bound = nil)
        case bound
        when nil
          next_float
        when Integer
          int(bound)
        when Range
          lo = bound.begin
          hi = bound.end
          raise ArgumentError, "Spock::Dst::Rng#rand requires a bounded Range" if lo.nil? || hi.nil?

          span = bound.exclude_end? ? (hi - lo) : (hi - lo + 1)
          raise ArgumentError, "Spock::Dst::Rng#rand: empty range #{bound.inspect}" if span <= 0

          lo + int(span)
        else
          int(bound.to_i)
        end
      end

      # Returns true with probability pct / 100.
      def chance?(pct)
        p = pct.to_i
        p > 0 && (next_u64 % 100) < p
      end
      alias chance_pct? chance?

      def bool
        (next_u64 & 1) == 1
      end

      # Pick a uniform random element from an Array (or nil if empty).
      def sample(items)
        return nil if items.empty?

        items[int(items.length)]
      end
      alias choose sample

      # Deterministic Fisher-Yates in-place shuffle.
      def shuffle!(items)
        i = items.length - 1
        while i > 0
          j = int(i + 1)
          items[i], items[j] = items[j], items[i]
          i -= 1
        end
        items
      end

      def shuffle(items)
        shuffle!(items.dup)
      end

      # Deterministic binary String of n bytes (little-endian SplitMix64 words).
      def bytes(count)
        n = count.to_i
        return "".b if n <= 0

        out = String.new(capacity: n).b
        remaining = n
        while remaining > 0
          word = [next_u64].pack("Q<")
          take = remaining < 8 ? remaining : 8
          out << word.byteslice(0, take)
          remaining -= take
        end
        out
      end
    end
  end
end
