package spocktest_test

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"path/filepath"
	"strings"
	"testing"

	"github.com/leostera/spock/plugins/go/spocktest"
)

func stockLedgerSpec(t *testing.T) string {
	t.Helper()
	spec, err := filepath.Abs(filepath.Join("examples", "stock_ledger", "spec", "stock_ledger.spock"))
	if err != nil {
		t.Fatal(err)
	}
	return spec
}

type warehouseState struct {
	Free int `json:"free"`
	Held int `json:"held"`
}

type warehouse struct {
	free       int
	held       int
	dropCredit bool
}

func (w *warehouse) snapshot() warehouseState { return warehouseState{Free: w.free, Held: w.held} }
func (w *warehouse) reserve()                 { w.free--; w.held++ }
func (w *warehouse) cancel() {
	w.held--
	if !w.dropCredit {
		w.free++
	}
}

func TestHealthyRunConforms(t *testing.T) {
	t.Parallel()
	w := &warehouse{free: 2}
	tr := spocktest.NewTrace()
	if err := tr.Init(w.snapshot()); err != nil {
		t.Fatal(err)
	}
	w.reserve()
	if err := tr.Step("reserve", w.snapshot()); err != nil {
		t.Fatal(err)
	}
	w.cancel()
	if err := tr.Step("cancel", w.snapshot()); err != nil {
		t.Fatal(err)
	}

	cov := spocktest.NewCoverageTracker()
	report := spocktest.AssertConforms(t, tr, stockLedgerSpec(t), spocktest.Options{
		Model:             "conserved",
		RequireAllActions: true,
		RequireAllFields:  true,
		MaxStutters:       spocktest.IntPtr(0),
		Coverage:          cov,
	})
	if report.Matched != 3 || report.States != 3 {
		t.Fatalf("expected 3/3 states, got %d/%d", report.Matched, report.States)
	}
	cov.AssertCoverage(t, spocktest.CoverageRequirement{
		RequireAllActions: true,
		RequireAllFields:  true,
		MaxStutters:       spocktest.IntPtr(0),
	})
}

func TestDroppedCreditDivergesAtLine3(t *testing.T) {
	t.Parallel()
	w := &warehouse{free: 2, dropCredit: true}
	tr := spocktest.NewTrace()
	_ = tr.Init(w.snapshot())
	w.reserve()
	_ = tr.Step("reserve", w.snapshot())
	w.cancel()
	_ = tr.Step("cancel", w.snapshot())

	report, err := spocktest.Check(context.Background(), tr, stockLedgerSpec(t), spocktest.Options{
		Model: "conserved",
	})
	if err != nil {
		t.Fatalf("unexpected protocol error: %v", err)
	}
	if report.ExitCode != spocktest.ExitDiverges || report.Outcome.Kind != "diverges" {
		t.Fatalf("expected exit 14/diverges, got %d/%s", report.ExitCode, report.Outcome.Kind)
	}
	if report.Outcome.Line == nil || *report.Outcome.Line != 3 {
		t.Fatalf("expected divergence at line 3, got %v", report.Outcome.Line)
	}
}

func TestLostUnitExpectDoesNotMaskInvariantViolation(t *testing.T) {
	t.Parallel()
	w := &warehouse{free: 2, dropCredit: true}
	tr := spocktest.NewTrace()
	_ = tr.Init(w.snapshot())
	w.reserve()
	_ = tr.Step("reserve", w.snapshot())
	w.cancel()
	_ = tr.Step("cancel", w.snapshot())

	report, err := spocktest.Check(context.Background(), tr, stockLedgerSpec(t), spocktest.Options{
		Model: "lost_unit",
	})
	if err != nil {
		t.Fatalf("unexpected protocol error: %v", err)
	}
	if report.ExitCode != spocktest.ExitInvariant || report.Outcome.Kind != "invariant" {
		t.Fatalf("expected exit 12/invariant, got %d/%s", report.ExitCode, report.Outcome.Kind)
	}
}

