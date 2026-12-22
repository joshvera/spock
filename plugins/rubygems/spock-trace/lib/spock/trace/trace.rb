# frozen_string_literal: true

require "json"
require_relative "sanitizer"

module Spock
  module Trace
    # Thread-safe, snapshot-on-record NDJSON trace builder.
    class TraceBuilder
      def initialize(initial_state = nil)
        @mutex = Mutex.new
        @records = []
        init(initial_state) unless initial_state.nil?
      end

      def init(state = nil, **state_kwargs)
        state = state_kwargs if state.nil? && !state_kwargs.empty?
        snapshot = Sanitizer.strict_hash(state, "init.state")
        @mutex.synchronize do
          unless @records.empty?
            raise ArgumentError, "spock-trace: init must be called before any step or observe"
          end

          @records << { "state" => snapshot }
        end
        self
      end

      def step(action, state = nil, args: nil, **state_kwargs)
        if state.nil? && !state_kwargs.empty?
          state = state_kwargs
        elsif state.is_a?(Hash) && !state_kwargs.empty?
          state = state.merge(state_kwargs)
        end
        act = normalize_action(action)
        snapshot = Sanitizer.strict_hash(state, "step(#{act}).state")
        record = { "action" => act, "state" => snapshot }
        record["args"] = Sanitizer.strict_array(args, "step(#{act}).args") unless args.nil?
        @mutex.synchronize do
          @records << record
        end
        self
      end

      def observe(state = nil, **state_kwargs)
        state = state_kwargs if state.nil? && !state_kwargs.empty?
        snapshot = Sanitizer.strict_hash(state, "observe.state")
        @mutex.synchronize do
          @records << { "state" => snapshot }
        end
        self
      end

      # Internal helper used by Recorder / hooks that already sanitized state.
      def append_sanitized(kind, action: nil, state: {}, args: nil)
        @mutex.synchronize do
          case kind
          when :init
            if @records.empty?
              @records << { "state" => state }
            else
              @records << { "action" => "init", "state" => state }
            end
          when :observe
            @records << { "state" => state }
          when :step
            act = normalize_action(action)
            rec = { "action" => act, "state" => state }
            rec["args"] = args unless args.nil?
            @records << rec
          else
            raise ArgumentError, "spock-trace: unknown event kind #{kind.inspect}"
          end
        end
        self
      end

      def length
        @mutex.synchronize { @records.length }
      end
      alias size length

      def empty?
        @mutex.synchronize { @records.empty? }
      end

      def lines
        @mutex.synchronize { JSON.parse(JSON.generate(@records)) }
      end

      def to_ndjson
        @mutex.synchronize do
          return "" if @records.empty?

          @records.map { |rec| JSON.generate(rec) }.join("\n") + "\n"
        end
      end

      private

      def normalize_action(action)
        act = action.is_a?(Symbol) ? action.to_s : action
        if !act.is_a?(String) || act.empty?
          raise ArgumentError, "spock-trace: action must be a non-empty String or Symbol"
        end

        act
      end
    end
  end
end
