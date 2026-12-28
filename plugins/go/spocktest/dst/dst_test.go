package dst_test

import (
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"reflect"
	"strings"
	"sync"
	"testing"

	"github.com/leostera/spock/plugins/go/spocktest/dst"
)

func TestEnvHelpers(t *testing.T) {
	t.Setenv("SPOCK_SEED", "")
	t.Setenv("SPOCK_STEPS", "")
	t.Setenv("SPOCK_FAULTS", "")

	if got := dst.EnvSeed(); got != 0 {
		t.Fatalf("EnvSeed() unset = %d, want 0", got)
	}
	if got := dst.EnvSteps(42); got != 42 {
		t.Fatalf("EnvSteps(42) unset = %d, want 42", got)
	}
	if got := dst.EnvFaults(); len(got) != 0 {
		t.Fatalf("EnvFaults() unset = %v, want empty map", got)
	}

	t.Setenv("SPOCK_SEED", "18446744073709551615")
	t.Setenv("SPOCK_STEPS", "75")
	t.Setenv("SPOCK_FAULTS", `{"drop":20,"crash":15,"mode":"chaos"}`)

	if got := dst.EnvSeed(); got != ^uint64(0) {
		t.Fatalf("EnvSeed() = %d, want max uint64", got)
	}
	if got := dst.EnvSteps(10); got != 75 {
		t.Fatalf("EnvSteps(10) = %d, want 75", got)
	}
	faults := dst.EnvFaults()
	if got := dst.FaultInt(faults, "drop", 0); got != 20 {
		t.Fatalf("FaultInt(drop) = %d, want 20", got)
	}
	if got := dst.FaultInt(faults, "crash", 0); got != 15 {
		t.Fatalf("FaultInt(crash) = %d, want 15", got)
	}
	if got := dst.FaultInt(faults, "missing", 9); got != 9 {
		t.Fatalf("FaultInt(missing) = %d, want 9", got)
	}
	if got := dst.FaultInt(faults, "mode", 7); got != 7 {
		t.Fatalf("FaultInt(mode) = %d, want 7", got)
	}

	t.Setenv("SPOCK_SEED", "not-a-number")
	t.Setenv("SPOCK_STEPS", "-5")
	t.Setenv("SPOCK_FAULTS", "[1,2,3]")

	if got := dst.EnvSeed(); got != 0 {
		t.Fatalf("EnvSeed() invalid = %d, want 0", got)
	}
	if got := dst.EnvSteps(33); got != 33 {
		t.Fatalf("EnvSteps(33) negative = %d, want 33", got)
	}
	if got := dst.EnvFaults(); got == nil || len(got) != 0 {
		t.Fatalf("EnvFaults() non-object = %#v, want empty non-nil map", got)
	}
}

