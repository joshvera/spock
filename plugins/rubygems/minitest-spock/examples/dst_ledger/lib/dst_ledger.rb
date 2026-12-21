# frozen_string_literal: true

require "spock/dst"

# Durable Transactional Ledger exercising the full Ruby DST stack:
#   - Spock::Dst::Sqlite  (real deterministic host SQLite 3 with transactions & snapshots)
#   - Spock::Dst::Ctl     (VFS power loss, EIO write faults, virtual monotonic & wall clocks)
#   - Spock::Dst::Spy     (programmable block-scoped method spy with auto-restore)
#   - Spock::Dst::Barrier (deterministic Ruby Fiber race barrier)
class DstLedger
  INITIAL_BALANCE = 10
  HOLD_TTL_MS = 1000
  WAL_PATH = "/tmp/dst_ledger.wal"

  # Lightweight audit notifier (spied on in DST to inject transient failures).
  class Notifier
    attr_reader :events

    def initialize
      @events = []
    end

    def emit(kind, amount: 0)
      @events << { kind: kind, amount: amount }
      :ok
    end
  end

  attr_reader :db, :ctl, :notifier

  # One-time post-boot schema + baseline account initialization (snapshotted by --warm).
  def self.bootstrap!(db, wal_path: WAL_PATH)
    db.execute_batch(<<~SQL)
      CREATE TABLE IF NOT EXISTS accounts (
        id TEXT PRIMARY KEY,
        balance INTEGER NOT NULL CHECK (balance >= 0)
      );
      CREATE TABLE IF NOT EXISTS holds (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        amount INTEGER NOT NULL CHECK (amount >= 0),
        expires_mono_ms INTEGER NOT NULL CHECK (expires_mono_ms >= 0)
      );
      CREATE TABLE IF NOT EXISTS ledger_meta (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        wal_entries INTEGER NOT NULL,
        crashes INTEGER NOT NULL,
        rollbacks INTEGER NOT NULL
      );
      DELETE FROM accounts;
      DELETE FROM holds;
      DELETE FROM ledger_meta;
      INSERT INTO accounts (id, balance) VALUES ('alice', #{INITIAL_BALANCE}), ('bob', #{INITIAL_BALANCE});
      INSERT INTO holds (id, amount, expires_mono_ms) VALUES (1, 0, 0);
      INSERT INTO ledger_meta (id, wal_entries, crashes, rollbacks) VALUES (1, 0, 0, 0);
    SQL

    File.open(wal_path, "w") do |f|
      f.sync = true
      f.fsync
    end
  end

  def initialize(db:, ctl:, boot_mono_ms:, notifier: Notifier.new, wal_path: WAL_PATH)
    @db = db
    @ctl = ctl
    @boot_mono_ms = boot_mono_ms
    @notifier = notifier
    @wal_path = wal_path
  end

  def now_ms
    @ctl.time_now.mono_ms - @boot_mono_ms
  end

  def snapshot
    alice = @db.query_value("SELECT balance FROM accounts WHERE id = 'alice'").to_i
    bob = @db.query_value("SELECT balance FROM accounts WHERE id = 'bob'").to_i
    held, hold_expires = @db.query_one("SELECT amount, expires_mono_ms FROM holds WHERE id = 1")
    wal_entries, crashes, rollbacks = @db.query_one(
      "SELECT wal_entries, crashes, rollbacks FROM ledger_meta WHERE id = 1"
    )
    {
      "alice" => alice,
      "bob" => bob,
      "held" => held.to_i,
      "hold_expires_ms" => hold_expires.to_i,
      "now_ms" => now_ms,
      "wal_entries" => wal_entries.to_i,
      "crashes" => crashes.to_i,
      "rollbacks" => rollbacks.to_i
    }
  end

  def balance(account_id)
    @db.query_value("SELECT balance FROM accounts WHERE id = ?", account_id).to_i
  end

  # Atomic transfer between Alice (0) and Bob (1) backed by SQLite + fsynced WAL.
  def transfer(from_idx, amount)
    from_id = from_idx == 0 ? "alice" : "bob"
    to_id = from_idx == 0 ? "bob" : "alice"

    @db.transaction do
      src = balance(from_id)
      return false if src < amount

      @db.execute("UPDATE accounts SET balance = balance - ? WHERE id = ?", amount, from_id)
      @db.execute("UPDATE accounts SET balance = balance + ? WHERE id = ?", amount, to_id)
      @db.execute("UPDATE ledger_meta SET wal_entries = wal_entries + 1 WHERE id = 1")
      append_wal_synced!("transfer:#{from_id}->#{to_id}:#{amount}")
    end

    @notifier.emit(:transfer, amount: amount)
    true
  end

  # Two concurrent Ruby Fibers racing to debit Alice -> Bob via Spock::Dst::Barrier.
  #
  # In fixed mode: each fiber checks and debits atomically inside a SQLite transaction.
  # In buggy mode (--buggy): classic TOCTOU check-then-act across the barrier causes a
  # lost update (breaks balance conservation and diverges from the formal spec).
  #
  # Returns the deterministic release order: 0 if fiber :f1 ran first, 1 if :f2 ran first.
  def concurrent_debit(amt_a, amt_b, rng:, buggy: false)
    barrier = Spock::Dst::Barrier.new(2, rng: rng)

    if buggy
      # BUG: both fibers read Alice's balance BEFORE the barrier and write stale values AFTER!
      barrier.spawn(:f1) do |b|
        alice_before = balance("alice")
        b.arrive(:after_read)
        if alice_before >= amt_a
          @db.transaction do
            @db.execute("UPDATE accounts SET balance = ? WHERE id = 'alice'", alice_before - amt_a)
            @db.execute("UPDATE accounts SET balance = balance + ? WHERE id = 'bob'", amt_a)
            @db.execute("UPDATE ledger_meta SET wal_entries = wal_entries + 1 WHERE id = 1")
            append_wal_synced!("concurrent_buggy:f1:#{amt_a}")
          end
        end
      end

      barrier.spawn(:f2) do |b|
        alice_before = balance("alice")
        b.arrive(:after_read)
        if alice_before >= amt_b
          @db.transaction do
            @db.execute("UPDATE accounts SET balance = ? WHERE id = 'alice'", alice_before - amt_b)
            @db.execute("UPDATE accounts SET balance = balance + ? WHERE id = 'bob'", amt_b)
            @db.execute("UPDATE ledger_meta SET wal_entries = wal_entries + 1 WHERE id = 1")
            append_wal_synced!("concurrent_buggy:f2:#{amt_b}")
          end
        end
      end

      barrier.run
      released = barrier.release_order(:after_read)
      released.first == :f1 ? 0 : 1
    else
      # FIXED: fibers synchronize at the barrier, then each debits atomically.
      barrier.spawn(:f1) do |b|
        b.arrive(:ready)
        transfer(0, amt_a)
      end

      barrier.spawn(:f2) do |b|
        b.arrive(:ready)
        transfer(0, amt_b)
      end

      barrier.run
      released = barrier.release_order(:ready)
      released.first == :f1 ? 0 : 1
    end
  end

  # Place a monotonic-clock-bounded hold on Alice's funds.
  def place_hold(amount, ttl_ms: HOLD_TTL_MS)
    expires = now_ms + ttl_ms
    @db.transaction do
      held = @db.query_value("SELECT amount FROM holds WHERE id = 1").to_i
      src = balance("alice")
      return false if held > 0 || src < amount

      @db.execute("UPDATE accounts SET balance = balance - ? WHERE id = 'alice'", amount)
      @db.execute("UPDATE holds SET amount = ?, expires_mono_ms = ? WHERE id = 1", amount, expires)
      @db.execute("UPDATE ledger_meta SET wal_entries = wal_entries + 1 WHERE id = 1")
      append_wal_synced!("hold:#{amount}:exp=#{expires}")
    end
    @notifier.emit(:hold, amount: amount)
    true
  end

  # Expire a hold once the monotonic clock reaches expires_mono_ms (immune to NTP wall skew!).
  def expire_hold
    cur = now_ms
    @db.transaction do
      held, exp = @db.query_one("SELECT amount, expires_mono_ms FROM holds WHERE id = 1")
      return false if held.to_i <= 0 || cur < exp.to_i

      @db.execute("UPDATE accounts SET balance = balance + ? WHERE id = 'alice'", held.to_i)
      @db.execute("UPDATE holds SET amount = 0, expires_mono_ms = 0 WHERE id = 1")
      @db.execute("UPDATE ledger_meta SET wal_entries = wal_entries + 1 WHERE id = 1")
      append_wal_synced!("expire:#{held}")
    end
    @notifier.emit(:expire_hold, amount: 0)
    true
  end

  # Advance virtual monotonic clock by dt_ms AND inject an NTP wall-clock jump (positive or negative).
  def tick(dt_ms, wall_skew_ms: 0)
    @ctl.time_advance_ms(dt_ms)
    @ctl.time_jump_wall_ms(wall_skew_ms) unless wall_skew_ms == 0
  end

  # Write an unsynced dirty record to the WAL, trigger host VFS power loss, and verify
  # the durable fsynced WAL still matches SQLite's committed wal_entries count.
  def power_loss_recover
    File.open(@wal_path, "a") do |f|
      f.sync = true
      f.write("UNSYNCED_DIRTY_FRAME\n")
      # Intentionally NO fsync — must vanish on power loss!
    end

    @ctl.vfs_power_loss

    durable_lines = File.exist?(@wal_path) ? File.read(@wal_path).lines.length : 0
    expected_entries = @db.query_value("SELECT wal_entries FROM ledger_meta WHERE id = 1").to_i
    if durable_lines != expected_entries
      raise "WAL durability mismatch after power loss: wal=#{durable_lines}, db=#{expected_entries}"
    end

    @db.execute("UPDATE ledger_meta SET crashes = crashes + 1 WHERE id = 1")
    true
  end

  # Inject a real host VFS EIO on the WAL write AND a Spy-injected transient notifier error.
  # The SQLite transaction MUST roll back atomically leaving balances and wal_entries intact.
  def faulted_transfer(amount)
    rolled_back = false
    @ctl.vfs_inject_write_err(0)

    begin
      transfer(0, amount)
    rescue Errno::EIO
      rolled_back = true
    end

    raise "expected Errno::EIO from vfs_inject_write_err" unless rolled_back

    # Exercise Spock::Dst::Spy with programmable fault sequence + automatic restore.
    Spock::Dst::Spy.on(@notifier, :emit) do |spy|
      spy.sequence([:raise, IOError, "transient webhook timeout"], :call_through)

      begin
        @notifier.emit(:rollback, amount: amount)
      rescue IOError
        # Retry succeeds via :call_through
        @notifier.emit(:rollback_retry, amount: amount)
      end

      raise "expected 2 spy calls, got #{spy.call_count}" unless spy.call_count == 2
    end

    @db.execute("UPDATE ledger_meta SET rollbacks = rollbacks + 1 WHERE id = 1")
    true
  end

  private

  def append_wal_synced!(entry)
    File.open(@wal_path, "a") do |f|
      f.sync = true
      f.write("#{entry}\n")
      f.fsync
    end
  end
end
