# frozen_string_literal: true

require "json"

module Spock
  module Trace
    EXIT_FOR_KIND = {
      "matches" => 0,
      "invariant" => 12,
      "step_property" => 13,
      "diverges" => 14,
      "coverage" => 16,
      "error" => 150
    }.freeze

    class ProtocolError < StandardError
      attr_reader :exit_code, :stderr

      def initialize(message, exit_code: nil, stderr: "")
        super(message)
        @exit_code = exit_code
        @stderr = stderr
      end
    end

    class ConformanceError < StandardError
      attr_reader :report

      def initialize(report, message = nil)
        @report = report
        super(message || report.summary)
      end
    end

    Report = Struct.new(
      :version, :spec, :model, :trace, :outcome,
      :states, :matched, :most, :generated, :seconds,
      :behavior, :coverage, :exit_code,
      keyword_init: true
    ) do
      def kind
        outcome["kind"]
      end

      def matches?
        kind == "matches" && exit_code == 0
      end

      def line
        outcome["line"]
      end

      def property_name
        outcome["name"]
      end

      def summary
        label = model && !model.empty? ? "#{spec} (model #{model})" : spec
        fail_line = line.to_i

        case kind
        when "matches"
          "trace conforms to #{label} (#{matched}/#{states} states)"
        when "diverges"
          out = +"trace diverges from #{label} at line #{fail_line} (#{matched}/#{states} states matched)"
          append_misses(out, Array(outcome["misses"]))
          append_behavior(out, Array(behavior), fail_line, "diverges here")
          out
        when "invariant"
          out = +"trace violates invariant #{property_name} in #{label} at line #{fail_line} (#{matched}/#{states} states)"
          append_behavior(out, Array(behavior), fail_line, "invariant violated")
          out
        when "step_property"
          out = +"trace violates step property #{property_name} in #{label} at line #{fail_line} (#{matched}/#{states} states)"
          append_behavior(out, Array(behavior), fail_line, "step property violated")
          out
        when "coverage"
          out = +"trace failed coverage gates for #{label} (#{matched}/#{states} states matched)\n\n  coverage errors:"
          Array(outcome["errors"]).each do |err|
            out << "\n    - #{err}"
          end
          out << "\n\n  hint: pass `partial: true` or `fields: false` if a partial scenario is intentional"
          out
        when "error"
          "spock trace error for #{label}: #{outcome['message']}"
        else
          "spock trace outcome #{kind.inspect} (exit #{exit_code})"
        end
      end

      private

      def append_misses(out, misses)
        return if misses.empty?

        out << "\n\n  why:"
        misses.first(5).each do |miss|
          next unless miss.is_a?(Hash)

          why = miss["why"]
          next unless why.is_a?(Hash)

          case why["kind"]
          when "differs"
            step = why["step"]
            act = step.is_a?(Hash) && step["action"] ? step["action"] : "init"
            parts = Array(why["differences"]).map do |d|
              "#{d['path']}: spec expects #{JSON.generate(d['spec'])}, observed #{JSON.generate(d['seen'])}"
            end
            out << "\n    #{act} -> #{parts.join(', ')}"
          when "not_enabled"
            from = miss["from"]
            from_act = from.is_a?(Hash) && from["action"] ? from["action"] : "init"
            out << "\n    action is not enabled after #{from_act}"
          when "arguments"
            out << "\n    action enabled only with arguments: #{JSON.generate(why['arguments'])}"
          else
            out << "\n    #{JSON.generate(miss)}"
          end
        end
      end

      def append_behavior(out, steps, fail_line, tag)
        return if steps.empty?

        out << "\n\n  trace:"
        has_fail = false
        steps.each do |step|
          next unless step.is_a?(Hash)

          ln = step["line"].to_i
          act = step["action"] || "init"
          state_json = JSON.generate(step["state"] || {})
          marker = ""
          if ln == fail_line && fail_line > 0
            has_fail = true
            marker = "  <-- #{tag}"
          end
          out << format("\n    %2d  %-18s %s%s", ln, act, state_json, marker)
        end
        if fail_line > 0 && !has_fail
          out << format("\n    %2d  x %s", fail_line, tag)
        end
      end
    end
  end
end
