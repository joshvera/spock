// Command dst_wal is a WASI (GOOS=wasip1 GOARCH=wasm) deterministic simulation
// harness exercising the Go WAL implementation against spock-dst-wasm's
// /dev/spock_ctl control plane via spocktest/dst.
//
// Faults exercised on every run:
//   - VFS power-loss crashes (dst.Ctl.VFSPowerLoss)
//   - VFS torn writes (dst.Ctl.VFSInjectTornWrite)
//   - VFS disk quota exhaustion / ENOSPC (dst.Ctl.VFSSetMaxBytes + VFSStats)
//   - Silent on-disk bit-rot + mid-run snapshots (VFSCorruptFile + SnapshotSave/Restore)
//   - NTP backward wall-clock jumps vs monotonic clock (TimeAdvanceMs + TimeJumpWallMs)
//   - Programmable spy injection (dst.Spy[dstwal.Record, error])
//   - Host trace recording (TraceEnable + TraceRead)
package main

import (
	"errors"
	"fmt"
	"os"

	"github.com/leostera/spock/plugins/go/spocktest/dst"
	dstwal "github.com/leostera/spock/plugins/go/spocktest/examples/dst_wal"
)

const walPath = "/wal.log"

var errSpyBlocked = errors.New("spy: simulated transient write rejection")

type walState struct {
	Committed      int `json:"committed"`
	LastTS         int `json:"last_ts"`
	Crashes        int `json:"crashes"`
	TornRecovered  int `json:"torn_recovered"`
	ENOSPCRejected int `json:"enospc_rejected"`
	NTPJumps       int `json:"ntp_jumps"`
	BitrotDetected int `json:"bitrot_detected"`
	SpyBlocked     int `json:"spy_blocked"`
}

func fatal(format string, args ...any) {
	fmt.Fprintf(os.Stderr, "dst_wal: "+format+"\n", args...)
	os.Exit(1)
}

