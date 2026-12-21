# frozen_string_literal: true

require "json"

module Spock
  module Dst
    # Client for the spock-dst-wasm host control plane (/dev/spock_ctl JSON-lines protocol).
    #
    # Controls virtual POSIX VFS faults, virtual monotonic/wall clocks, virtual network
    # partitions and faults, ambient chaos presets, host tracing, and named mid-run snapshots.
    class Ctl
      VfsStats = Struct.new(
        :writes, :reads, :syncs, :ioerrs, :enospc, :torn_writes,
        :power_losses, :corrupts, :total_bytes, :dirty_files,
        keyword_init: true
      )

      VirtualTime = Struct.new(
        :wall_ns, :wall_ms, :mono_ns, :mono_ms, :warped_ms,
        keyword_init: true
      )

      NetStats = Struct.new(
        :sent, :dropped, :duplicated, :delivered,
        keyword_init: true
      )

      INTENSITIES = %w[low medium high].freeze

      # Open /dev/spock_ctl. Raises Errno::ENOENT outside spock-dst-wasm.
      # When given a block, yields the Ctl instance and ensures it is closed.
      def self.connect(path: CTL_PATH)
        file = File.open(path, "r+")
        file.sync = true
        ctl = new(io: file, owns_io: true)
        return ctl unless block_given?

        begin
          yield ctl
        ensure
          ctl.close
        end
      end

      # Open /dev/spock_ctl if running inside spock-dst-wasm, or return nil natively.
      def self.try_connect(path: CTL_PATH, &block)
        connect(path: path, &block)
      rescue Errno::ENOENT
        nil
      end

      def initialize(io: nil, reader: nil, writer: nil, owns_io: false)
        @reader = reader || io
        @writer = writer || io
        raise ArgumentError, "Spock::Dst::Ctl requires io: or reader:/writer:" unless @reader && @writer

        @owns_io = owns_io
        @closed = false
      end

      def closed?
        @closed
      end

      def close
        return if @closed

        @closed = true
        return unless @owns_io

        @writer.close if @writer.respond_to?(:close) && !@writer.closed?
        @reader.close if @reader != @writer && @reader.respond_to?(:close) && !@reader.closed?
      end

      # Send a raw JSON request Hash to /dev/spock_ctl and return the parsed reply Hash.
      def call(req)
        raise CtlError.new("spock_ctl connection is closed") if @closed

        @writer.write(JSON.generate(req) + "\n")
        @writer.flush if @writer.respond_to?(:flush)

        line = @reader.gets
        raise CtlError.new("unexpected EOF from #{CTL_PATH}") unless line

        resp = JSON.parse(line)
        unless resp["ok"] == true
          msg = resp["error"] || "spock_ctl request failed"
          raise CtlError.new(msg, response: resp)
        end
        resp
      end

      def ping
        call("op" => "ping")
      end

      # -- Virtual Filesystem (VFS) faults & stats --

      # Discard all unsynced dirty VFS writes, reverting every file to its last fsync state.
      # Returns the cumulative power_losses count.
      def vfs_power_loss
        call("op" => "vfs.power_loss")["power_losses"].to_i
      end

      # Inject EIO after countdown subsequent VFS writes (0 = next write fails).
      def vfs_inject_write_err(countdown = 0)
        call("op" => "vfs.inject_write_err", "count" => countdown.to_i)
        self
      end

      # Tear the next VFS write after writing at most max_bytes, then return EIO.
      def vfs_inject_torn_write(max_bytes)
        call("op" => "vfs.inject_torn_write", "max_bytes" => max_bytes.to_i)
        self
      end

      # Set or clear (nil) a virtual disk quota in bytes (returns ENOSPC when exceeded).
      def vfs_set_max_bytes(bytes)
        call("op" => "vfs.set_max_bytes", "bytes" => bytes.nil? ? nil : bytes.to_i)
        self
      end

      # Flip bits in a VFS file (dirty and durable) to simulate silent on-disk bit-rot.
      # Returns true if the file existed and was modified.
      def vfs_corrupt_file(path, offset, xor_mask = 0xFF)
        resp = call(
          "op" => "vfs.corrupt_file",
          "path" => path.to_s,
          "offset" => offset.to_i,
          "xor_mask" => xor_mask.to_i & 0xFF
        )
        resp["changed"] == true
      end

      def vfs_stats
        r = call("op" => "vfs.stats")
        VfsStats.new(
          writes: r["writes"].to_i,
          reads: r["reads"].to_i,
          syncs: r["syncs"].to_i,
          ioerrs: r["ioerrs"].to_i,
          enospc: r["enospc"].to_i,
          torn_writes: r["torn_writes"].to_i,
          power_losses: r["power_losses"].to_i,
          corrupts: r["corrupts"].to_i,
          total_bytes: r["total_bytes"].to_i,
          dirty_files: r["dirty_files"].to_i
        )
      end

      # -- Virtual Clocks --

      def time_now
        r = call("op" => "time.now")
        VirtualTime.new(
          wall_ns: r["wall_ns"].to_i,
          wall_ms: r["wall_ms"].to_i,
          mono_ns: r["mono_ns"].to_i,
          mono_ms: r["mono_ms"].to_i,
          warped_ms: r["warped_ms"].to_i
        )
      end

      # Instantly advance both monotonic and wall virtual clocks by ms milliseconds.
      # Returns the new wall_ms.
      def time_advance_ms(ms)
        call("op" => "time.advance_ms", "ms" => ms.to_i)["wall_ms"].to_i
      end

      # Jump ONLY the wall clock forward or backward by delta_ms (NTP skew / leap second).
      # Monotonic clock is unaffected. Returns the new wall_ms.
      def time_jump_wall_ms(delta_ms)
        call("op" => "time.jump_wall_ms", "delta_ms" => delta_ms.to_i)["wall_ms"].to_i
      end

      # -- Virtual Network --

      # Partition a node or a link:
      #   ctl.net_partition(node: 1, isolated: true)
      #   ctl.net_partition(1)
      #   ctl.net_partition(from: 1, to: 2, blocked: true, asymmetric: false)
      def net_partition(node_arg = nil, node: nil, isolated: true, from: nil, to: nil, blocked: true, asymmetric: false)
        if !from.nil? && !to.nil?
          call(
            "op" => "net.partition",
            "from" => from.to_i,
            "to" => to.to_i,
            "blocked" => !!blocked,
            "asymmetric" => !!asymmetric
          )
        else
          target = node.nil? ? node_arg : node
          raise ArgumentError, "Spock::Dst::Ctl#net_partition requires node: or from:/to:" if target.nil?

          call(
            "op" => "net.partition",
            "node" => target.to_i,
            "isolated" => !!isolated
          )
        end
        self
      end

      def net_partition_node(node, isolated: true)
        net_partition(node: node, isolated: isolated)
      end

      def net_partition_link(from, to, blocked: true, asymmetric: false)
        net_partition(from: from, to: to, blocked: blocked, asymmetric: asymmetric)
      end

      def net_heal
        call("op" => "net.heal")
        self
      end

      def net_set_faults(drop_pct: nil, reorder_pct: nil, duplicate_pct: nil)
        req = { "op" => "net.set_faults" }
        req["drop_pct"] = drop_pct.to_i unless drop_pct.nil?
        req["reorder_pct"] = reorder_pct.to_i unless reorder_pct.nil?
        req["duplicate_pct"] = duplicate_pct.to_i unless duplicate_pct.nil?
        call(req)
        self
      end

      def net_stats
        r = call("op" => "net.stats")
        NetStats.new(
          sent: r["sent"].to_i,
          dropped: r["dropped"].to_i,
          duplicated: r["duplicated"].to_i,
          delivered: r["delivered"].to_i
        )
      end

      # -- Ambient Chaos & Clearing --

      # Enable ambient seeded chaos across domains ("vfs", "net") at :low, :medium, or :high.
      def faults_chaos(intensity = :medium, domains: %w[vfs net])
        level = intensity.to_s
        unless INTENSITIES.include?(level)
          raise ArgumentError, "Spock::Dst::Ctl#faults_chaos: invalid intensity #{intensity.inspect} (expected :low, :medium, or :high)"
        end

        call(
          "op" => "faults.chaos",
          "intensity" => level,
          "domains" => Array(domains).map(&:to_s)
        )
      end

      # Clear all injected VFS/Net faults, quotas, and partitions.
      def faults_clear
        call("op" => "faults.clear")
        self
      end

      # -- Host Event Tracing --

      # Enable host trace capture on channels (e.g. %w[vfs net clock faults snapshot], or nil for "*").
      def trace_enable(channels = nil)
        req = { "op" => "trace.enable" }
        req["channels"] = Array(channels).map(&:to_s) unless channels.nil?
        call(req)
        self
      end

      def trace_disable
        call("op" => "trace.disable")
        self
      end

      # Read captured host trace events, optionally filtered to a single channel.
      def trace_read(channel = nil)
        req = { "op" => "trace.read" }
        req["channel"] = channel.to_s unless channel.nil?
        call(req)["events"] || []
      end

      # -- Named Mid-Run Host Snapshots --

      # Save a named host-side snapshot of VFS + virtual clocks mid-run.
      def snapshot_save(name = "default")
        call("op" => "snapshot.save", "name" => name.to_s)
        self
      end

      # Restore a previously saved host-side snapshot mid-run.
      def snapshot_restore(name = "default")
        call("op" => "snapshot.restore", "name" => name.to_s)
        self
      end
    end
  end
end
