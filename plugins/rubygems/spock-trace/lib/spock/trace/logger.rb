# frozen_string_literal: true

require "logger"

module Spock
  module Trace
    # Stdlib ::Logger subclass that feeds structured or prose log entries
    # directly into a Spock::Trace::Recorder with zero Spock dependency in
    # production code.
    #
    # Supports:
    # - Standard Logger calls:
    #     logger.info("reserve") { { free: 1, held: 1 } }
    #     logger.info({ action: "reserve", free: 1, held: 1 })
    #     logger.info { "start" } # with logger_mapper:
    # - Structured two-argument calls:
    #     logger.info("reserve", free: 1, held: 1)
    #     logger.info("reserve", { free: 1, held: 1 })
    # - Sidekiq / Rails extensions:
    #     logger.with_level(:warn) { ... }
    #     logger.silence { ... }
    class Logger < ::Logger
      SEVERITY_NAMES = {
        ::Logger::DEBUG => "DEBUG",
        ::Logger::INFO => "INFO",
        ::Logger::WARN => "WARN",
        ::Logger::ERROR => "ERROR",
        ::Logger::FATAL => "FATAL",
        ::Logger::UNKNOWN => "ANY"
      }.freeze

      def initialize(recorder, level: ::Logger::DEBUG, mapper: nil)
        super(nil)
        @recorder = recorder
        @mapper = mapper
        @thread_level_key = :"__spock_trace_logger_level_#{object_id}"
        self.level = level
      end

      def level
        Thread.current[@thread_level_key] || super
      end

      def debug(progname_or_msg = nil, payload = nil, **kwargs, &block)
        log_entry(::Logger::DEBUG, progname_or_msg, payload, kwargs, &block)
      end

      def info(progname_or_msg = nil, payload = nil, **kwargs, &block)
        log_entry(::Logger::INFO, progname_or_msg, payload, kwargs, &block)
      end

      def warn(progname_or_msg = nil, payload = nil, **kwargs, &block)
        log_entry(::Logger::WARN, progname_or_msg, payload, kwargs, &block)
      end

      def error(progname_or_msg = nil, payload = nil, **kwargs, &block)
        log_entry(::Logger::ERROR, progname_or_msg, payload, kwargs, &block)
      end

      def fatal(progname_or_msg = nil, payload = nil, **kwargs, &block)
        log_entry(::Logger::FATAL, progname_or_msg, payload, kwargs, &block)
      end

      def unknown(progname_or_msg = nil, payload = nil, **kwargs, &block)
        log_entry(::Logger::UNKNOWN, progname_or_msg, payload, kwargs, &block)
      end

      def add(severity, message = nil, progname = nil, &block)
        severity ||= ::Logger::UNKNOWN
        return true if severity < level
        return true if @recorder.closed?

        if message.nil?
          if block_given?
            message = block.call
          else
            message = progname
            progname = @progname
          end
        end

        dispatch(severity, message, progname)
        true
      end
      alias log add

      # Compatible with Sidekiq::Logger#with_level (thread-safe & re-entrant)
      def with_level(temp_level)
        prev = Thread.current[@thread_level_key]
        Thread.current[@thread_level_key] = normalize_level(temp_level)
        yield
      ensure
        Thread.current[@thread_level_key] = prev
      end

      # Compatible with ActiveSupport::LoggerSilence#silence
      def silence(temp_level = ::Logger::ERROR, &block)
        with_level(temp_level, &block)
      end

      private

      def log_entry(severity, progname_or_msg, payload, kwargs, &block)
        return true if severity < level
        return true if @recorder.closed?

        effective_payload = payload
        if effective_payload.nil? && !kwargs.empty?
          if progname_or_msg.nil?
            progname_or_msg = kwargs
          else
            effective_payload = kwargs
          end
        elsif effective_payload.is_a?(Hash) && !kwargs.empty?
          effective_payload = effective_payload.merge(kwargs)
        end

        if !effective_payload.nil?
          dispatch(severity, effective_payload, progname_or_msg)
          true
        else
          add(severity, nil, progname_or_msg, &block)
        end
      end

      def dispatch(severity, message, progname)
        if @mapper
          mapped = invoke_mapper(severity, message, progname)
          @recorder.record_mapped(mapped)
          return
        end

        hash_msg = Sanitizer.hash_like(message)
        if hash_msg
          dispatch_hash(hash_msg, progname)
        elsif message.is_a?(String) || message.is_a?(Symbol)
          dispatch_action_name(message.to_s, {})
        end
      end

      def dispatch_hash(hash, progname)
        sanitized = Sanitizer.sanitize_state(hash)
        explicit_action = sanitized.delete("action")
        explicit_args = sanitized.delete("args")
        explicit_state = sanitized["state"].is_a?(Hash) && sanitized.size == 1 ? sanitized["state"] : sanitized

        action = if explicit_action && !explicit_action.to_s.empty?
                   explicit_action.to_s
                 elsif progname && !progname.to_s.empty?
                   progname.to_s
                 end

        if action.nil?
          if @recorder.empty?
            @recorder.init(explicit_state)
          else
            @recorder.observe(explicit_state)
          end
        else
          dispatch_action_name(action, explicit_state, args: explicit_args)
        end
      end

      def dispatch_action_name(action, state, args: nil)
        case action
        when "init"
          @recorder.init(state)
        when "start"
          if @recorder.empty?
            @recorder.init(state)
          else
            @recorder.step(action, state, args: args)
          end
        when "observe", ""
          @recorder.observe(state)
        else
          @recorder.step(action, state, args: args)
        end
      end

      def invoke_mapper(severity, message, progname)
        sev_name = SEVERITY_NAMES[severity] || severity.to_s
        arity = @mapper.arity
        if arity == 1
          @mapper.call(message)
        elsif arity == 2
          @mapper.call(sev_name, message)
        else
          @mapper.call(sev_name, message, progname)
        end
      end

      def normalize_level(val)
        return val if val.is_a?(Integer)

        case val.to_s.downcase
        when "debug" then ::Logger::DEBUG
        when "info" then ::Logger::INFO
        when "warn", "warning" then ::Logger::WARN
        when "error" then ::Logger::ERROR
        when "fatal" then ::Logger::FATAL
        else ::Logger::UNKNOWN
        end
      end
    end
  end
end
