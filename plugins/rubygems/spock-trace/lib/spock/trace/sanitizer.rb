# frozen_string_literal: true

require "date"
require "json"
require "set"
require "time"

module Spock
  module Trace
    # Deep-snapshots and sanitizes Ruby values into JSON-safe structures.
    #
    # - strict_hash / strict_array validate explicit Trace calls: they require
    #   Hash/Struct (or Array) inputs and reject non-finite floats.
    # - sanitize_state / sanitize_value safely normalize payloads from Logger,
    #   ActiveSupport::Notifications, and third-party hooks, dropping non-JSON
    #   objects (Procs, Threads, IO, ActiveRecord models, etc.) without raising.
    module Sanitizer
      UNSERIALIZABLE = Object.new.freeze

      module_function

      def strict_hash(value, label)
        raw = hash_like(value)
        raise TypeError, "spock-trace: #{label} must be a Hash or Struct" if raw.nil?

        normalize_strict_hash(raw, label, {})
      end

      def strict_array(value, label)
        raise TypeError, "spock-trace: #{label} must be an Array" unless value.is_a?(Array)

        normalize_strict_array(value, label, {})
      end

      def sanitize_state(value)
        return {} if value.nil?

        raw = hash_like(value)
        return {} if raw.nil?

        out = sanitize_hash(raw, {})
        out.equal?(UNSERIALIZABLE) ? {} : out
      end

      def sanitize_args(value)
        return nil if value.nil?

        arr = value.is_a?(Array) ? value : [value]
        out = sanitize_array(arr, {})
        out.equal?(UNSERIALIZABLE) ? [] : out
      end

      def sanitize_value(value, seen = {})
        case value
        when nil, true, false, Integer
          value
        when String
          value.dup
        when Symbol
          value.to_s
        when Float
          value.finite? ? value : UNSERIALIZABLE
        when Time
          value.utc.iso8601(6)
        when DateTime
          value.iso8601
        when Date
          value.iso8601
        when Hash
          sanitize_hash(value, seen)
        when Array
          sanitize_array(value, seen)
        when Set
          sanitize_array(value.to_a, seen)
        when Struct
          sanitize_hash(value.to_h, seen)
        else
          if defined?(OpenStruct) && value.is_a?(OpenStruct)
            sanitize_hash(value.to_h, seen)
          else
            UNSERIALIZABLE
          end
        end
      end

      def hash_like(value)
        return value if value.is_a?(Hash)
        return value.to_h if value.is_a?(Struct)
        return value.to_h if defined?(OpenStruct) && value.is_a?(OpenStruct)

        nil
      end

      def sanitize_hash(hash, seen)
        oid = hash.object_id
        return UNSERIALIZABLE if seen[oid]

        seen[oid] = true
        result = {}
        hash.each do |k, v|
          key = k.is_a?(String) ? k.dup : k.to_s
          sanitized = sanitize_value(v, seen)
          result[key] = sanitized unless sanitized.equal?(UNSERIALIZABLE)
        end
        result
      ensure
        seen.delete(oid) if oid
      end

      def sanitize_array(arr, seen)
        oid = arr.object_id
        return UNSERIALIZABLE if seen[oid]

        seen[oid] = true
        result = []
        arr.each do |v|
          sanitized = sanitize_value(v, seen)
          result << sanitized unless sanitized.equal?(UNSERIALIZABLE)
        end
        result
      ensure
        seen.delete(oid) if oid
      end

      def normalize_strict_hash(hash, path, seen)
        oid = hash.object_id
        raise ArgumentError, "spock-trace: cyclic reference at #{path}" if seen[oid]

        seen[oid] = true
        result = {}
        hash.each do |k, v|
          key = k.is_a?(String) ? k.dup : k.to_s
          result[key] = normalize_strict_value(v, "#{path}.#{key}", seen)
        end
        result
      ensure
        seen.delete(oid) if oid
      end

      def normalize_strict_array(arr, path, seen)
        oid = arr.object_id
        raise ArgumentError, "spock-trace: cyclic reference at #{path}" if seen[oid]

        seen[oid] = true
        arr.each_with_index.map do |v, i|
          normalize_strict_value(v, "#{path}[#{i}]", seen)
        end
      ensure
        seen.delete(oid) if oid
      end

      def normalize_strict_value(value, path, seen)
        case value
        when nil, true, false, Integer
          value
        when String
          value.dup
        when Symbol
          value.to_s
        when Float
          raise RangeError, "spock-trace: #{path} must be finite (got #{value})" unless value.finite?

          value
        when Time
          value.utc.iso8601(6)
        when DateTime
          value.iso8601
        when Date
          value.iso8601
        when Hash
          normalize_strict_hash(value, path, seen)
        when Array
          normalize_strict_array(value, path, seen)
        when Set
          normalize_strict_array(value.to_a, path, seen)
        when Struct
          normalize_strict_hash(value.to_h, path, seen)
        else
          if defined?(OpenStruct) && value.is_a?(OpenStruct)
            normalize_strict_hash(value.to_h, path, seen)
          else
            JSON.parse(JSON.generate(value))
          end
        end
      end
    end
  end
end