func TestRngDeterminismAndParity(t *testing.T) {
	// Verify bit-for-bit SplitMix64 parity with spock_trace::dst::Rng(seed=0):
	// state0 = 0 ^ 0x9e3779b97f4a7c15
	// state1 = state0 + 0x9e3779b97f4a7c15 = 0x3c6ef372fe94f82a
	r1 := dst.NewRng(0)
	r2 := dst.NewRng(0)
	for i := 0; i < 16; i++ {
		a, b := r1.Uint64(), r2.Uint64()
		if a != b {
			t.Fatalf("step %d: %d != %d", i, a, b)
		}
	}

	// Verify exact first output for seed=42 via manual SplitMix64 calculation.
	state := uint64(42) ^ 0x9e3779b97f4a7c15
	state += 0x9e3779b97f4a7c15
	z := state
	z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9
	z = (z ^ (z >> 27)) * 0x94d049bb133111eb
	wantFirst := z ^ (z >> 31)

	r42 := dst.NewRng(42)
	if got := r42.Uint64(); got != wantFirst {
		t.Fatalf("NewRng(42).Uint64() = %#x, want %#x", got, wantFirst)
	}

	if got := r42.Intn(0); got != 0 {
		t.Fatalf("Intn(0) = %d, want 0", got)
	}
	if got := r42.Intn(-10); got != 0 {
		t.Fatalf("Intn(-10) = %d, want 0", got)
	}
	for i := 0; i < 100; i++ {
		v := r42.Intn(7)
		if v < 0 || v >= 7 {
			t.Fatalf("Intn(7) out of range: %d", v)
		}
	}

	if r42.ChancePct(0) {
		t.Fatal("ChancePct(0) returned true")
	}
	if !r42.ChancePct(100) {
		t.Fatal("ChancePct(100) returned false")
	}

	// Shuffle determinism and permutation preservation.
	a := []int{0, 1, 2, 3, 4, 5, 6, 7}
	b := []int{0, 1, 2, 3, 4, 5, 6, 7}
	dst.NewRng(99).Shuffle(len(a), func(i, j int) { a[i], a[j] = a[j], a[i] })
	dst.ShuffleSlice(dst.NewRng(99), b)
	if !reflect.DeepEqual(a, b) {
		t.Fatalf("Shuffle vs ShuffleSlice mismatch: %v vs %v", a, b)
	}

	if _, ok := dst.Choose(r42, []string(nil)); ok {
		t.Fatal("Choose on empty slice returned ok=true")
	}
	picked, ok := dst.Choose(r42, []string{"x", "y", "z"})
	if !ok || (picked != "x" && picked != "y" && picked != "z") {
		t.Fatalf("Choose returned %q, %v", picked, ok)
	}
}

func TestEmitter(t *testing.T) {
	var buf bytes.Buffer
	em := dst.NewEmitter(&buf)

	type st struct {
		Count int `json:"count"`
	}
	if err := em.Init(st{Count: 0}); err != nil {
		t.Fatalf("Init: %v", err)
	}
	if err := em.Step("State::inc", []any{2}, st{Count: 2}); err != nil {
		t.Fatalf("Step: %v", err)
	}
	if err := em.Step("State::noop", nil, st{Count: 2}); err != nil {
		t.Fatalf("Step nil args: %v", err)
	}
	if err := em.Step0("State::reset", st{Count: 0}); err != nil {
		t.Fatalf("Step0: %v", err)
	}
	if err := em.Flush(); err != nil {
		t.Fatalf("Flush: %v", err)
	}
	if em.Err() != nil {
		t.Fatalf("unexpected Err(): %v", em.Err())
	}

	lines := strings.Split(strings.TrimSpace(buf.String()), "\n")
	if len(lines) != 4 {
		t.Fatalf("got %d lines, want 4:\n%s", len(lines), buf.String())
	}
	want := []string{
		`{"state":{"count":0}}`,
		`{"action":"State::inc","args":[2],"state":{"count":2}}`,
		`{"action":"State::noop","args":[],"state":{"count":2}}`,
		`{"action":"State::reset","args":[],"state":{"count":0}}`,
	}
	for i := range want {
		if lines[i] != want[i] {
			t.Fatalf("line %d:\n got: %s\nwant: %s", i, lines[i], want[i])
		}
	}

	// Error cases.
	bad := dst.NewEmitter(&bytes.Buffer{})
	if err := bad.Init(nil); err == nil {
		t.Fatal("Init(nil) should fail")
	}
	if err := bad.Init([]int{1, 2}); err == nil {
		t.Fatal("Init(slice) should fail")
	}
	if err := bad.Step("", nil, st{}); err == nil {
		t.Fatal("Step empty action should fail")
	}
	if bad.Err() == nil {
		t.Fatal("expected sticky Err() after failures")
	}
}

