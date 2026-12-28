# frozen_string_literal: true

require "spock/dst"
require_relative "../lib/dst_ledger"

BUGGY = ARGV.include?("--buggy")

# Boot once before warm_loop: open host control plane + deterministic SQLite 3,
# initialize schema & baseline rows, and save a named host snapshot of VFS + clocks.
ctl = Spock::Dst::Ctl.connect
db = Spock::Dst::Sqlite.open
DstLedger.bootstrap!(db)
ctl.snapshot_save("boot")

Spock::Dst.warm_loop(default_steps: 25) do |seed, steps, _faults|
  # Restore clean post-boot VFS + virtual clocks (including wall_offset_ns = 0);
  # spock-dst-wasm --warm automatically restored SQLite to its post-boot snapshot!
  ctl.snapshot_restore("boot")
  ctl.faults_clear
  ctl.trace_enable(%i[vfs clock faults])

  boot_mono_ms = ctl.time_now.mono_ms
  rng = Spock::Dst::Rng.from_seed(seed)
  out = Spock::Dst::Emitter.stdout
  ledger = DstLedger.new(db: db, ctl: ctl, boot_mono_ms: boot_mono_ms)

  out.init(ledger.snapshot)

  steps.times do
    st = ledger.snapshot
    alice = st["alice"]
    bob = st["bob"]
    held = st["held"]
    hold_exp = st["hold_expires_ms"]
    cur_ms = st["now_ms"]

    # Build list of enabled actions so every step exercises a real state transition (0 stutters).
    choices = [:tick, :power_loss]
    choices << :transfer_ab if alice >= 1
    choices << :transfer_ba if bob >= 1
    choices << :concurrent_debit if alice >= 2
    choices << :place_hold if held == 0 && alice >= 1
    choices << :expire_hold if held > 0 && cur_ms >= hold_exp
    choices << :faulted_transfer if alice >= 1

    action = rng.sample(choices)

    case action
    when :transfer_ab
      amt = rng.rand(1..[2, alice].min)
      ledger.transfer(0, amt)
      out.step("State::transfer", [0, amt], ledger.snapshot)

    when :transfer_ba
      amt = rng.rand(1..[2, bob].min)
      ledger.transfer(1, amt)
      out.step("State::transfer", [1, amt], ledger.snapshot)

    when :concurrent_debit
      a = rng.rand(1..2)
      b = rng.rand(1..2)
      order = ledger.concurrent_debit(a, b, rng: rng, buggy: BUGGY)
      out.step("State::concurrent_debit", [a, b, order], ledger.snapshot)

    when :place_hold
      amt = rng.rand(1..[2, alice].min)
      ledger.place_hold(amt)
      out.step("State::place_hold", [amt], ledger.snapshot)

    when :expire_hold
      ledger.expire_hold
      out.step0("State::expire_hold", ledger.snapshot)

    when :tick
      dt = rng.sample([500, 1000])
      # Inject backward or forward NTP wall-clock jumps to verify monotonic clock isolation!
      skew = rng.sample([-30_000, -5_000, 15_000, 60_000])
      ledger.tick(dt, wall_skew_ms: skew)
      out.step("State::tick", [dt], ledger.snapshot)

    when :power_loss
      ledger.power_loss_recover
      out.step0("State::power_loss_recover", ledger.snapshot)

    when :faulted_transfer
      amt = rng.rand(1..[2, alice].min)
      ledger.faulted_transfer(amt)
      out.step0("State::faulted_transfer", ledger.snapshot)
    end
  end

  out.flush
end
