# frozen_string_literal: true

require "json"
require "open3"
require "timeout"
require_relative "coverage"
require_relative "report"
require_relative "trace"

module Spock
  module Trace
    module Runner
      DEFAULT_TIMEOUT = 30
      MAX_STDOUT_BYTES = 4 * 1024 * 1024
      MAX_STDERR_BYTES = 64 * 1024

      module_function

      # Applies strict coverage defaults (`require_all_actions: true`,
      # `require_all_fields: true`, `max_stutters: 0`) unless `partial: true`
      # or explicit overrides (`fields: false`, `actions: false`, etc.) are set.
      def apply_strict_defaults(opts)
        merged = opts.dup
        partial = merged.delete(:partial)
        fields_opt = merged.key?(:fields) ? merged.delete(:fields) : :unset
        actions_opt = merged.key?(:actions) ? merged.delete(:actions) : :unset

        if fields_opt == false && !merged.key?(:require_all_fields)
          merged[:require_all_fields] = false
        end
        if actions_opt == false && !merged.key?(:require_all_actions)
          merged[:require_all_actions] = false
        end

        unless partial
          merged[:require_all_actions] = true unless merged.key?(:require_all_actions)
          merged[:require_all_fields] = true unless merged.key?(:require_all_fields)
          merged[:max_stutters] = 0 unless merged.key?(:max_stutters)
        end

        merged
      end

      def find_binary(spock_bin: nil)
        explicit = spock_bin || ENV["SPOCK_BIN"]
        if explicit && !explicit.empty?
          path = File.expand_path(explicit)
          unless File.file?(path) && File.executable?(path)
            raise ProtocolError.new("spock binary not found or not executable: #{path}")
          end

          return path
        end

        ENV.fetch("PATH", "").split(File::PATH_SEPARATOR).each do |dir|
          next if dir.empty?

          candidate = File.join(dir, "spock")
          return candidate if File.file?(candidate) && File.executable?(candidate)
        end

        raise ProtocolError.new(
          "spock binary not found (install spock-cli, put `spock` on PATH, or set SPOCK_BIN)"
        )
      end

      def check(
        trace,
        spec,
        model: nil,
        root: nil,
        spock_bin: nil,
        max_states: nil,
        timeout: DEFAULT_TIMEOUT,
        require_all_actions: nil,
        require_actions: [],
        require_all_fields: nil,
        require_fields: [],
        max_stutters: nil,
        coverage: nil,
        strict: false,
        partial: false,
        fields: true,
        actions: true,
        daemon: nil,
        socket: nil
      )
        if strict
          strict_input = { partial: partial, fields: fields, actions: actions }
          strict_input[:require_all_actions] = require_all_actions unless require_all_actions.nil?
          strict_input[:require_all_fields] = require_all_fields unless require_all_fields.nil?
          strict_input[:max_stutters] = max_stutters unless max_stutters.nil?
          strict_opts = apply_strict_defaults(strict_input)
          require_all_actions = strict_opts[:require_all_actions]
          require_all_fields = strict_opts[:require_all_fields]
          max_stutters = strict_opts[:max_stutters]
        else
          require_all_actions = false if require_all_actions.nil?
          require_all_fields = false if require_all_fields.nil?
        end

        ndjson = extract_ndjson(trace)
        raise ProtocolError.new("cannot check an empty trace") if ndjson.strip.empty?

        bin = find_binary(spock_bin: spock_bin)
        spec_path = File.expand_path(spec.to_s)
        cmd = [bin, "trace", spec_path, "-"]
        cmd.push("--model", model.to_s) unless model.nil? || model.to_s.empty?
        cmd.push("--root", File.expand_path(root.to_s)) unless root.nil? || root.to_s.empty?
        cmd.push("--max-states", max_states.to_s) unless max_states.nil?
        cmd.push("--require-all-actions") if require_all_actions
        cmd.push("--require-actions", Array(require_actions).map(&:to_s).join(",")) unless Array(require_actions).empty?
        cmd.push("--require-all-fields") if require_all_fields
        cmd.push("--require-fields", Array(require_fields).map(&:to_s).join(",")) unless Array(require_fields).empty?
        cmd.push("--max-stutters", max_stutters.to_s) unless max_stutters.nil?
        daemon_mode = resolve_daemon_mode(daemon)
        cmd.push("--daemon") if daemon_mode == true
        cmd.push("--no-daemon") if daemon_mode == false
        cmd.push("--socket", socket.to_s) unless socket.nil? || socket.to_s.empty?
        cmd.push("--json")

        stdout, stderr, status = run_subprocess(cmd, ndjson, timeout)
        report = parse_report(stdout, stderr, status, model)
        coverage.record(report) if report.matches? && !coverage.nil?
        report
      end

      # Checks `trace` against `spec` with strict coverage defaults enabled
      # (`require_all_actions: true`, `require_all_fields: true`, `max_stutters: 0`).
      # Pass `partial: true` or `fields: false` to relax defaults.
      def assert_conforms(trace, spec, **opts)
        strict_opts = apply_strict_defaults(opts)
        report = check(trace, spec, **strict_opts)
        raise ConformanceError.new(report) unless report.matches?

        report
      end

      def extract_ndjson(trace)
        return trace.to_ndjson if trace.respond_to?(:to_ndjson)

        trace.to_s
      end

      def resolve_daemon_mode(daemon)
        return daemon unless daemon.nil?

        env = ENV["SPOCK_DAEMON"].to_s.strip.downcase
        return true if %w[1 true yes on].include?(env)
        return false if %w[0 false no off].include?(env)

        nil
      end

      def run_subprocess(cmd, ndjson, timeout)
        env = { "NO_COLOR" => "1" }
        Open3.popen3(env, *cmd) do |stdin, stdout, stderr, wait_thr|
          out_buf = +""
          err_buf = +""
          out_overflow = false

          out_reader = Thread.new do
            while (chunk = stdout.read(16_384))
              if out_buf.bytesize + chunk.bytesize > MAX_STDOUT_BYTES
                out_overflow = true
                break
              end
              out_buf << chunk
            end
          rescue IOError
            nil
          end

          err_reader = Thread.new do
            while (chunk = stderr.read(4096))
              remaining = MAX_STDERR_BYTES - err_buf.bytesize
              err_buf << chunk.byteslice(0, remaining) if remaining > 0
            end
          rescue IOError
            nil
          end

          begin
            stdin.write(ndjson)
          rescue Errno::EPIPE, IOError
            # Child exited early on a spec or parse error; preserve its JSON report.
          ensure
            stdin.close unless stdin.closed?
          end

          status = begin
            Timeout.timeout(timeout) { wait_thr.value }
          rescue Timeout::Error
            terminate_process(wait_thr)
            out_reader.join(1)
            err_reader.join(1)
            raise ProtocolError.new("spock trace timed out after #{timeout}s", stderr: err_buf.strip)
          end

          out_reader.join
          err_reader.join
          if out_overflow
            raise ProtocolError.new("spock trace stdout exceeded #{MAX_STDOUT_BYTES} bytes", stderr: err_buf.strip)
          end

          [out_buf, err_buf, status]
        end
      rescue SystemCallError => err
        raise ProtocolError.new("failed to execute spock binary: #{err.message}")
      end

      def terminate_process(wait_thr)
        pid = wait_thr.pid
        return unless pid

        Process.kill("KILL", pid)
        wait_thr.join(1)
      rescue Errno::ESRCH, Errno::ECHILD
        nil
      end

      def parse_report(stdout, stderr, status, expected_model)
        if status.signaled?
          raise ProtocolError.new("spock trace terminated by signal #{status.termsig}", stderr: stderr.strip)
        end

        exit_code = status.exitstatus
        trimmed = stdout.strip
        if trimmed.empty?
          msg = "spock trace exited with status #{exit_code} and wrote no JSON report"
          msg += ": #{stderr.strip}" unless stderr.strip.empty?
          raise ProtocolError.new(msg, exit_code: exit_code, stderr: stderr.strip)
        end

        doc = JSON.parse(trimmed)
        unless doc.is_a?(Hash)
          raise ProtocolError.new("spock trace report is not a JSON object", exit_code: exit_code, stderr: stderr.strip)
        end
        version = doc["version"]
        unless [1, 2, 3].include?(version)
          raise ProtocolError.new("unsupported report version #{version.inspect}", exit_code: exit_code, stderr: stderr.strip)
        end

        outcome = doc["outcome"]
        unless outcome.is_a?(Hash) && outcome["kind"].is_a?(String)
          raise ProtocolError.new("spock trace report missing outcome.kind", exit_code: exit_code, stderr: stderr.strip)
        end

        outcome = outcome.merge("kind" => "coverage") if outcome["kind"] == "gate_failed"
        kind = outcome["kind"]
        expected_exit = EXIT_FOR_KIND[kind]
        # A run past --max-states is an error with cause "budget", exit 20.
        expected_exit = 20 if kind == "error" && outcome["cause"] == "budget"
        if expected_exit.nil?
          raise ProtocolError.new("unknown outcome kind #{kind.inspect}", exit_code: exit_code, stderr: stderr.strip)
        end
        if exit_code != expected_exit
          raise ProtocolError.new(
            "exit #{exit_code} disagrees with outcome #{kind.inspect} (expected #{expected_exit})",
            exit_code: exit_code,
            stderr: stderr.strip
          )
        end
        if expected_model && !expected_model.to_s.empty? && kind != "error" && doc["model"] != expected_model.to_s
          raise ProtocolError.new(
            "report model #{doc['model'].inspect} disagrees with requested #{expected_model.inspect}",
            exit_code: exit_code,
            stderr: stderr.strip
          )
        end

        raw_cov = doc["coverage"]
        cov = if raw_cov.is_a?(Hash)
                CoverageSummary.new(
                  actions: Array(raw_cov["actions"]),
                  leaf_actions: Array(raw_cov["leaf_actions"]),
                  missing_actions: Array(raw_cov["missing_actions"]),
                  observed_fields: Array(raw_cov["observed_fields"]),
                  spec_fields: Array(raw_cov["spec_fields"]),
                  missing_fields: Array(raw_cov["missing_fields"]),
                  stutters: raw_cov["stutters"].to_i
                )
              end

        Report.new(
          version: version,
          spec: doc["spec"].to_s,
          model: doc["model"],
          trace: doc["trace"].to_s,
          outcome: outcome,
          states: doc["states"].to_i,
          matched: doc["matched"].to_i,
          most: doc["most"].to_i,
          generated: doc["generated"].to_i,
          seconds: doc["seconds"].to_f,
          behavior: Array(doc["behavior"]),
          coverage: cov,
          exit_code: exit_code
        )
      rescue JSON::ParserError => err
        raise ProtocolError.new(
          "spock trace stdout is not valid JSON: #{err.message}",
          exit_code: status.exitstatus,
          stderr: stderr.strip
        )
      end
    end
  end
end