func TestCoverageGateFailure(t *testing.T) {
	t.Parallel()
	w := &warehouse{free: 2}
	tr := spocktest.NewTrace()
	_ = tr.Init(w.snapshot())
	w.reserve()
	_ = tr.Step("reserve", w.snapshot())

	report, err := spocktest.Check(context.Background(), tr, stockLedgerSpec(t), spocktest.Options{
		Model:             "conserved",
		RequireAllActions: true,
	})
	if err != nil {
		t.Fatalf("unexpected protocol error: %v", err)
	}
	if report.ExitCode != spocktest.ExitCoverage || report.Outcome.Kind != "coverage" {
		t.Fatalf("expected exit 16/coverage, got %d/%s", report.ExitCode, report.Outcome.Kind)
	}
}

func TestSnapshotImmunityAndMissingBinary(t *testing.T) {
	t.Parallel()
	state := map[string]int{"free": 2, "held": 0}
	tr := spocktest.NewTrace()
	if err := tr.Init(state); err != nil {
		t.Fatal(err)
	}
	state["free"] = 999
	raw, err := tr.NDJSON()
	if err != nil {
		t.Fatal(err)
	}
	if string(raw) != "{\"state\":{\"free\":2,\"held\":0}}\n" {
		t.Fatalf("state mutation leaked into trace: %s", string(raw))
	}

	_, err = spocktest.Check(context.Background(), tr, stockLedgerSpec(t), spocktest.Options{
		Model:    "conserved",
		SpockBin: "/nonexistent/spock-binary",
	})
	var protoErr *spocktest.ProtocolError
	if !errors.As(err, &protoErr) {
		t.Fatalf("expected ProtocolError for missing binary, got %T: %v", err, err)
	}
}

func TestExpectWithSlogLogger(t *testing.T) {
	t.Parallel()
	rec := spocktest.Expect(t, stockLedgerSpec(t), "conserved")
	log := rec.Logger()

	log.Info("init", "free", 2, "held", 0, "ignored_fn", func() {})
	log.Info("reserve", "free", 1, "held", 1)
	log.Info("cancel", "free", 2, "held", 0)
}

func TestExpectWithInitAndStructs(t *testing.T) {
	t.Parallel()
	rec := spocktest.Expect(
		t,
		stockLedgerSpec(t),
		"conserved",
		spocktest.WithInit(warehouseState{Free: 2, Held: 0}),
	)

	rec.Step("reserve", warehouseState{Free: 1, Held: 1})
	rec.Step("cancel", warehouseState{Free: 2, Held: 0})
}

func TestExpectActionOnlyFieldsFalse(t *testing.T) {
	t.Parallel()
	rec := spocktest.Expect(
		t,
		stockLedgerSpec(t),
		"conserved",
		spocktest.WithFields(false),
	)
	log := rec.Logger()

	log.Info("start", "extra", "ignored")
	log.Info("reserve", "extra", 123)
	log.Info("cancel", "extra", true)
}

func TestExpectPartialOptOut(t *testing.T) {
	t.Parallel()
	rec := spocktest.Expect(t, stockLedgerSpec(t), "conserved", spocktest.Partial())

	rec.Init(warehouseState{Free: 2, Held: 0})
	rec.Step("reserve", warehouseState{Free: 1, Held: 1})
}

func TestExpectWithSlogMapper(t *testing.T) {
	t.Parallel()
	rec := spocktest.Expect(
		t,
		stockLedgerSpec(t),
		"conserved",
		spocktest.WithInit(warehouseState{Free: 2, Held: 0}),
		spocktest.WithSlogMapper(func(r slog.Record) (string, string, any, bool) {
			switch r.Message {
			case "reserved a unit":
				return "step", "reserve", warehouseState{Free: 1, Held: 1}, true
			case "cancelled reservation":
				return "step", "cancel", warehouseState{Free: 2, Held: 0}, true
			default:
				return "", "", nil, false
			}
		}),
	)
	log := rec.Logger()
	log.Info("unrelated startup noise")
	log.Info("reserved a unit")
	log.Info("cancelled reservation")
}

func TestExpectWithDefaultLogger(t *testing.T) {
	spocktest.Expect(t, stockLedgerSpec(t), "conserved", spocktest.WithDefaultLogger())

	slog.Info("init", "free", 2, "held", 0)
	slog.Info("reserve", "free", 1, "held", 1)
	slog.Info("cancel", "free", 2, "held", 0)
}

