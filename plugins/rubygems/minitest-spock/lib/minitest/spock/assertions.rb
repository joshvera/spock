# frozen_string_literal: true

module Minitest
  module Spock
    module Assertions
      # Block-scoped Spock conformance assertion with strict coverage defaults
      # (`require_all_actions: true`, `require_all_fields: true`, `max_stutters: 0`).
      #
      # Yields a Spock::Trace::Recorder (with `.logger`, `.init`, `.step`, `.observe`)
      # and verifies conformance automatically when the block completes without
      # raising. If an assertion or error is raised inside the block, hooks are
      # still detached and the original failure is preserved without masking.
      def assert_spock(spec, model: nil, **opts)
        raise ArgumentError, "minitest-spock: assert_spock requires a block" unless block_given?

        rec_opts, check_opts = ::Spock::Trace.__split_options__(opts, model: model)
        recorder = ::Spock::Trace::Recorder.new(**rec_opts.merge(register_emitter: true))
        completed = false
        begin
          yield recorder
          completed = true
        ensure
          recorder.close!
        end

        return nil unless completed

        strict_opts = ::Spock::Trace::Runner.apply_strict_defaults(check_opts)
        report = ::Spock::Trace.check(recorder, spec, **strict_opts)
        assert report.matches?, report.summary
        report
      end

      # Lifecycle-hook Spock expectation. Returns a Spock::Trace::Recorder and
      # automatically verifies conformance in Minitest's `before_teardown` hook
      # (skipped if the test already failed or skipped).
      #
      # When passed a block, delegates directly to `assert_spock`.
      def expect_spock(spec, model: nil, **opts, &block)
        return assert_spock(spec, model: model, **opts, &block) if block_given?

        rec_opts, check_opts = ::Spock::Trace.__split_options__(opts, model: model)
        recorder = ::Spock::Trace::Recorder.new(**rec_opts.merge(register_emitter: true))
        @__spock_expectations ||= []
        @__spock_expectations << {
          recorder: recorder,
          spec: spec,
          check_opts: check_opts
        }
        recorder
      end

      # Assert that an already-recorded trace (TraceBuilder, Recorder, or NDJSON)
      # conforms to `spec`. Enforces strict coverage defaults unless `partial: true`
      # or `fields: false` is passed.
      def assert_conforms_to_spec(trace, spec, **opts)
        strict_opts = ::Spock::Trace::Runner.apply_strict_defaults(opts)
        report = ::Spock::Trace.check(trace, spec, **strict_opts)
        assert report.matches?, report.summary
        report
      end
    end
  end
end

Minitest::Test.include(Minitest::Spock::Assertions) if defined?(Minitest::Test)
