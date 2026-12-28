# frozen_string_literal: true

require "json"
require_relative "sanitizer"

module Spock
  module Trace
    # Line-delimited JSON stdio driver for `spock test` (`mode = drive`) and
    # `spock trace drive`.
    #
    # Handles the full wire protocol:
    #   -> {"op":"reset","run":0,"seed":0,"faults":{}}
    #   <- {"state":{...}}
    #   -> {"op":"step","action":"State::reserve","args":[]}
    #   <- {"state":{...}}
    #   -> {"op":"quit"}
    #
    # Example (DSL style):
    #   Spock::Trace.drive do |d|
    #     ledger = nil
    #     d.on_reset { |run:, seed:, faults:| ledger = StockLedger.new(2); ledger.snapshot }
    #     d.on("reserve") { ledger.reserve }
    #     d.on("cancel")  { ledger.cancel }
    #   end
    #
    # Example (SUT + state extractor style):
    #   Spock::Trace.drive(
    #     reset: ->(run:, seed:, faults:) { StockLedger.new(2) },
    #     state: ->(ledger) { ledger.snapshot }
    #   )
    class Driver
      def initialize(input: $stdin, output: $stdout, reset: nil, state: nil, step: nil)
        @input = input
        @output = output
        @reset_handler = reset
        @state_extractor = state
        @step_handler = step
        @action_handlers = {}
        @sut = nil
        yield self if block_given?
      end

      def on_reset(&block)
        raise ArgumentError, "spock-trace: on_reset requires a block" unless block_given?

        @reset_handler = block
        self
      end

      def state(&block)
        raise ArgumentError, "spock-trace: state requires a block" unless block_given?

        @state_extractor = block
        self
      end

      def on(action, &block)
        raise ArgumentError, "spock-trace: on(#{action.inspect}) requires a block" unless block_given?

        @action_handlers[action.to_s] = block
        self
      end

      def on_step(&block)
        raise ArgumentError, "spock-trace: on_step requires a block" unless block_given?

        @step_handler = block
        self
      end

      def run
        @output.sync = true if @output.respond_to?(:sync=)

        @input.each_line do |raw_line|
          line = raw_line.strip
          next if line.empty?

          req = begin
            JSON.parse(line)
          rescue JSON::ParserError => err
            emit_error("invalid JSON: #{err.message}")
            next
          end

          unless req.is_a?(Hash)
            emit_error("request must be a JSON object")
            next
          end

          case req["op"]
          when "reset"
            handle_reset(req)
          when "step"
            handle_step(req)
          when "quit"
            break
          else
            emit_error("unknown op: #{req['op'].inspect}")
          end
        end

        nil
      end

      def self.short_action(name)
        name.to_s.split("::").last.to_s
      end

      private

      def handle_reset(req)
        raise "no reset handler configured" if @reset_handler.nil?

        run_id = req["run"].to_i
        seed = req["seed"].to_i
        faults = req["faults"].is_a?(Hash) ? req["faults"] : {}

        result = invoke_reset(@reset_handler, run_id, seed, faults)
        @sut = result
        emit_state(extract_state(result))
      rescue StandardError => err
        emit_error(err.message)
      end

      def handle_step(req)
        raw_action = req["action"].to_s
        short = self.class.short_action(raw_action)
        args = req["args"].is_a?(Array) ? req["args"] : []

        handler = @action_handlers[raw_action] || @action_handlers[short]
        result = if handler
                   invoke_action(handler, args)
                 elsif @step_handler
                   invoke_step_fallback(@step_handler, raw_action, short, args)
                 elsif @state_extractor && !@sut.nil? && @sut.respond_to?(short)
                   @sut.public_send(short, *args)
                   @sut
                 else
                   raise "unknown action: #{raw_action.inspect}"
                 end

        emit_state(extract_state(result))
      rescue StandardError => err
        emit_error(err.message)
      end

      def invoke_reset(handler, run_id, seed, faults)
        params = handler.parameters
        if params.empty?
          handler.call
        elsif params.any? { |type, _| type == :keyreq || type == :key || type == :keyrest }
          kwargs = { run: run_id, seed: seed, faults: faults }
          if params.any? { |type, _| type == :keyrest }
            handler.call(**kwargs)
          else
            accepted = params.select { |type, _| type == :keyreq || type == :key }.map { |_, name| name }
            filtered = kwargs.select { |k, _| accepted.include?(k) }
            handler.call(**filtered)
          end
        elsif handler.arity == 1 || handler.arity == -1
          handler.call({ run: run_id, seed: seed, faults: faults })
        else
          handler.call(run_id, seed, faults)
        end
      end

      def invoke_action(handler, args)
        params = handler.parameters
        if params.empty?
          handler.call
        elsif @state_extractor && !@sut.nil? && params.first[0] == :req && params.length == args.length + 1
          handler.call(@sut, *args)
        else
          handler.call(*args)
        end
      end

      def invoke_step_fallback(handler, raw_action, short, args)
        arity = handler.arity
        if arity == 2
          handler.call(short, args)
        elsif arity == 3
          if @state_extractor && !@sut.nil?
            handler.call(@sut, short, args)
          else
            handler.call(short, args, raw_action)
          end
        else
          handler.call(short, args)
        end
      end

      def extract_state(result)
        raw = if @state_extractor
                @state_extractor.call(@sut)
              else
                result
              end
        Sanitizer.strict_hash(raw, "driver.state")
      end

      def emit_state(state)
        @output.puts(JSON.generate({ "state" => state }))
      end

      def emit_error(message)
        @output.puts(JSON.generate({ "error" => message.to_s }))
      end
    end
  end
end
