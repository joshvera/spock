# frozen_string_literal: true

require "json"
require_relative "dst/rng"
require_relative "dst/emitter"
require_relative "dst/ctl"
require_relative "dst/sqlite"
require_relative "dst/spy"
require_relative "dst/barrier"

module Spock
  # Deterministic Simulation Testing (DST) guest SDK for Ruby targets running inside
  # `spock-dst-wasm` (or native Ruby DST harnesses).
  #
  # Zero external dependencies (stdlib only, Ruby 2.6+ and Ruby 3.x / ruby.wasm).
  module Dst
    CTL_PATH    = "/dev/spock_ctl"
    SQLITE_PATH = "/dev/spock_sqlite"
    SEED_PATH   = "/dev/spock_seed"

    class Error < StandardError; end

    class CtlError < Error
      attr_reader :response

      def initialize(message, response: nil)
        @response = response
        super(message)
      end
    end

    class SqliteError < Error
      attr_reader :code, :extended_code

      def initialize(message, code: 1, extended_code: nil)
        @code = code
        @extended_code = extended_code
        super(message)
      end
    end

    module_function

    # Read SPOCK_SEED from the environment (defaults to 0).
    def env_seed(default = 0)
      raw = ENV["SPOCK_SEED"]
      return default.to_i if raw.nil? || raw.strip.empty?

      Integer(raw, 10)
    rescue ArgumentError
      default.to_i
    end

    # Read SPOCK_STEPS from the environment (defaults to default).
    def env_steps(default = 20)
      raw = ENV["SPOCK_STEPS"]
      return default.to_i if raw.nil? || raw.strip.empty?

      Integer(raw, 10)
    rescue ArgumentError
      default.to_i
    end

    # Read SPOCK_FAULTS JSON object from the environment (defaults to {}).
    def env_faults
      raw = ENV["SPOCK_FAULTS"]
      return {} if raw.nil? || raw.strip.empty?

      parsed = JSON.parse(raw)
      parsed.is_a?(Hash) ? parsed : {}
    rescue JSON::ParserError
      {}
    end

    # Returns true when running inside the spock-dst-wasm deterministic sandbox.
    def sandbox?
      File.exist?(CTL_PATH)
    end

    # Warm-interpreter seed loop for `spock-dst-wasm --warm` (/dev/spock_seed).
    #
    # Boots Ruby / Rails / SQLite schema ONCE before calling `warm_loop`. On the first
    # read of /dev/spock_seed, spock-dst-wasm snapshots VFS + SQLite + virtual clocks,
    # then yields `(seed, steps, faults)` for each seed in milliseconds.
    #
    # Automatically falls back to a single seed from SPOCK_SEED / SPOCK_STEPS / SPOCK_FAULTS
    # when invoked without `--warm` (cold WASI run or native Ruby).
    #
    # Returns the number of seeds executed.
    def warm_loop(default_steps: 20, path: SEED_PATH, io: nil, reader: nil, writer: nil)
      raise ArgumentError, "Spock::Dst.warm_loop requires a block" unless block_given?

      if io || (reader && writer)
        return run_warm_io(reader || io, writer || io, default_steps: default_steps) { |s, n, f| yield(s, n, f) }
      end

      ran = 0
      if File.exist?(path)
        File.open(path, "r+") do |ctrl|
          ctrl.sync = true
          ran = run_warm_io(ctrl, ctrl, default_steps: default_steps) { |s, n, f| yield(s, n, f) }
        end
      end

      if ran == 0
        yield(env_seed, env_steps(default_steps), env_faults)
        $stdout.flush
        ran = 1
      end

      ran
    end

    def run_warm_io(reader, writer, default_steps:)
      ran = 0
      while (line = reader.gets)
        trimmed = line.strip
        next if trimmed.empty?

        req = JSON.parse(trimmed)
        seed = (req["seed"] || 0).to_i
        steps = (req["steps"] || default_steps).to_i
        faults = req["faults"].is_a?(Hash) ? req["faults"] : {}

        yield(seed, steps, faults)
        $stdout.flush
        writer.write("done\n")
        writer.flush if writer.respond_to?(:flush)
        ran += 1
      end
      ran
    end
    private_class_method :run_warm_io
  end
end