func TestSpy(t *testing.T) {
	spy := dst.NewSpy[string, int]()
	realFn := func(s string) int { return len(s) }

	// Default behavior: call through.
	if got := spy.Invoke("abc", realFn); got != 3 {
		t.Fatalf("default Invoke = %d, want 3", got)
	}

	// Fluent chaining: CallThrough + Return + Sequence.
	spy.CallThrough().
		Return(99).
		Sequence(dst.Return(42), dst.CallThrough[int]())

	wantResults := []int{2, 99, 42, 5, 1}
	inputs := []string{"hi", "ignored", "also-ignored", "hello", "z"}
	for i, in := range inputs {
		if got := spy.Invoke(in, realFn); got != wantResults[i] {
			t.Fatalf("call %d (%q): got %d, want %d", i, in, got, wantResults[i])
		}
	}

	wantCalls := []string{"abc", "hi", "ignored", "also-ignored", "hello", "z"}
	calls := spy.Calls()
	if !reflect.DeepEqual(calls, wantCalls) {
		t.Fatalf("Calls() = %v, want %v", calls, wantCalls)
	}
	if spy.CallCount() != len(wantCalls) {
		t.Fatalf("CallCount() = %d, want %d", spy.CallCount(), len(wantCalls))
	}

	// Defensive copy check.
	calls[0] = "mutated"
	if spy.Calls()[0] != "abc" {
		t.Fatal("Calls() did not return a defensive copy")
	}

	// Re-entrant Invoke must not deadlock.
	reentrant := dst.NewSpy[int, int]()
	got := reentrant.Invoke(1, func(n int) int {
		if n == 1 {
			return reentrant.Invoke(2, func(m int) int { return m * 10 })
		}
		return n
	})
	if got != 20 || reentrant.CallCount() != 2 {
		t.Fatalf("reentrant got=%d count=%d", got, reentrant.CallCount())
	}

	// Concurrent safety.
	conc := dst.NewSpy[int, int]()
	var wg sync.WaitGroup
	for g := 0; g < 8; g++ {
		wg.Add(1)
		go func(id int) {
			defer wg.Done()
			for i := 0; i < 20; i++ {
				_ = conc.Invoke(id*100+i, func(x int) int { return x })
			}
		}(g)
	}
	wg.Wait()
	if conc.CallCount() != 160 {
		t.Fatalf("concurrent CallCount() = %d, want 160", conc.CallCount())
	}

	spy.ClearBehaviors()
	spy.Reset()
	if spy.CallCount() != 0 || spy.Calls() != nil {
		t.Fatalf("Reset did not clear calls: %v", spy.Calls())
	}
}

// fakeCtlDevice mimics /dev/spock_ctl's synchronous JSON-lines request/response behavior.
type fakeCtlDevice struct {
	mu       sync.Mutex
	inBuf    bytes.Buffer
	outBuf   bytes.Buffer
	requests []map[string]any
	handler  func(req map[string]any) map[string]any
	closed   bool
}

func (d *fakeCtlDevice) Write(p []byte) (int, error) {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.inBuf.Write(p)
	for {
		line, err := d.inBuf.ReadBytes('\n')
		if err != nil {
			// Put partial line back.
			d.inBuf.Write(line)
			break
		}
		var req map[string]any
		if err := json.Unmarshal(bytes.TrimSpace(line), &req); err != nil {
			d.outBuf.WriteString(`{"ok":false,"error":"invalid json"}` + "\n")
			continue
		}
		d.requests = append(d.requests, req)
		resp := d.handler(req)
		b, _ := json.Marshal(resp)
		d.outBuf.Write(b)
		d.outBuf.WriteByte('\n')
	}
	return len(p), nil
}

func (d *fakeCtlDevice) Read(p []byte) (int, error) {
	d.mu.Lock()
	defer d.mu.Unlock()
	if d.outBuf.Len() == 0 {
		return 0, io.EOF
	}
	return d.outBuf.Read(p)
}

func (d *fakeCtlDevice) Close() error {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.closed = true
	return nil
}

