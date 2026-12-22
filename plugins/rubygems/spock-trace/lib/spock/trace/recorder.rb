# frozen_string_literal: true

require_relative "logger"
require_relative "notifications"
require_relative "sanitizer"
require_relative "trace"

module Spock
  module Trace
    # Thread-safe recorder bridging explicit state hooks, stdlib ::Logger,
    # ActiveSupport::Notifications, and Spock::Trace.emit_* into a TraceBuilder.
    class Recorder
      attr_reader :trace

      def initialize(
        init: nil,
        fields: true,
        logger_level: ::Logger::DEBUG,
        logger_mapper: nil,
        mapper: nil,
        notifications: nil,
        notifications_bus: nil,
        scope: :all,
        register_emitter: false
      )
        @trace = TraceBuilder.new
        @actions_only = (fields == false)
        @logger_level = logger_level
        @logger_mapper = logger_mapper || mapper
        @notifications_mapper = mapper
        @owner_thread = scope == :thread ? Thread.current : nil
        @mutex = Mutex.new
        @closed = false
        @logger = nil
        @bridges = []
        @emitter_registered = false

        unless init.nil?
          init(init)
        end

        if notifications
          attach_notifications!(notifications, bus: notifications_bus, mapper: @notifications_mapper)
        end

        if register_emitter
          Spock::Trace.__register_collector__(self, owner_thread: @owner_thread)
          @emitter_registered = true
        end
      end

      def init(state = nil, **state_kwargs)
        __record_if_open__(:init, state: state, state_kwargs: state_kwargs)
        self
      end

      def step(action, state = nil, args: nil, **state_kwargs)
        __record_if_open__(:step, action: action, state: state, args: args, state_kwargs: state_kwargs)
        self
      end

      def observe(state = nil, **state_kwargs)
        __record_if_open__(:observe, state: state, state_kwargs: state_kwargs)
        self
      end

      # Atomically records an event if this recorder is still open, returning
      # true if accepted and false if close! has already cut off recording.
      # Synchronizes with close! via @mutex so no event can be dropped silently
      # or appended after close! returns.
      def __record_if_open__(kind, action: nil, state: nil, args: nil, state_kwargs: {})
        case kind
        when :init, :observe
          state = state_kwargs if state.nil? && !state_kwargs.empty?
          payload = @actions_only || state.nil? ? {} : Sanitizer.sanitize_state(state)
          @mutex.synchronize do
            return false if @closed

            @trace.append_sanitized(kind, state: payload)
            true
          end
        when :step
          if state.nil? && !state_kwargs.empty?
            state = state_kwargs
          elsif state.is_a?(Hash) && !state_kwargs.empty?
            state = state.merge(state_kwargs)
          end
          payload = @actions_only || state.nil? ? {} : Sanitizer.sanitize_state(state)
          clean_args = args.nil? ? nil : Sanitizer.sanitize_args(args)
          @mutex.synchronize do
            return false if @closed

            @trace.append_sanitized(:step, action: action, state: payload, args: clean_args)
            true
          end
        else
          raise ArgumentError, "spock-trace: unknown event kind #{kind.inspect}"
        end
      end

      # Dispatches the return value of a logger_mapper or notifications mapper:
      # - nil / false / :ignore -> ignored
      # - [:init, state] -> init(state)
      # - [:observe, state] -> observe(state)
      # - [:step, action, state] -> step(action, state)
      # - [:step, action, args, state] -> step(action, state, args: args)
      # - { kind: :step, action: ..., state: ..., args: ... } -> dispatched
      def record_mapped(mapped)
        return self if mapped.nil? || mapped == false || mapped == :ignore || closed?

        if mapped.is_a?(Array)
          kind = mapped[0]
          case kind
          when :init, "init"
            init(mapped[1] || {})
          when :observe, "observe"
            observe(mapped[1] || {})
          when :step, "step"
            if mapped.length >= 4 && mapped[2].is_a?(Array)
              step(mapped[1], mapped[3], args: mapped[2])
            else
              step(mapped[1], mapped[2])
            end
          end
        elsif mapped.is_a?(Hash)
          kind = mapped[:kind] || mapped["kind"]
          state = mapped.key?(:state) ? mapped[:state] : mapped["state"]
          action = mapped[:action] || mapped["action"]
          args = mapped.key?(:args) ? mapped[:args] : mapped["args"]
          case kind
          when :init, "init"
            init(state || {})
          when :observe, "observe"
            observe(state || {})
          when :step, "step"
            step(action, state, args: args)
          end
        end

        self
      end

      # Returns a stdlib ::Logger subclass backed by this Recorder.
      # 100% safe for parallel tests when injected into the system under test.
      def logger
        @mutex.synchronize do
          @logger ||= Logger.new(self, level: @logger_level, mapper: @logger_mapper)
        end
      end

      # Attaches an ActiveSupport::Notifications (or compatible bus) bridge
      # that is automatically detached when close! is called.
      def attach_notifications!(pattern = true, bus: nil, mapper: @notifications_mapper)
        bridge = NotificationsBridge.new(
          self,
          pattern: pattern,
          bus: bus,
          mapper: mapper,
          owner_thread: @owner_thread
        )
        @mutex.synchronize { @bridges << bridge }
        bridge
      end

      def close!
        bridges = nil
        was_emitter = false
        @mutex.synchronize do
          return self if @closed

          @closed = true
          bridges = @bridges.dup
          @bridges.clear
          was_emitter = @emitter_registered
          @emitter_registered = false
        end

        Spock::Trace.__unregister_collector__(self) if was_emitter
        bridges.each(&:detach!)
        self
      end

      def closed?
        @mutex.synchronize { @closed }
      end

      def length
        @trace.length
      end
      alias size length

      def empty?
        @trace.empty?
      end

      def lines
        @trace.lines
      end

      def to_ndjson
        @trace.to_ndjson
      end
    end
  end
end
