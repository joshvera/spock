# frozen_string_literal: true

require "fiber"

module Spock
  module Dst
    # Deterministic Ruby Fiber-based race barrier for single-threaded DST.
    #
    # Coordinates N concurrent Ruby Fibers across explicit rendezvous points (#arrive / #wait)
    # and cooperative preemption points (#yield), choosing interleavings deterministically from
    # a Spock::Dst::Rng (or round-robin when no rng is given).
    #
    # Example:
    #   barrier = Spock::Dst::Barrier.new(rng: rng)
    #   barrier.spawn(:alice) do |b|
    #     bal = db.balance
    #     b.arrive(:after_read)
    #     db.set_balance(bal - 10)
    #   end
    #   barrier.spawn(:bob) do |b|
    #     bal = db.balance
    #     b.arrive(:after_read)
    #     db.set_balance(bal - 10)
    #   end
    #   results = barrier.run
    class Barrier
      Task = Struct.new(:name, :fiber, :state, :result, :error, :last_label, keyword_init: true)

      # Handle passed into each spawned Fiber block.
      class Participant
        attr_reader :name, :barrier

        def initialize(name, barrier)
          @name = name
          @barrier = barrier
        end

        # Pause at a rendezvous point until all living participants have arrived.
        def arrive(label = nil)
          @barrier.arrive(label)
        end
        alias wait arrive

        # Yield control back to the deterministic scheduler without waiting for all peers.
        def yield(label = nil)
          @barrier.yield(label)
        end
      end

      attr_reader :trace, :errors

      # One-shot convenience helper:
      #   Spock::Dst::Barrier.race({ a: ->(b) { ... }, b: ->(b) { ... } }, rng: rng)
      def self.race(tasks, rng: nil, capture_errors: false)
        barrier = new(rng: rng)
        tasks.each do |name, callable|
          barrier.spawn(name) { |p| callable.call(p) }
        end
        barrier.run(capture_errors: capture_errors)
      end

      def initialize(parties = nil, rng: nil)
        @parties = parties
        @rng = rng
        @tasks = []
        @trace = []
        @errors = {}
        @started = false
      end

      # Register a Fiber participant.
      def spawn(name = nil, &block)
        raise ArgumentError, "Spock::Dst::Barrier#spawn requires a block" unless block_given?

        task_name = name.nil? ? :"fiber_#{@tasks.length}" : name
        participant = Participant.new(task_name, self)
        task = Task.new(
          name: task_name,
          fiber: nil,
          state: :ready,
          result: nil,
          error: nil,
          last_label: nil
        )
        task.fiber = Fiber.new do
          begin
            block.call(participant)
          rescue Exception => e # rubocop:disable Lint/RescueException
            task.error = e
            task.state = :failed
            @errors[task_name] = e
            [:__spock_barrier_error, e]
          end
        end
        @tasks << task
        self
      end

      # Called from inside a spawned Fiber: pause at a barrier rendezvous point.
      def arrive(label = nil)
        Fiber.yield([:__spock_barrier_arrive, label])
      end
      alias wait arrive

      # Called from inside a spawned Fiber: yield to the deterministic scheduler.
      def yield(label = nil)
        Fiber.yield([:__spock_barrier_yield, label])
      end

      def done?
        @tasks.all? { |t| t.state == :done || t.state == :failed }
      end

      # Ordered list of task names in the exact sequence they were resumed.
      def order
        @trace.select { |ev| ev[:event] == :resume }.map { |ev| ev[:task] }
      end

      # Ordered list of task names as they were released after a barrier rendezvous.
      def release_order(label = nil)
        events = @trace.select { |ev| ev[:event] == :release }
        events = events.select { |ev| ev[:labels].include?(label) } unless label.nil?
        events.flat_map { |ev| ev[:order] }
      end

      # Advance one deterministic scheduling step (either resumes one ready fiber
      # or releases all waiting fibers at a rendezvous). Returns true while work remains.
      def step(capture_errors: false)
        validate_parties! unless @started
        @started = true

        return false if done?

        ready = @tasks.select { |t| t.state == :ready }
        if !ready.empty?
          task = pick_ready(ready)
          @trace << { task: task.name, event: :resume, label: task.last_label }
          yielded = task.fiber.resume

          if task.state == :failed
            @trace << { task: task.name, event: :error, error: task.error }
            raise task.error unless capture_errors
          elsif !task.fiber.alive?
            task.state = :done
            task.result = yielded
            @trace << { task: task.name, event: :finish, label: nil }
          elsif yielded.is_a?(Array) && yielded[0] == :__spock_barrier_arrive
            task.state = :waiting
            task.last_label = yielded[1]
            @trace << { task: task.name, event: :arrive, label: yielded[1] }
          elsif yielded.is_a?(Array) && yielded[0] == :__spock_barrier_yield
            task.state = :ready
            task.last_label = yielded[1]
            @trace << { task: task.name, event: :yield, label: yielded[1] }
          else
            task.state = :ready
            task.last_label = nil
            @trace << { task: task.name, event: :yield, label: nil }
          end
          return !done?
        end

        waiting = @tasks.select { |t| t.state == :waiting }
        unless waiting.empty?
          released = @rng ? @rng.shuffle(waiting) : waiting.dup
          labels = released.map(&:last_label).uniq
          # Reorder @tasks release priority by keeping a queue of released tasks.
          @release_queue = released
          released.each { |t| t.state = :ready }
          @trace << {
            task: nil,
            event: :release,
            labels: labels,
            order: released.map(&:name)
          }
          return true
        end

        false
      end

      # Drive all spawned Fibers to completion deterministically.
      # Returns a Hash mapping each task name to its return value.
      def run(capture_errors: false)
        step(capture_errors: capture_errors) until done?

        results = {}
        @tasks.each { |t| results[t.name] = t.result }
        results
      end

      private

      def validate_parties!
        if !@parties.nil? && @tasks.length < @parties
          raise Error, "Spock::Dst::Barrier expected at least #{@parties} spawned tasks, got #{@tasks.length}"
        end
      end

      def pick_ready(ready)
        if @release_queue && !@release_queue.empty?
          while (candidate = @release_queue.shift)
            return candidate if candidate.state == :ready
          end
        end

        return ready[0] unless @rng

        ready[@rng.int(ready.length)]
      end
    end
  end
end