func TestCoverageTrackerZeroTracesFails(t *testing.T) {
	t.Parallel()
	cov := spocktest.NewCoverageTracker()
	res := cov.Check(spocktest.CoverageRequirement{
		RequireAllActions: true,
		RequireAllFields:  true,
		MaxStutters:       spocktest.IntPtr(0),
	})
	if res.OK {
		t.Fatalf("expected 0-trace CoverageTracker to fail, got OK: %s", res.Message)
	}
	if !strings.Contains(res.Message, "no traces recorded") {
		t.Fatalf("unexpected error message: %s", res.Message)
	}
}

func TestExpectSlogNestedGroups(t *testing.T) {
	t.Parallel()
	ft := &fakeTB{TB: t}
	rec := spocktest.Expect(ft, stockLedgerSpec(t), "conserved", spocktest.Partial())

	log := rec.Logger().WithGroup("outer").WithGroup("inner")
	log.Info("init", "x", 1, slog.Group("", slog.Int("y", 2)))

	raw, err := rec.Trace().NDJSON()
	if err != nil {
		t.Fatalf("NDJSON failed: %v", err)
	}
	var line struct {
		State map[string]any `json:"state"`
	}
	if err := json.Unmarshal(bytes.TrimSpace(raw), &line); err != nil {
		t.Fatalf("unmarshal trace line: %v", err)
	}
	outer, ok := line.State["outer"].(map[string]any)
	if !ok {
		t.Fatalf("expected nested map at state.outer, got %#v", line.State)
	}
	inner, ok := outer["inner"].(map[string]any)
	if !ok {
		t.Fatalf("expected nested map at state.outer.inner, got %#v", outer)
	}
	if inner["x"] != float64(1) || inner["y"] != float64(2) {
		t.Fatalf("unexpected nested group values: %#v", inner)
	}
}

func TestExpectSlogRecordingErrorFailsCleanup(t *testing.T) {
	t.Parallel()
	ft := &fakeTB{TB: t}
	rec := spocktest.Expect(ft, stockLedgerSpec(t), "conserved")
	log := rec.Logger()

	log.Info("init", "free", 2, "held", 0)
	log.Info("reserve", "free", 1, "held", 1)
	// Second init triggers Trace.Init error, which slog normally swallows.
	log.Info("init", "free", 2, "held", 0)
	log.Info("cancel", "free", 2, "held", 0)

	ft.runCleanups()
	if !ft.failed {
		t.Fatal("expected cleanup to fail test on slog recording error")
	}
	if !strings.Contains(ft.fatalMsg, "slog recording error") {
		t.Fatalf("expected slog recording error message, got %q", ft.fatalMsg)
	}
}

func TestExpectWithDaemonAndNoDaemon(t *testing.T) {
	t.Parallel()
	t.Run("daemon", func(t *testing.T) {
		t.Parallel()
		rec := spocktest.Expect(t, stockLedgerSpec(t), "conserved", spocktest.WithDaemon())
		rec.Init(warehouseState{Free: 2, Held: 0})
		rec.Step("reserve", warehouseState{Free: 1, Held: 1})
		rec.Step("cancel", warehouseState{Free: 2, Held: 0})
	})
	t.Run("no_daemon", func(t *testing.T) {
		t.Parallel()
		rec := spocktest.Expect(t, stockLedgerSpec(t), "conserved", spocktest.WithNoDaemon())
		rec.Init(warehouseState{Free: 2, Held: 0})
		rec.Step("reserve", warehouseState{Free: 1, Held: 1})
		rec.Step("cancel", warehouseState{Free: 2, Held: 0})
	})
}

