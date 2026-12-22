# frozen_string_literal: true

require_relative "sanitizer"

module Spock
  module Trace
    # Subscribes a Recorder to ActiveSupport::Notifications (or any compatible
    # pub/sub bus implementing #subscribe and #unsubscribe) and guarantees clean
    # unsubscription on detach!.
    class NotificationsBridge
      DEFAULT_PATTERN = /\Aspock\./.freeze

      def initialize(recorder, pattern:, bus: nil, mapper: nil, owner_thread: nil)
        @recorder = recorder
        @bus = resolve_bus(bus)
        @mapper = mapper
        @owner_thread = owner_thread
        @mutex = Mutex.new
        @subscribers = []
        @detached = false

        patterns = normalize_patterns(pattern)
        patterns.each do |pat|
          sub = @bus.subscribe(pat) do |*args|
            handle_event(*args)
          end
          @subscribers << sub
        end
      end

      def detach!
        subs = nil
        @mutex.synchronize do
          return if @detached

          @detached = true
          subs = @subscribers.dup
          @subscribers.clear
        end

        subs.each do |sub|
          @bus.unsubscribe(sub)
        rescue StandardError
          nil
        end
      end

      private

      def resolve_bus(bus)
        return bus unless bus.nil?
        return ::ActiveSupport::Notifications if defined?(::ActiveSupport::Notifications)

        raise ArgumentError,
              "spock-trace: notifications: requires ActiveSupport::Notifications to be loaded or a custom notifications_bus:"
      end

      def normalize_patterns(pattern)
        return [DEFAULT_PATTERN] if pattern == true
        return pattern if pattern.is_a?(Array)

        [pattern]
      end

      def handle_event(*args)
        return if @recorder.closed?
        return if @owner_thread && Thread.current != @owner_thread

        # Support both ActiveSupport::Notifications 5-arg callbacks
        # (name, started, finished, unique_id, payload) and lightweight 2-arg
        # buses (name, payload) or 1-arg event objects.
        if args.length >= 5
          name, started, finished, unique_id, payload = args[0], args[1], args[2], args[3], args[4]
        elsif args.length == 2
          name, payload = args[0], args[1]
          started = finished = unique_id = nil
        elsif args.length == 1 && args[0].respond_to?(:name) && args[0].respond_to?(:payload)
          ev = args[0]
          name = ev.name
          payload = ev.payload
          started = ev.respond_to?(:time) ? ev.time : nil
          finished = ev.respond_to?(:end) ? ev.end : nil
          unique_id = ev.respond_to?(:transaction_id) ? ev.transaction_id : nil
        else
          name = args[0].to_s
          payload = args.last.is_a?(Hash) ? args.last : {}
          started = finished = unique_id = nil
        end

        if @mapper
          mapped = invoke_mapper(name, started, finished, unique_id, payload)
          @recorder.record_mapped(mapped)
          return
        end

        dispatch_default(name.to_s, payload)
      end

      def invoke_mapper(name, started, finished, unique_id, payload)
        arity = @mapper.arity
        if arity == 2
          @mapper.call(name, payload)
        elsif arity == 1
          @mapper.call({ name: name, payload: payload })
        else
          @mapper.call(name, started, finished, unique_id, payload)
        end
      end

      def dispatch_default(name, payload)
        raw = Sanitizer.sanitize_state(payload)

        case name
        when "spock.init"
          state = raw["state"].is_a?(Hash) && raw.size == 1 ? raw["state"] : raw
          @recorder.init(state)
        when "spock.observe"
          state = raw["state"].is_a?(Hash) && raw.size == 1 ? raw["state"] : raw
          @recorder.observe(state)
        when "spock.step"
          action = raw.delete("action")
          args = raw.delete("args")
          state = raw["state"].is_a?(Hash) && raw.size == 1 ? raw["state"] : raw
          return if action.nil? || action.to_s.empty?

          @recorder.step(action.to_s, state, args: args)
        else
          # Rails convention: "<event>.<namespace>" (e.g. "claim.solid_queue")
          action = name.split(".").first.to_s
          return if action.empty?

          case action
          when "init"
            @recorder.init(raw)
          when "start"
            if @recorder.empty?
              @recorder.init(raw)
            else
              @recorder.step(action, raw)
            end
          when "observe"
            @recorder.observe(raw)
          else
            @recorder.step(action, raw)
          end
        end
      end
    end
  end
end
