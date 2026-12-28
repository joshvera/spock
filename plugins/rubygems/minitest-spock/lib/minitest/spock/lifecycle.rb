# frozen_string_literal: true

module Minitest
  module Spock
    module Lifecycle
      def before_teardown
        pending = @__spock_expectations
        @__spock_expectations = nil

        if pending && !pending.empty?
          begin
            pending.each { |entry| entry[:recorder].close! }
            if passed?
              pending.each do |entry|
                strict_opts = ::Spock::Trace::Runner.apply_strict_defaults(entry[:check_opts])
                report = ::Spock::Trace.check(entry[:recorder], entry[:spec], **strict_opts)
                assert report.matches?, report.summary
              end
            end
          ensure
            pending.each { |entry| entry[:recorder].close! }
          end
        end

        super
      end
    end
  end
end

Minitest::Test.include(Minitest::Spock::Lifecycle) if defined?(Minitest::Test)
