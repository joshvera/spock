# frozen_string_literal: true

require "json"

module Spock
  module Dst
    # Pure-Ruby deterministic SQLite 3 client backed by spock-dst-wasm's /dev/spock_sqlite device.
    #
    # Gives Ruby WASI tests real host SQLite 3 (transactions, constraints, indexes, SQL UDFs,
    # and sub-millisecond :memory: snapshot/restore) with zero native C-extension builds.
    class Sqlite
      # Explicit wrapper for binary BLOB bind parameters.
      class Blob
        attr_reader :bytes

        def initialize(bytes)
          @bytes = bytes.to_s.b
        end

        def to_s
          @bytes
        end

        def ==(other)
          other.is_a?(Blob) ? @bytes == other.bytes : @bytes == other
        end
      end

      # Structured result returned by Sqlite#query.
      class Result
        include Enumerable

        attr_reader :columns, :types, :rows, :changes, :total_changes, :last_insert_row_id

        def initialize(columns:, types:, rows:, changes:, total_changes:, last_insert_row_id:, in_transaction:)
          @columns = columns
          @types = types
          @rows = rows
          @changes = changes
          @total_changes = total_changes
          @last_insert_row_id = last_insert_row_id
          @in_transaction = in_transaction
        end

        def in_transaction?
          @in_transaction
        end

        def each(&block)
          @rows.each(&block)
        end

        def empty?
          @rows.empty?
        end

        def length
          @rows.length
        end
        alias size length

        def first
          @rows.first
        end

        def to_a
          @rows
        end

        # Convert rows into an Array of Hashes keyed by column name.
        def hashes
          @rows.map do |row|
            h = {}
            @columns.each_with_index { |col, i| h[col] = row[i] }
            h
          end
        end
      end

      attr_reader :db_id, :changes, :total_changes, :last_insert_row_id
      attr_accessor :results_as_hash

      # Wrap bytes as an explicit SQLite BLOB bind parameter.
      def self.blob(bytes)
        Blob.new(bytes)
      end

      # Open a new deterministic in-memory SQLite 3 database via /dev/spock_sqlite.
      # When given a block, yields the Sqlite instance and ensures it is closed.
      def self.open(path: SQLITE_PATH, results_as_hash: false)
        file = File.open(path, "r+")
        file.sync = true
        db = new(io: file, owns_io: true, results_as_hash: results_as_hash)
        return db unless block_given?

        begin
          yield db
        ensure
          db.close
        end
      end

      # Open /dev/spock_sqlite if running inside spock-dst-wasm, or return nil natively.
      def self.try_open(path: SQLITE_PATH, results_as_hash: false, &block)
        open(path: path, results_as_hash: results_as_hash, &block)
      rescue Errno::ENOENT
        nil
      end

      def initialize(io: nil, reader: nil, writer: nil, owns_io: false, results_as_hash: false, open_db: true)
        @reader = reader || io
        @writer = writer || io
        raise ArgumentError, "Spock::Dst::Sqlite requires io: or reader:/writer:" unless @reader && @writer

        @owns_io = owns_io
        @results_as_hash = results_as_hash
        @closed = false
        @changes = 0
        @total_changes = 0
        @last_insert_row_id = 0
        @in_transaction = false
        @db_id = open_db ? rpc("op" => "open")["db"] : nil
      end

      def closed?
        @closed
      end

      def version
        r = rpc("op" => "version")
        r["version"]
      end

      def version_number
        r = rpc("op" => "version")
        r["version_number"].to_i
      end

      # Execute a single SQL statement with optional bind parameters and return a Result object.
      def query(sql, *params)
        ensure_open!
        binds = normalize_params(params)
        r = rpc("op" => "exec", "db" => @db_id, "sql" => sql.to_s, "params" => binds)
        update_meta(r)
        decoded_rows = (r["rows"] || []).map { |row| row.map { |cell| decode_value(cell) } }
        Result.new(
          columns: r["columns"] || [],
          types: r["types"] || [],
          rows: decoded_rows,
          changes: @changes,
          total_changes: @total_changes,
          last_insert_row_id: @last_insert_row_id,
          in_transaction: @in_transaction
        )
      end

      # Execute a single SQL statement and return rows (Arrays by default, or Hashes if results_as_hash).
      def execute(sql, *params)
        res = query(sql, *params)
        @results_as_hash ? res.hashes : res.rows
      end
      alias exec execute

      # Execute a query and return only the first row (or nil).
      def query_one(sql, *params)
        execute(sql, *params).first
      end
      alias get_first_row query_one

      # Execute a query and return the first column of the first row (or nil).
      def query_value(sql, *params)
        row = query(sql, *params).rows.first
        row ? row[0] : nil
      end
      alias get_first_value query_value

      # Execute a multi-statement SQL batch (ideal for schema setup / migrations).
      def execute_batch(sql)
        ensure_open!
        r = rpc("op" => "exec_batch", "db" => @db_id, "sql" => sql.to_s)
        update_meta(r)
        self
      end
      alias exec_batch execute_batch

      # Run a block inside a SQLite transaction (BEGIN / COMMIT, with automatic ROLLBACK on error).
      def transaction(mode = nil)
        raise ArgumentError, "Spock::Dst::Sqlite#transaction requires a block" unless block_given?

        begin_sql = mode ? "BEGIN #{mode.to_s.upcase} TRANSACTION" : "BEGIN TRANSACTION"
        execute(begin_sql)
        completed = false
        failed = false
        begin
          result = yield self
          completed = true
          execute("COMMIT")
          result
        rescue Exception => e # rubocop:disable Lint/RescueException
          failed = true
          begin
            execute("ROLLBACK") if in_transaction?
          rescue SqliteError
            nil
          end
          raise e
        ensure
          if !completed && !failed
            begin
              execute("COMMIT") if in_transaction?
            rescue SqliteError
              begin
                execute("ROLLBACK") if in_transaction?
              rescue SqliteError
                nil
              end
            end
          end
        end
      end

      def in_transaction?
        ensure_open!
        @in_transaction = rpc("op" => "in_transaction", "db" => @db_id)["in_transaction"] == true
      end

      # Register a deterministic scalar SQLite UDF backed by a pure SQL expression (?1..?N).
      def create_sql_function(name, argc, expr_sql)
        ensure_open!
        rpc(
          "op" => "create_sql_function",
          "db" => @db_id,
          "name" => name.to_s,
          "argc" => argc.to_i,
          "sql" => expr_sql.to_s
        )
        self
      end

      # Snapshot all open :memory: databases on the host (~0.05-0.2ms).
      def snapshot
        ensure_open!
        rpc("op" => "snapshot")
        self
      end

      # Restore all snapshotted :memory: databases on the host (~0.05-0.2ms).
      def restore
        ensure_open!
        rpc("op" => "restore")
        @in_transaction = false
        self
      end

      def close
        return if @closed

        begin
          rpc("op" => "close", "db" => @db_id) unless @db_id.nil?
        ensure
          @closed = true
          if @owns_io
            @writer.close if @writer.respond_to?(:close) && !@writer.closed?
            @reader.close if @reader != @writer && @reader.respond_to?(:close) && !@reader.closed?
          end
        end
      end

      private

      def ensure_open!
        raise SqliteError.new("SQLite database is closed", code: 21) if @closed
      end

      def rpc(payload)
        @writer.write(JSON.generate(payload) + "\n")
        @writer.flush if @writer.respond_to?(:flush)

        line = @reader.gets
        raise SqliteError.new("unexpected EOF from #{SQLITE_PATH}", code: 1) unless line

        resp = JSON.parse(line)
        unless resp["ok"] == true
          raise SqliteError.new(
            resp["error"] || "SQLite error",
            code: resp["code"] || 1,
            extended_code: resp["extended_code"]
          )
        end
        resp
      end

      def update_meta(resp)
        @changes = resp["changes"].to_i if resp.key?("changes")
        @total_changes = resp["total_changes"].to_i if resp.key?("total_changes")
        @last_insert_row_id = resp["last_insert_row_id"].to_i if resp.key?("last_insert_row_id")
        @in_transaction = resp["in_transaction"] == true if resp.key?("in_transaction")
      end

      def normalize_params(params)
        flat = params.length == 1 && params[0].is_a?(Array) ? params[0] : params
        flat.map { |v| encode_value(v) }
      end

      def encode_value(val)
        case val
        when nil, Integer, Float, TrueClass, FalseClass
          val
        when Blob
          { "__blob" => val.bytes.bytes }
        when String
          if val.encoding == Encoding::BINARY
            { "__blob" => val.bytes }
          else
            val
          end
        when Symbol
          val.to_s
        else
          val.to_s
        end
      end

      def decode_value(val)
        if val.is_a?(Hash) && val.key?("__blob")
          val["__blob"].pack("C*")
        else
          val
        end
      end
    end
  end
end