func TestServeDriveProtocol(t *testing.T) {
	t.Parallel()
	if got := spocktest.ShortAction("State::reserve"); got != "reserve" {
		t.Fatalf("ShortAction(State::reserve) = %q", got)
	}
	if got := spocktest.ShortAction("cancel"); got != "cancel" {
		t.Fatalf("ShortAction(cancel) = %q", got)
	}

	var (
		free       int
		held       int
		lastFaults map[string]int
	)
	drv := spocktest.DriverFuncs{
		ResetFunc: func(req spocktest.ResetRequest) (any, error) {
			free, held = 2, 0
			lastFaults = req.Faults
			return warehouseState{Free: free, Held: held}, nil
		},
		StepFunc: func(req spocktest.StepRequest) (any, error) {
			switch req.Action {
			case "reserve":
				n := 1
				if len(req.Args) > 0 {
					var err error
					n, err = spocktest.DecodeArg[int](req.Args, 0)
					if err != nil {
						return nil, err
					}
				}
				free -= n
				held += n
				return warehouseState{Free: free, Held: held}, nil
			case "boom":
				panic("simulated crash")
			case "bad_state":
				return 42, nil
			default:
				return nil, fmt.Errorf("unknown action %s", req.RawAction)
			}
		},
	}

	input := strings.Join([]string{
		`{"op":"reset","run":0,"seed":7,"faults":{"drop":10}}`,
		`{"op":"step","action":"State::reserve","args":[1]}`,
		`{"op":"step","action":"State::boom","args":[]}`,
		`{"op":"step","action":"State::bad_state","args":[]}`,
		`{"op":"step","action":"State::nope","args":[]}`,
		`not-json`,
		`{"op":"bogus"}`,
		`{"op":"quit"}`,
	}, "\n") + "\n"

	var out bytes.Buffer
	if err := spocktest.ServeDrive(context.Background(), strings.NewReader(input), &out, drv); err != nil {
		t.Fatalf("ServeDrive failed: %v", err)
	}
	if lastFaults["drop"] != 10 {
		t.Fatalf("expected faults.drop=10, got %#v", lastFaults)
	}

	lines := strings.Split(strings.TrimSpace(out.String()), "\n")
	if len(lines) != 7 {
		t.Fatalf("expected 7 response lines, got %d:\n%s", len(lines), out.String())
	}

	type resp struct {
		State *warehouseState `json:"state"`
		Error string          `json:"error"`
	}
	decode := func(i int) resp {
		t.Helper()
		var r resp
		if err := json.Unmarshal([]byte(lines[i]), &r); err != nil {
			t.Fatalf("line %d invalid json %q: %v", i, lines[i], err)
		}
		return r
	}

	if r := decode(0); r.Error != "" || r.State == nil || *r.State != (warehouseState{Free: 2, Held: 0}) {
		t.Fatalf("line 0 unexpected: %+v", r)
	}
	if r := decode(1); r.Error != "" || r.State == nil || *r.State != (warehouseState{Free: 1, Held: 1}) {
		t.Fatalf("line 1 unexpected: %+v", r)
	}
	if r := decode(2); !strings.Contains(r.Error, "panic: simulated crash") {
		t.Fatalf("line 2 expected panic error, got %+v", r)
	}
	if r := decode(3); !strings.Contains(r.Error, "JSON object") {
		t.Fatalf("line 3 expected non-object state error, got %+v", r)
	}
	if r := decode(4); !strings.Contains(r.Error, "unknown action State::nope") {
		t.Fatalf("line 4 expected unknown action error, got %+v", r)
	}
	if r := decode(5); !strings.Contains(r.Error, "invalid json") {
		t.Fatalf("line 5 expected invalid json error, got %+v", r)
	}
	if r := decode(6); !strings.Contains(r.Error, `unknown op "bogus"`) {
		t.Fatalf("line 6 expected unknown op error, got %+v", r)
	}
}

type fakeTB struct {
	testing.TB
	failed   bool
	fatalMsg string
	cleanups []func()
}

func (f *fakeTB) Helper()      {}
func (f *fakeTB) Failed() bool { return f.failed }
func (f *fakeTB) Cleanup(fn func()) {
	f.cleanups = append(f.cleanups, fn)
}
func (f *fakeTB) Fatalf(format string, args ...any) {
	f.failed = true
	f.fatalMsg = fmt.Sprintf(format, args...)
}
func (f *fakeTB) runCleanups() {
	for i := len(f.cleanups) - 1; i >= 0; i-- {
		f.cleanups[i]()
	}
}