func TestCtlProtocolAllOperations(t *testing.T) {
	dev := &fakeCtlDevice{
		handler: func(req map[string]any) map[string]any {
			switch req["op"] {
			case "ping":
				return map[string]any{"ok": true, "host": "spock-dst-wasm", "version": "0.17.0"}
			case "vfs.power_loss":
				return map[string]any{"ok": true, "power_losses": 3}
			case "vfs.inject_write_err", "vfs.inject_torn_write", "vfs.set_max_bytes",
				"net.partition", "net.heal", "net.set_faults", "faults.clear",
				"trace.enable", "trace.disable":
				return map[string]any{"ok": true}
			case "vfs.corrupt_file":
				return map[string]any{"ok": true, "changed": true}
			case "vfs.stats":
				return map[string]any{
					"ok": true, "writes": 10, "reads": 5, "syncs": 4,
					"ioerrs": 1, "enospc": 2, "torn_writes": 1,
					"power_losses": 3, "corrupts": 1, "total_bytes": 512, "dirty_files": 1,
				}
			case "time.now":
				return map[string]any{
					"ok": true, "wall_ns": 1735689601000000000, "wall_ms": 1735689601000,
					"mono_ns": 1000000000, "mono_ms": 1000, "warped_ms": 500,
				}
			case "time.advance_ms":
				return map[string]any{"ok": true, "wall_ms": 1735689661000, "mono_ms": 61000}
			case "time.jump_wall_ms":
				return map[string]any{"ok": true, "wall_ms": 1735689601000, "mono_ms": 61000}
			case "net.stats":
				return map[string]any{"ok": true, "sent": 8, "dropped": 2, "duplicated": 1, "delivered": 7}
			case "faults.chaos":
				return map[string]any{"ok": true, "intensity": "medium", "vfs_write_err_pct": 12, "net_drop_pct": 12}
			case "trace.read":
				return map[string]any{
					"ok": true,
					"events": []map[string]any{
						{"channel": "vfs", "at_ms": 100, "event": map[string]any{"op": "power_loss"}},
					},
				}
			case "snapshot.save":
				return map[string]any{"ok": true, "name": req["name"]}
			case "snapshot.restore":
				if req["name"] == "missing" {
					return map[string]any{"ok": false, "error": "unknown snapshot: missing"}
				}
				return map[string]any{"ok": true, "name": req["name"]}
			default:
				return map[string]any{"ok": false, "error": "unknown op"}
			}
		},
	}

	ctl := dst.NewCtl(dev)

	if pong, err := ctl.Ping(); err != nil || pong["host"] != "spock-dst-wasm" {
		t.Fatalf("Ping() = %v, %v", pong, err)
	}
	if n, err := ctl.VFSPowerLoss(); err != nil || n != 3 {
		t.Fatalf("VFSPowerLoss() = %d, %v", n, err)
	}
	if err := ctl.VFSInjectWriteErr(2); err != nil {
		t.Fatalf("VFSInjectWriteErr: %v", err)
	}
	if err := ctl.VFSInjectTornWrite(7); err != nil {
		t.Fatalf("VFSInjectTornWrite: %v", err)
	}
	if err := ctl.VFSSetMaxBytes(dst.Uint64Ptr(1024)); err != nil {
		t.Fatalf("VFSSetMaxBytes(1024): %v", err)
	}
	if err := ctl.VFSSetMaxBytes(nil); err != nil {
		t.Fatalf("VFSSetMaxBytes(nil): %v", err)
	}
	if changed, err := ctl.VFSCorruptFile("/wal.log", 4, 0xFF); err != nil || !changed {
		t.Fatalf("VFSCorruptFile = %v, %v", changed, err)
	}
	if _, err := ctl.VFSCorruptFile("/wal.log", -1, 0xFF); err == nil {
		t.Fatal("VFSCorruptFile(-1) should fail")
	}

	vs, err := ctl.VFSStats()
	if err != nil || vs.Writes != 10 || vs.ENOSPC != 2 || vs.TornWrites != 1 || vs.Corrupts != 1 || vs.TotalBytes != 512 {
		t.Fatalf("VFSStats = %+v, %v", vs, err)
	}

	vt, err := ctl.TimeNow()
	if err != nil || vt.MonoMS != 1000 || vt.WarpedMS != 500 {
		t.Fatalf("TimeNow = %+v, %v", vt, err)
	}
	if wall, err := ctl.TimeAdvanceMs(60_000); err != nil || wall != 1735689661000 {
		t.Fatalf("TimeAdvanceMs = %d, %v", wall, err)
	}
	if wall, err := ctl.TimeJumpWallMs(-60_000); err != nil || wall != 1735689601000 {
		t.Fatalf("TimeJumpWallMs = %d, %v", wall, err)
	}

	if err := ctl.NetPartitionNode(1, true); err != nil {
		t.Fatalf("NetPartitionNode: %v", err)
	}
	if err := ctl.NetPartitionLink(1, 2, true, true); err != nil {
		t.Fatalf("NetPartitionLink: %v", err)
	}
	if err := ctl.NetSetFaults(10, 20, 5); err != nil {
		t.Fatalf("NetSetFaults: %v", err)
	}
	if ns, err := ctl.NetStats(); err != nil || ns.Sent != 8 || ns.Dropped != 2 {
		t.Fatalf("NetStats = %+v, %v", ns, err)
	}
	if err := ctl.NetHeal(); err != nil {
		t.Fatalf("NetHeal: %v", err)
	}

	ch, err := ctl.FaultsChaos(dst.IntensityMedium, "vfs", "net")
	if err != nil || ch.Intensity != "medium" || ch.VFSWriteErrPct != 12 || ch.NetDropPct != 12 {
		t.Fatalf("FaultsChaos = %+v, %v", ch, err)
	}
	if err := ctl.FaultsClear(); err != nil {
		t.Fatalf("FaultsClear: %v", err)
	}

	if err := ctl.TraceEnable("vfs", "clock"); err != nil {
		t.Fatalf("TraceEnable: %v", err)
	}
	events, err := ctl.TraceRead("vfs")
	if err != nil || len(events) != 1 || events[0].Channel != "vfs" || events[0].AtMS != 100 {
		t.Fatalf("TraceRead = %+v, %v", events, err)
	}
	if err := ctl.TraceDisable(); err != nil {
		t.Fatalf("TraceDisable: %v", err)
	}

	if err := ctl.SnapshotSave("ckpt-1"); err != nil {
		t.Fatalf("SnapshotSave: %v", err)
	}
	if err := ctl.SnapshotRestore("ckpt-1"); err != nil {
		t.Fatalf("SnapshotRestore: %v", err)
	}
	if err := ctl.SnapshotRestore("missing"); err == nil || !strings.Contains(err.Error(), "unknown snapshot: missing") {
		t.Fatalf("SnapshotRestore(missing) = %v, want error", err)
	}

	// Verify wire format of VFSSetMaxBytes(nil) sends explicit null bytes field.
	foundClearQuota := false
	for _, r := range dev.requests {
		if r["op"] == "vfs.set_max_bytes" && r["bytes"] == nil {
			foundClearQuota = true
		}
	}
	if !foundClearQuota {
		t.Fatal("expected vfs.set_max_bytes request with bytes=null")
	}

	if err := ctl.Close(); err != nil || !dev.closed {
		t.Fatalf("Close: err=%v closed=%v", err, dev.closed)
	}

	// Native host without /dev/spock_ctl should return nil from TryConnect.
	if c := dst.TryConnect(); c != nil {
		_ = c.Close()
		t.Fatal("expected TryConnect() == nil outside spock-dst-wasm")
	}
	if _, err := dst.Connect(); err == nil || errors.Is(err, nil) {
		t.Fatal("expected Connect() error outside spock-dst-wasm")
	}
}