func main() {
	bugNoFsync := false
	bugWallClock := false
	for _, arg := range os.Args[1:] {
		switch arg {
		case "--bug-no-fsync":
			bugNoFsync = true
		case "--bug-wall-clock":
			bugWallClock = true
		}
	}

	rng := dst.NewRngFromEnv()
	steps := dst.EnvSteps(30)
	_ = dst.EnvFaults()

	ctl, err := dst.Connect()
	if err != nil {
		fatal("connect /dev/spock_ctl: %v", err)
	}
	defer ctl.Close()

	if err := ctl.TraceEnable("vfs", "clock", "faults", "snapshot"); err != nil {
		fatal("trace.enable: %v", err)
	}

	bootTime, err := ctl.TimeNow()
	if err != nil {
		fatal("time.now: %v", err)
	}
	bootMonoMS := bootTime.MonoMS
	bootWallMS := bootTime.WallMS

	fsyncEnabled := !bugNoFsync
	wal, count, _, err := dstwal.Open(walPath, fsyncEnabled)
	if err != nil {
		fatal("open wal: %v", err)
	}
	defer func() {
		if wal != nil {
			_ = wal.Close()
		}
	}()

	appendSpy := dst.NewSpy[dstwal.Record, error]()

	out := dst.StdoutEmitter()
	defer out.Flush()

	st := walState{Committed: count}
	if err := out.Init(st); err != nil {
		fatal("emit init: %v", err)
	}

	seq := uint64(0)

	reopenWAL := func() (int, error) {
		if wal != nil {
			_ = wal.Close()
		}
		w, recoveredCount, _, err := dstwal.Open(walPath, fsyncEnabled)
		if err != nil {
			return 0, err
		}
		wal = w
		return recoveredCount, nil
	}

	doAppendOK := func() {
		dt := rng.Intn(5) + 1
		if _, err := ctl.TimeAdvanceMs(uint64(dt) * 1000); err != nil {
			fatal("time.advance_ms: %v", err)
		}
		now, err := ctl.TimeNow()
		if err != nil {
			fatal("time.now: %v", err)
		}

		var ts int64
		if bugWallClock {
			// Buggy: derives monotonically-required record timestamp from wall clock,
			// which can jump backward on NTP skew.
			ts = (int64(now.WallMS) - int64(bootWallMS)) / 1000
		} else {
			ts = int64((now.MonoMS - bootMonoMS) / 1000)
		}

		seq++
		rec := dstwal.Record{
			Seq:     seq,
			TS:      ts,
			Payload: []byte(fmt.Sprintf("seq=%d", seq)),
		}
		if err := appendSpy.Invoke(rec, wal.Append); err != nil {
			fatal("append_ok failed unexpectedly: %v", err)
		}
		st.Committed++
		st.LastTS = int(ts)
		if err := out.Step("WalState::append_ok", []any{dt}, st); err != nil {
			fatal("emit append_ok: %v", err)
		}
	}

	for step := 0; step < steps; step++ {
		choice := rng.Intn(7)
		if choice == 6 && st.Committed == 0 {
			// Need at least one durable record before injecting bit-rot.
			choice = 0
		}

		switch choice {
		case 0:
			doAppendOK()

		case 1:
			// Inject virtual disk quota (ENOSPC), verify append fails cleanly, then clear quota.
			beforeStats, err := ctl.VFSStats()
			if err != nil {
				fatal("vfs.stats before enospc: %v", err)
			}
			quota := wal.Size() + 8
			if err := ctl.VFSSetMaxBytes(dst.Uint64Ptr(quota)); err != nil {
				fatal("vfs.set_max_bytes: %v", err)
			}
			rec := dstwal.Record{Seq: seq + 1, TS: int64(st.LastTS), Payload: []byte("quota-exceeded-payload")}
			appendErr := appendSpy.Invoke(rec, wal.Append)
			_ = ctl.VFSSetMaxBytes(nil)
			if appendErr == nil {
				fatal("expected ENOSPC error under tight quota")
			}
			afterStats, err := ctl.VFSStats()
			if err != nil {
				fatal("vfs.stats after enospc: %v", err)
			}
			if afterStats.ENOSPC <= beforeStats.ENOSPC {
				fatal("expected VFS ENOSPC counter to increase")
			}
			recovered, _, err := wal.Recover()
			if err != nil {
				fatal("recover after enospc: %v", err)
			}
			st.Committed = recovered
			st.ENOSPCRejected++
			if err := out.Step0("WalState::append_enospc", st); err != nil {
				fatal("emit append_enospc: %v", err)
			}

		case 2:
			// Inject a torn write (partial header bytes + EIO) and verify recovery truncates tail.
			if err := ctl.VFSInjectTornWrite(10); err != nil {
				fatal("vfs.inject_torn_write: %v", err)
			}
			rec := dstwal.Record{Seq: seq + 1, TS: int64(st.LastTS), Payload: []byte("torn-payload")}
			if err := appendSpy.Invoke(rec, wal.Append); err == nil {
				fatal("expected EIO on torn write")
			}
			recovered, _, err := wal.Recover()
			if err != nil {
				fatal("recover after torn write: %v", err)
			}
			st.Committed = recovered
			st.TornRecovered++
			if err := out.Step0("WalState::append_torn_recover", st); err != nil {
				fatal("emit append_torn_recover: %v", err)
			}

		case 3:
			// Program the in-process Spy to reject a single write before hitting VFS.
			appendSpy.Return(errSpyBlocked)
			rec := dstwal.Record{Seq: seq + 1, TS: int64(st.LastTS), Payload: []byte("spy-blocked")}
			if err := appendSpy.Invoke(rec, wal.Append); !errors.Is(err, errSpyBlocked) {
				fatal("expected errSpyBlocked from Spy, got: %v", err)
			}
			st.SpyBlocked++
			if err := out.Step0("WalState::append_spy_blocked", st); err != nil {
				fatal("emit append_spy_blocked: %v", err)
			}

		case 4:
			// Simulate sudden power loss: unsynced VFS writes vanish; durable fsync'd writes survive.
			if _, err := ctl.VFSPowerLoss(); err != nil {
				fatal("vfs.power_loss: %v", err)
			}
			recovered, err := reopenWAL()
			if err != nil {
				fatal("reopen after power loss: %v", err)
			}
			st.Committed = recovered
			st.Crashes++
			if err := out.Step0("WalState::power_loss_recover", st); err != nil {
				fatal("emit power_loss_recover: %v", err)
			}

		case 5:
			// Inject backward NTP wall-clock jump (monotonic clock remains untouched).
			if _, err := ctl.TimeJumpWallMs(-30_000); err != nil {
				fatal("time.jump_wall_ms: %v", err)
			}
			st.NTPJumps++
			if err := out.Step0("WalState::clock_ntp_jump", st); err != nil {
				fatal("emit clock_ntp_jump: %v", err)
			}

		case 6:
			// Mid-run host snapshot + silent on-disk bit-rot detection + snapshot restore.
			if err := ctl.SnapshotSave("clean"); err != nil {
				fatal("snapshot.save: %v", err)
			}
			changed, err := ctl.VFSCorruptFile(walPath, 8, 0xFF)
			if err != nil {
				fatal("vfs.corrupt_file: %v", err)
			}
			if !changed {
				fatal("expected VFSCorruptFile to modify %s", walPath)
			}
			if _, err := wal.VerifyAll(); !errors.Is(err, dstwal.ErrBitRot) {
				fatal("expected ErrBitRot after silent corruption, got: %v", err)
			}
			if err := ctl.SnapshotRestore("clean"); err != nil {
				fatal("snapshot.restore: %v", err)
			}
			recovered, err := reopenWAL()
			if err != nil {
				fatal("reopen after snapshot restore: %v", err)
			}
			if _, err := wal.VerifyAll(); err != nil {
				fatal("VerifyAll after snapshot restore failed: %v", err)
			}
			st.Committed = recovered
			st.BitrotDetected++
			if err := out.Step0("WalState::bitrot_and_restore", st); err != nil {
				fatal("emit bitrot_and_restore: %v", err)
			}
		}
	}

	// Sanity-check host trace capture & spy call audit before exit.
	if events, err := ctl.TraceRead(""); err != nil || len(events) == 0 {
		fatal("expected host trace events, got len=%d err=%v", len(events), err)
	}
	if appendSpy.CallCount() == 0 {
		fatal("expected appendSpy to record invocations")
	}
	if err := ctl.FaultsClear(); err != nil {
		fatal("faults.clear: %v", err)
	}
}
