# frozen_string_literal: true

require "minitest/test"
require "spock/trace"
require "spock/dst"
require_relative "spock/version"
require_relative "spock/assertions"
require_relative "spock/lifecycle"

module Minitest
  module Spock
    Trace = ::Spock::Trace::TraceBuilder
    TraceBuilder = ::Spock::Trace::TraceBuilder
    Recorder = ::Spock::Trace::Recorder
    Driver = ::Spock::Trace::Driver
    Logger = ::Spock::Trace::Logger
    NotificationsBridge = ::Spock::Trace::NotificationsBridge
    CoverageTracker = ::Spock::Trace::CoverageTracker
    CoverageResult = ::Spock::Trace::CoverageResult
    CoverageSummary = ::Spock::Trace::CoverageSummary
    Report = ::Spock::Trace::Report
    Runner = ::Spock::Trace::Runner
    ProtocolError = ::Spock::Trace::ProtocolError
    ConformanceError = ::Spock::Trace::ConformanceError
    EXIT_FOR_KIND = ::Spock::Trace::EXIT_FOR_KIND
    Dst = ::Spock::Dst

    module_function

    def new(initial_state = nil)
      ::Spock::Trace.new(initial_state)
    end

    def record(**opts)
      ::Spock::Trace.record(**opts)
    end

    def check(trace, spec, **opts)
      ::Spock::Trace.check(trace, spec, **opts)
    end

    def assert_conforms(trace, spec, **opts)
      ::Spock::Trace.assert_conforms(trace, spec, **opts)
    end

    def expect(spec, model: nil, **opts, &block)
      ::Spock::Trace.expect(spec, model: model, **opts, &block)
    end

    def find_binary(spock_bin: nil)
      ::Spock::Trace.find_binary(spock_bin: spock_bin)
    end

    def drive(**opts, &block)
      ::Spock::Trace.drive(**opts, &block)
    end

    def emit_init(state = nil, **state_kwargs)
      ::Spock::Trace.emit_init(state, **state_kwargs)
    end

    def emit_step(action, state = nil, args: nil, **state_kwargs)
      ::Spock::Trace.emit_step(action, state, args: args, **state_kwargs)
    end

    def emit_observe(state = nil, **state_kwargs)
      ::Spock::Trace.emit_observe(state, **state_kwargs)
    end
  end
end
