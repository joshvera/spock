# frozen_string_literal: true

require "set"

module Spock
  module Trace
    CoverageSummary = Struct.new(
      :actions, :leaf_actions, :missing_actions,
      :observed_fields, :spec_fields, :missing_fields, :stutters,
      keyword_init: true
    )

    CoverageResult = Struct.new(
      :ok, :missing_actions, :missing_fields, :stutters, :message,
      keyword_init: true
    ) do
      def ok?
        ok
      end
    end

    # Thread-safe suite-wide coverage accumulator across multiple spock trace runs.
    class CoverageTracker
      def initialize
        @mutex = Mutex.new
        reset!
      end

      def traces
        @mutex.synchronize { @traces }
      end

      def lines
        @mutex.synchronize { @lines }
      end

      def stutters
        @mutex.synchronize { @stutters }
      end

      def actions
        @mutex.synchronize { @actions.dup }
      end

      def leaf_actions
        @mutex.synchronize { @leaf_actions.dup }
      end

      def fields
        @mutex.synchronize { @fields.dup }
      end

      def spec_fields
        @mutex.synchronize { @spec_fields.dup }
      end

      def record(report)
        return if report.nil?

        @mutex.synchronize do
          @traces += 1
          @lines += report.states
          cov = report.coverage
          return if cov.nil?

          @stutters += cov.stutters
          @actions.merge(cov.actions)
          @leaf_actions.merge(cov.leaf_actions)
          @fields.merge(cov.observed_fields)
          @spec_fields.merge(cov.spec_fields)
        end
      end

      def check(
        require_all_actions: false,
        require_actions: [],
        require_all_fields: false,
        require_fields: [],
        max_stutters: nil
      )
        @mutex.synchronize do
          missing_actions = Set.new
          missing_actions.merge(@leaf_actions - @actions) if require_all_actions
          Array(require_actions).each do |wanted|
            missing_actions.add(wanted.to_s) unless action_matched?(wanted.to_s)
          end

          missing_fields = Set.new
          missing_fields.merge(@spec_fields - @fields) if require_all_fields
          Array(require_fields).each do |wanted|
            missing_fields.add(wanted.to_s) unless field_matched?(wanted.to_s)
          end

          sorted_actions = missing_actions.to_a.sort
          sorted_fields = missing_fields.to_a.sort
          problems = []
          if @traces == 0 && (require_all_actions || require_all_fields)
            problems << "no traces recorded"
          end
          problems << "missing actions: #{sorted_actions.join(', ')}" unless sorted_actions.empty?
          problems << "missing fields: #{sorted_fields.join(', ')}" unless sorted_fields.empty?
          if !max_stutters.nil? && @stutters > max_stutters
            problems << "stutters #{@stutters} exceeded max_stutters #{max_stutters}"
          end

          if problems.empty?
            CoverageResult.new(
              ok: true,
              missing_actions: [],
              missing_fields: [],
              stutters: @stutters,
              message: "spock coverage ok (#{@actions.size}/#{@leaf_actions.size} actions, #{@fields.size}/#{@spec_fields.size} fields, #{@stutters} stutters)"
            )
          else
            CoverageResult.new(
              ok: false,
              missing_actions: sorted_actions,
              missing_fields: sorted_fields,
              stutters: @stutters,
              message: "spock coverage failed: #{problems.join('; ')}"
            )
          end
        end
      end

      def assert_coverage!(**kwargs)
        result = check(**kwargs)
        raise ConformanceError.new(nil, result.message) unless result.ok?

        result
      end

      def reset!
        @mutex.synchronize do
          @traces = 0
          @lines = 0
          @stutters = 0
          @actions = Set.new
          @leaf_actions = Set.new
          @fields = Set.new
          @spec_fields = Set.new
        end
      end

      private

      def action_matched?(wanted)
        return true if @actions.include?(wanted)

        suffix = "::#{wanted}"
        @actions.any? { |name| name.end_with?(suffix) }
      end

      def field_matched?(wanted)
        return true if @fields.include?(wanted)

        prefix = "#{wanted}."
        leaves = @spec_fields.select { |f| f.start_with?(prefix) }
        !leaves.empty? && leaves.all? { |leaf| @fields.include?(leaf) }
      end
    end
  end
end
