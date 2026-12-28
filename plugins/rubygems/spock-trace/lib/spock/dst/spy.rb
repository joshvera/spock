# frozen_string_literal: true

module Spock
  module Dst
    # Idiomatic Ruby programmable spy built on Module#prepend / singleton_class#prepend
    # with block-scoped automatic restoration and zero ancestor-chain growth across seeds.
    #
    # Example:
    #   Spock::Dst::Spy.on(gateway, :charge) do |spy|
    #     spy.sequence(:call_through, [:raise, RuntimeError.new("timeout")], [:return, :ok])
    #     gateway.charge(100)
    #     spy.calls # => [Spock::Dst::Spy::Call(...)]
    #   end
    class Spy
      Call = Struct.new(:receiver, :args, :kwargs, :result, :error, :mode, keyword_init: true)

      # Explicit action wrappers for use in #sequence.
      class Action
        attr_reader :kind, :value

        def initialize(kind, value = nil)
          @kind = kind
          @value = value
        end
      end

      def self.call_through
        Action.new(:call_through)
      end

      def self.return_value(value)
        Action.new(:return, value)
      end

      def self.raise_error(error, message = nil)
        Action.new(:raise, build_error(error, message))
      end

      # Attach a spy to `method_name` on `target` (a Class, Module, or object instance).
      # When given a block, yields the Spy and automatically restores the method in `ensure`.
      #
      # Pass `singleton: true` to force spying on a Class/Module's singleton (class) method,
      # or `singleton: false` to force spying on its instance method.
      def self.on(target, method_name, singleton: nil)
        spy = new(target, method_name, singleton: singleton)
        spy.attach!
        return spy unless block_given?

        begin
          yield spy
        ensure
          spy.restore
        end
      end

      # Explicit helper for spying on a Class/Module singleton (class) method.
      def self.on_singleton(target, method_name, &block)
        on(target, method_name, singleton: true, &block)
      end

      def self.build_error(error, message = nil)
        case error
        when Exception
          error
        when Class
          unless error <= Exception
            raise ArgumentError, "Spock::Dst::Spy: expected Exception class or instance, got #{error.inspect}"
          end

          message.nil? ? error.new : error.new(message)
        when String
          RuntimeError.new(error)
        when nil
          RuntimeError.new(message || "injected spy error")
        else
          raise ArgumentError, "Spock::Dst::Spy: invalid error #{error.inspect}"
        end
      end

      attr_reader :target, :method_name

      def initialize(target, method_name, singleton: nil)
        @target = target
        @method_name = method_name.to_sym
        @target_mod = resolve_target_module(target, @method_name, singleton)
        @calls = []
        @queue = []
        @default_action = Action.new(:call_through)
        @active = false
      end

      def active?
        @active
      end

      def attach!
        return self if @active

        stack = ensure_dispatcher(@target_mod, @method_name)
        stack << self
        @active = true
        self
      end

      def restore
        return self unless @active

        @active = false
        dispatchers = @target_mod.instance_variable_get(:@__spock_dst_spy_dispatchers)
        if dispatchers && (stack = dispatchers[@method_name])
          stack.delete(self)
        end
        self
      end

      # -- Programmable behaviors --

      # Default behavior: forward to the original implementation.
      def call_through
        @default_action = Action.new(:call_through)
        self
      end

      # Default behavior: stub return value without calling the original method.
      def return_value(value)
        @default_action = Action.new(:return, value)
        self
      end

      # Default behavior: raise an exception instead of calling the original method.
      def raise_error(error = RuntimeError, message = nil)
        @default_action = Action.new(:raise, self.class.build_error(error, message))
        self
      end

      # Default behavior: invoke a custom block/proc with (*args, **kwargs, &blk).
      def call_with(&block)
        raise ArgumentError, "Spock::Dst::Spy#call_with requires a block" unless block_given?

        @default_action = Action.new(:call_with, block)
        self
      end

      # Queue a deterministic FIFO sequence of per-call behaviors.
      # Once exhausted, subsequent calls fall back to the configured default behavior.
      #
      # Each item may be:
      #   :call_through               - invoke original method
      #   [:return, val]              - return val
      #   [:raise, err_or_class, msg] - raise exception
      #   Proc / Method               - custom callable
      #   Spy.call_through / Spy.return_value(v) / Spy.raise_error(e)
      def sequence(*actions)
        items = actions.length == 1 && actions[0].is_a?(Array) && !tuple_action?(actions[0]) ? actions[0] : actions
        items.each do |spec|
          @queue << parse_action(spec)
        end
        self
      end

      def clear_sequence
        @queue.clear
        self
      end

      def reset!
        @calls.clear
        @queue.clear
        @default_action = Action.new(:call_through)
        self
      end

      # -- Recorded call inspection --

      def calls
        @calls.dup
      end

      def call_count
        @calls.length
      end

      def called?
        !@calls.empty?
      end

      def last_call
        @calls.last
      end

      def args_list
        @calls.map(&:args)
      end

      # Internal dispatch invoked by the prepended wrapper module.
      def __invoke__(receiver, args, kwargs, blk, &orig)
        action = @queue.empty? ? @default_action : @queue.shift

        case action.kind
        when :call_through
          begin
            result = orig.call
            @calls << Call.new(
              receiver: receiver,
              args: args.dup,
              kwargs: kwargs.dup,
              result: result,
              error: nil,
              mode: :call_through
            )
            result
          rescue Exception => e # rubocop:disable Lint/RescueException
            @calls << Call.new(
              receiver: receiver,
              args: args.dup,
              kwargs: kwargs.dup,
              result: nil,
              error: e,
              mode: :call_through
            )
            raise e
          end
        when :return
          val = action.value
          @calls << Call.new(
            receiver: receiver,
            args: args.dup,
            kwargs: kwargs.dup,
            result: val,
            error: nil,
            mode: :return
          )
          val
        when :raise
          err = action.value
          @calls << Call.new(
            receiver: receiver,
            args: args.dup,
            kwargs: kwargs.dup,
            result: nil,
            error: err,
            mode: :raise
          )
          raise err
        when :call_with
          callable = action.value
          begin
            result = kwargs.empty? ? callable.call(*args, &blk) : callable.call(*args, **kwargs, &blk)
            @calls << Call.new(
              receiver: receiver,
              args: args.dup,
              kwargs: kwargs.dup,
              result: result,
              error: nil,
              mode: :call_with
            )
            result
          rescue Exception => e # rubocop:disable Lint/RescueException
            @calls << Call.new(
              receiver: receiver,
              args: args.dup,
              kwargs: kwargs.dup,
              result: nil,
              error: e,
              mode: :call_with
            )
            raise e
          end
        else
          raise Error, "Spock::Dst::Spy: unknown action kind #{action.kind.inspect}"
        end
      end

      private

      def resolve_target_module(target, name, singleton)
        if singleton == true
          unless target.respond_to?(name, true)
            raise NameError, "Spock::Dst::Spy: undefined singleton method `#{name}' for #{target.inspect}"
          end

          return target.singleton_class
        end

        if singleton == false
          raise TypeError, "Spock::Dst::Spy: singleton: false requires a Class or Module" unless target.is_a?(Module)
          unless target.method_defined?(name) || target.private_method_defined?(name)
            raise NameError, "Spock::Dst::Spy: undefined instance method `#{name}' for #{target}"
          end

          return target
        end

        if target.is_a?(Module)
          if target.method_defined?(name) || target.private_method_defined?(name)
            target
          elsif target.respond_to?(name, true)
            target.singleton_class
          else
            raise NameError, "Spock::Dst::Spy: undefined method `#{name}' for #{target}"
          end
        else
          unless target.respond_to?(name, true)
            raise NameError, "Spock::Dst::Spy: undefined method `#{name}' for #{target.inspect}"
          end

          target.singleton_class
        end
      end

      def ensure_dispatcher(target_mod, method_sym)
        dispatchers = target_mod.instance_variable_get(:@__spock_dst_spy_dispatchers)
        unless dispatchers
          dispatchers = {}
          target_mod.instance_variable_set(:@__spock_dst_spy_dispatchers, dispatchers)
        end

        return dispatchers[method_sym] if dispatchers.key?(method_sym)

        stack = []
        dispatchers[method_sym] = stack

        was_private = target_mod.private_method_defined?(method_sym)
        was_protected = target_mod.protected_method_defined?(method_sym)

        wrapper = Module.new do
          define_method(method_sym) do |*args, **kwargs, &blk|
            spy = stack.last
            if spy.nil?
              kwargs.empty? ? super(*args, &blk) : super(*args, **kwargs, &blk)
            else
              spy.__invoke__(self, args, kwargs, blk) do
                kwargs.empty? ? super(*args, &blk) : super(*args, **kwargs, &blk)
              end
            end
          end

          private method_sym if was_private
          protected method_sym if was_protected
        end

        target_mod.prepend(wrapper)
        stack
      end

      def tuple_action?(arr)
        !arr.empty? && %i[call_through return raise call_with].include?(arr[0])
      end

      def parse_action(spec)
        case spec
        when Action
          spec
        when :call_through, "call_through"
          Action.new(:call_through)
        when Proc, Method
          Action.new(:call_with, spec)
        when Array
          tag = spec[0].to_sym
          case tag
          when :call_through
            Action.new(:call_through)
          when :return
            Action.new(:return, spec[1])
          when :raise
            Action.new(:raise, self.class.build_error(spec[1], spec[2]))
          when :call_with
            raise ArgumentError, "Spock::Dst::Spy: [:call_with, callable] requires a callable" unless spec[1].respond_to?(:call)

            Action.new(:call_with, spec[1])
          else
            raise ArgumentError, "Spock::Dst::Spy: unknown sequence tuple #{spec.inspect}"
          end
        else
          raise ArgumentError, "Spock::Dst::Spy: invalid sequence action #{spec.inspect}"
        end
      end
    end
  end
end
