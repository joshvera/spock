# frozen_string_literal: true

require "json"

module Spock
  module Dst
    # JSONL trace emitter for `spock test` (`mode = dst`).
    #
    # Writes one JSON object per line:
    #   init: {"state":{...}}
    #   step: {"action":"Model::act","args":[...],"state":{...}}
    class Emitter
      def self.stdout(autoflush: false)
        new($stdout, autoflush: autoflush)
      end

      def initialize(io = $stdout, autoflush: false)
        @io = io
        @autoflush = autoflush
      end

      # Emit the initial state line ({"state": ...}).
      def init(state = nil, **state_kwargs)
        payload = normalize_state(state, state_kwargs)
        write_line("state" => payload)
        self
      end

      # Emit a transition line ({"action": ..., "args": [...], "state": ...}).
      #
      # Supported call forms:
      #   emitter.step("State::act", [arg1, arg2], { x: 1 })
      #   emitter.step("State::act", [arg1, arg2], x: 1)
      #   emitter.step("State::act", { x: 1 })          # zero-arg shorthand
      #   emitter.step("State::act", x: 1)              # zero-arg kwargs shorthand
      def step(action, args_or_state = nil, state = nil, **state_kwargs)
        act = action.to_s
        raise ArgumentError, "Spock::Dst::Emitter#step: action must be non-empty" if act.empty?

        if args_or_state.is_a?(Array)
          step_args = args_or_state
          step_state = normalize_state(state, state_kwargs)
        elsif args_or_state.is_a?(Hash) && state.nil?
          step_args = []
          step_state = normalize_state(args_or_state, state_kwargs)
        elsif args_or_state.nil?
          step_args = []
          step_state = normalize_state(state, state_kwargs)
        else
          raise TypeError, "Spock::Dst::Emitter#step: expected Array args or Hash state, got #{args_or_state.class}"
        end

        write_line("action" => act, "args" => step_args, "state" => step_state)
        self
      end

      # Emit a zero-argument transition ({"action": ..., "args": [], "state": ...}).
      def step0(action, state = nil, **state_kwargs)
        step(action, [], state, **state_kwargs)
      end

      # Emit a state-only observation line ({"state": ...}).
      def observe(state = nil, **state_kwargs)
        payload = normalize_state(state, state_kwargs)
        write_line("state" => payload)
        self
      end

      def flush
        @io.flush if @io.respond_to?(:flush)
        self
      end

      private

      def normalize_state(state, kwargs)
        if state.nil?
          stringify_keys(kwargs)
        elsif state.is_a?(Hash)
          merged = kwargs.empty? ? state : state.merge(kwargs)
          stringify_keys(merged)
        elsif state.respond_to?(:to_h)
          merged = kwargs.empty? ? state.to_h : state.to_h.merge(kwargs)
          stringify_keys(merged)
        else
          raise TypeError, "Spock::Dst::Emitter: state must be a Hash (or respond to #to_h), got #{state.class}"
        end
      end

      def stringify_keys(hash)
        out = {}
        hash.each { |k, v| out[k.to_s] = v }
        out
      end

      def write_line(obj)
        @io.write(JSON.generate(obj) + "\n")
        @io.flush if @autoflush && @io.respond_to?(:flush)
      end
    end
  end
end
