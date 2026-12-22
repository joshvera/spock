# frozen_string_literal: true

require_relative "trace/version"
require_relative "trace/sanitizer"
require_relative "trace/trace"
require_relative "trace/coverage"
require_relative "trace/report"
require_relative "trace/runner"
require_relative "trace/logger"
require_relative "trace/notifications"
require_relative "trace/recorder"
require_relative "trace/driver"

module Spock
  module Trace
    @collector_mutex = Mutex.new
    @collectors = []

    class << self
      # Create a low-level snapshot-on-record TraceBuilder.
      def new(initial_state = nil)
        TraceBuilder.new(initial_state)
      end

      # Create a high-level Recorder (with .logger, notifications:, init:, fields:).
      def record(**opts)
        Recorder.new(**opts)
      end

      # Low-level trace check against a .spock file (does not force strict defaults).
      def check(trace, spec, **opts)
        Runner.check(trace, spec, **opts)
      end

      # Assert conformance with strict coverage defaults
      # (`require_all_actions: true`, `require_all_fields: true`, `max_stutters: 0`).
      # Pass `partial: true` or `fields: false` to relax defaults.
      def assert_conforms(trace, spec, **opts)
        Runner.assert_conforms(trace, spec, **opts)
      end

      # Block-scoped runner usable in any Ruby test framework or script.
      # Yields a Recorder, detaches all hooks in `ensure`, and verifies conformance
      # (with strict defaults) if the block completes without raising.
      def expect(spec, model: nil, **opts)
        raise ArgumentError, "spock-trace: expect requires a block" unless block_given?

        rec_opts, check_opts = split_options(opts, model: model)
        recorder = Recorder.new(**rec_opts.merge(register_emitter: true))
        completed = false
        begin
          yield recorder
          completed = true
        ensure
          recorder.close!
        end

        assert_conforms(recorder, spec, **check_opts) if completed
      end

      def find_binary(spock_bin: nil)
        Runner.find_binary(spock_bin: spock_bin)
      end

      # Run a `mode = drive` JSON stdio driver loop for `spock test` / `spock trace drive`.
      def drive(**opts, &block)
        Driver.new(**opts, &block).run
      end

      # Zero-overhead production/scoped emission helpers.
      # Forwards to any active Spock::Trace collector; if no collector is active
      # and ActiveSupport::Notifications is defined, instruments a `spock.*` event.
      def emit_init(state = nil, **state_kwargs)
        state = state_kwargs if state.nil? && !state_kwargs.empty?
        dispatch_emit(:init, nil, state, nil)
      end

      def emit_step(action, state = nil, args: nil, **state_kwargs)
        if state.nil? && !state_kwargs.empty?
          state = state_kwargs
        elsif state.is_a?(Hash) && !state_kwargs.empty?
          state = state.merge(state_kwargs)
        end
        dispatch_emit(:step, action, state, args)
      end

      def emit_observe(state = nil, **state_kwargs)
        state = state_kwargs if state.nil? && !state_kwargs.empty?
        dispatch_emit(:observe, nil, state, nil)
      end

      # Internal collector registry used by expect / minitest-spock.
      def __register_collector__(recorder, owner_thread: nil)
        @collector_mutex.synchronize do
          @collectors << { recorder: recorder, owner_thread: owner_thread }
        end
      end

      def __unregister_collector__(recorder)
        @collector_mutex.synchronize do
          @collectors.reject! { |entry| entry[:recorder].equal?(recorder) }
        end
      end

      def __split_options__(opts, model: nil)
        split_options(opts, model: model)
      end

      private

      RECORDER_OPTION_KEYS = %i[
        init
        fields
        logger_level
        logger_mapper
        mapper
        notifications
        notifications_bus
        scope
      ].freeze

      def split_options(opts, model: nil)
        rec_opts = {}
        check_opts = {}
        opts.each do |k, v|
          if RECORDER_OPTION_KEYS.include?(k)
            rec_opts[k] = v
            check_opts[k] = v if k == :fields
          else
            check_opts[k] = v
          end
        end
        check_opts[:model] = model unless model.nil?
        [rec_opts, check_opts]
      end

      def dispatch_emit(kind, action, state, args)
        targets = @collector_mutex.synchronize do
          if @collectors.empty?
            []
          else
            current = Thread.current
            @collectors.select do |entry|
              owner = entry[:owner_thread]
              owner.nil? || owner == current
            end.map { |entry| entry[:recorder] }
          end
        end

        accepted = false
        targets.each do |rec|
          accepted = true if rec.__record_if_open__(kind, action: action, state: state, args: args)
        end

        if !accepted && defined?(::ActiveSupport::Notifications)
          payload = Sanitizer.sanitize_state(state)
          if kind == :step
            payload = payload.merge("action" => action.to_s)
            payload["args"] = Sanitizer.sanitize_args(args) unless args.nil?
          end
          ::ActiveSupport::Notifications.instrument("spock.#{kind}", payload)
        end
        nil
      end
    end
  end
end
