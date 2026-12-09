# frozen_string_literal: true

require "json"
require "open3"

module ObservedTrace
  SPEC = File.expand_path("../stock_ledger.spock", __dir__)
  KIND_FOR_EXIT = {
    0 => "matches", 12 => "invariant", 13 => "step_property",
    14 => "diverges", 16 => "coverage", 150 => "error"
  }.freeze

  # A recorder belongs to one attempt. Encoding at append time preserves each
  # observation even if the implementation later mutates its snapshot object.
  class Recorder
    def initialize(warehouse)
      @lines = [JSON.generate("state" => warehouse.snapshot)]
      @sealed = false
    end

    def step(action, warehouse)
      raise "recorder is sealed" if @sealed
      @lines << JSON.generate("action" => action, "args" => [], "state" => warehouse.snapshot)
    end

    def finish
      raise "recorder is sealed" if @sealed
      @sealed = true
      @lines.join("\n") + "\n"
    end
  end

  Result = Struct.new(:exit_status, :report) do
    def detail
      outcome = report.fetch("outcome")
      at = outcome["line"] ? " at line #{outcome['line']}" : ""
      "spock trace: #{outcome.fetch('kind')}#{at} " \
        "(matched #{report.fetch('matched')}/#{report.fetch('states')}, exit #{exit_status})"
    end
  end

  def self.check(recorder, model: "conserved")
    binary = ENV.fetch("SPOCK_BIN", "spock")
    # The frozen 0.13.0 trace command rejects --no-cache; trace has no suite cache.
    argv = [binary, "trace", SPEC, "-", "--model", model, "--json"]
    stdout, stderr, status = capture(argv, recorder.finish)
    raise "spock trace terminated by signal #{status.termsig}" unless status.exited?
    report = JSON.parse(stdout)
    unless report.is_a?(Hash) && report["version"] == 1 && report["model"] == model &&
        report["outcome"].is_a?(Hash) && KIND_FOR_EXIT.key?(status.exitstatus) &&
        KIND_FOR_EXIT[status.exitstatus] == report["outcome"]["kind"] &&
        report["states"].is_a?(Integer) && report["matched"].is_a?(Integer)
      raise "invalid spock trace report (exit #{status.exitstatus}): #{stderr}"
    end
    Result.new(status.exitstatus, report)
  rescue JSON::ParserError
    raise "spock trace did not return JSON (exit #{status.exitstatus}): #{stderr}"
  end

  def self.capture(argv, input)
    # The fixture sends only three small records; drain both output pipes while
    # waiting. Timeout is an infrastructure error, never a negative verdict.
    Open3.popen3(*argv) do |stdin, stdout, stderr, child|
      out = Thread.new { stdout.read }
      err = Thread.new { stderr.read }
      begin
        stdin.write(input)
        stdin.close
        raise "spock trace exceeded 5s" unless child.join(5)
        [out.value, err.value, child.value]
      ensure
        stdin.close unless stdin.closed?
        unless child.join(0)
          begin
            Process.kill("KILL", child.pid)
          rescue Errno::ESRCH
            # The child exited between join and kill.
          end
          child.join
        end
        out.join
        err.join
      end
    end
  end
end
