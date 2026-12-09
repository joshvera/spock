package warehouse_test

import (
	"bytes"
	"context"
	"errors"
	"os"
	"path/filepath"
	"runtime"
	"sync"
	"testing"

	warehouse "github.com/leostera/spock/integrations/go"
)

const stock = 2

func TestHealthyReserveCancelMatches(t *testing.T) {
	ledger, err := warehouse.Open(stock)
	if err != nil {
		t.Fatal(err)
	}
	verdict := checkConserved(t, recordReserveCancel(t, ledger))
	requireMatch(t, verdict)
}

func TestInjectedDroppedCreditDiverges(t *testing.T) {
	ledger, err := warehouse.Open(stock)
	if err != nil {
		t.Fatal(err)
	}
	ledger.InjectDroppedCredit()
	verdict := checkConserved(t, recordReserveCancel(t, ledger))
	line, ok := verdict.Diverges()
	if !ok || line != 3 || verdict.Exit() != warehouse.ExitDiverges || verdict.States() != 3 {
		t.Fatalf("dropped credit must diverge at cancel, got %s", verdict)
	}
}

func TestRepairedCancelMatchesAgain(t *testing.T) {
	ledger, err := warehouse.Open(stock)
	if err != nil {
		t.Fatal(err)
	}
	ledger.InjectDroppedCredit()
	ledger.Repair()
	verdict := checkConserved(t, recordReserveCancel(t, ledger))
	requireMatch(t, verdict)
}

func TestExpectDoesNotTurnDroppedCreditIntoAPass(t *testing.T) {
	ledger, err := warehouse.Open(stock)
	if err != nil {
		t.Fatal(err)
	}
	ledger.InjectDroppedCredit()
	// lost_unit expects the conservation violation. trace must still reject it.
	verdict := checkModel(t, "lost_unit", recordReserveCancel(t, ledger))
	name, line, ok := verdict.Invariant()
	if !ok || name != "State::conservation" || line != 3 || verdict.Exit() != warehouse.ExitInvariant {
		t.Fatalf("expect must not accept the dropped credit, got %s", verdict)
	}
	if verdict.Matches() || verdict.Exit() == warehouse.ExitMatch {
		t.Fatal("dropped credit matched")
	}
}

func TestSequentialAttemptsDoNotShareRecorders(t *testing.T) {
	healthy, err := warehouse.Open(stock)
	if err != nil {
		t.Fatal(err)
	}
	faulty, err := warehouse.Open(stock)
	if err != nil {
		t.Fatal(err)
	}
	faulty.InjectDroppedCredit()

	first := recordReserveCancel(t, healthy)
	firstVerdict := checkConserved(t, first)
	requireMatch(t, firstVerdict)

	second := recordReserveCancel(t, faulty)
	if bytes.Equal(first, second) {
		t.Fatal("sequential attempts produced the same trace")
	}
	secondVerdict := checkConserved(t, second)
	if _, ok := secondVerdict.Diverges(); !ok {
		t.Fatalf("second attempt: got %s", secondVerdict)
	}
	again := checkConserved(t, first)
	requireMatch(t, again)
}

func TestConcurrentAttemptsDoNotShareRecorders(t *testing.T) {
	checker := newChecker(t)
	ctx := context.Background()
	ready := make(chan struct{})
	var started sync.WaitGroup
	started.Add(2)

	type attempt struct {
		trace   []byte
		final   warehouse.State
		verdict warehouse.Verdict
		err     error
	}
	var healthy, faulty attempt
	var wg sync.WaitGroup
	wg.Add(2)
	go func() {
		defer wg.Done()
		started.Done()
		<-ready
		ledger, err := warehouse.Open(stock)
		if err != nil {
			healthy.err = err
			return
		}
		healthy.trace, healthy.final, healthy.err = observe(ledger)
		if healthy.err != nil {
			return
		}
		healthy.verdict, healthy.err = checker.Check(ctx, "conserved", healthy.trace)
	}()
	go func() {
		defer wg.Done()
		started.Done()
		<-ready
		ledger, err := warehouse.Open(stock)
		if err != nil {
			faulty.err = err
			return
		}
		ledger.InjectDroppedCredit()
		faulty.trace, faulty.final, faulty.err = observe(ledger)
		if faulty.err != nil {
			return
		}
		faulty.verdict, faulty.err = checker.Check(ctx, "conserved", faulty.trace)
	}()
	started.Wait()
	close(ready)
	wg.Wait()

	if healthy.err != nil || faulty.err != nil {
		t.Fatalf("healthy: %v; faulty: %v", healthy.err, faulty.err)
	}
	if bytes.Equal(healthy.trace, faulty.trace) {
		t.Fatal("concurrent attempts produced the same trace")
	}
	if healthy.final == faulty.final {
		t.Fatal("attempts observed the same final state")
	}
	requireOwnCancel(t, healthy.trace, healthy.final, faulty.final)
	requireOwnCancel(t, faulty.trace, faulty.final, healthy.final)
	requireMatch(t, healthy.verdict)
	if _, ok := faulty.verdict.Diverges(); !ok {
		t.Fatalf("faulty attempt: got %s", faulty.verdict)
	}
}

func TestRecorderKeepsTheSnapshotItWasGiven(t *testing.T) {
	ledger, err := warehouse.Open(stock)
	if err != nil {
		t.Fatal(err)
	}
	rec, err := warehouse.NewRecorder(ledger.Snapshot())
	if err != nil {
		t.Fatal(err)
	}
	if err := ledger.Reserve(); err != nil {
		t.Fatal(err)
	}
	reserved := ledger.Snapshot()
	if err := rec.Step("reserve", reserved); err != nil {
		t.Fatal(err)
	}
	if err := ledger.Cancel(); err != nil {
		t.Fatal(err)
	}
	trace := rec.NDJSON()
	reserveLine := traceLine(t, trace, 1)
	if !bytes.Contains(reserveLine, stateJSON(t, reserved)) {
		t.Fatalf("reserve line lost the snapshot read at the step: %s", reserveLine)
	}
	if bytes.Contains(reserveLine, stateJSON(t, ledger.Snapshot())) {
		t.Fatalf("later cancel rewrote the reserve line: %s", reserveLine)
	}
	if err := rec.Step("cancel", ledger.Snapshot()); !errors.Is(err, warehouse.ErrSealed) {
		t.Fatalf("late step: got %v", err)
	}
	if !bytes.Equal(trace, rec.NDJSON()) {
		t.Fatal("sealed trace changed after a rejected step")
	}
}

func TestMalformedReportIsNotDivergence(t *testing.T) {
	script := filepath.Join(t.TempDir(), "not-spock")
	body := "#!/bin/sh\nprintf '%s' 'not-json'\nexit 14\n"
	if err := os.WriteFile(script, []byte(body), 0o755); err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	checker, err := warehouse.NewChecker(script, specPath(t), filepath.Join(dir, "cache"), filepath.Join(dir, "tmp"))
	if err != nil {
		t.Fatal(err)
	}
	ledger, err := warehouse.Open(stock)
	if err != nil {
		t.Fatal(err)
	}
	ledger.InjectDroppedCredit()
	verdict, err := checker.Check(context.Background(), "conserved", recordReserveCancel(t, ledger))
	if err == nil {
		t.Fatalf("garbage report produced a verdict: %s", verdict)
	}
	if _, ok := verdict.Diverges(); ok || verdict.Matches() {
		t.Fatalf("garbage report satisfied a conformance assertion: %s", verdict)
	}
}

func TestMissingBinaryIsNotDivergence(t *testing.T) {
	dir := t.TempDir()
	_, err := warehouse.NewChecker("/no/such/spock", specPath(t), filepath.Join(dir, "cache"), filepath.Join(dir, "tmp"))
	if err == nil {
		t.Fatal("missing binary was accepted")
	}
}

func recordReserveCancel(t *testing.T, ledger *warehouse.Warehouse) []byte {
	t.Helper()
	trace, _, err := observe(ledger)
	if err != nil {
		t.Fatal(err)
	}
	return trace
}

func observe(ledger *warehouse.Warehouse) ([]byte, warehouse.State, error) {
	rec, err := warehouse.NewRecorder(ledger.Snapshot())
	if err != nil {
		return nil, warehouse.State{}, err
	}
	if err := ledger.Reserve(); err != nil {
		return nil, warehouse.State{}, err
	}
	if err := rec.Step("reserve", ledger.Snapshot()); err != nil {
		return nil, warehouse.State{}, err
	}
	if err := ledger.Cancel(); err != nil {
		return nil, warehouse.State{}, err
	}
	final := ledger.Snapshot()
	if err := rec.Step("cancel", final); err != nil {
		return nil, warehouse.State{}, err
	}
	return rec.NDJSON(), final, nil
}

func checkConserved(t *testing.T, trace []byte) warehouse.Verdict {
	t.Helper()
	return checkModel(t, "conserved", trace)
}

func checkModel(t *testing.T, model string, trace []byte) warehouse.Verdict {
	t.Helper()
	verdict, err := newChecker(t).Check(context.Background(), model, trace)
	if err != nil {
		t.Fatal(err)
	}
	if verdict.Model() != model {
		t.Fatalf("checked %s, report says %q (%s)", model, verdict.Model(), verdict)
	}
	return verdict
}

func requireMatch(t *testing.T, verdict warehouse.Verdict) {
	t.Helper()
	if !verdict.Matches() || verdict.Exit() != warehouse.ExitMatch || verdict.States() != 3 || verdict.Matched() != 3 {
		t.Fatalf("got %s", verdict)
	}
}

func newChecker(t *testing.T) warehouse.Checker {
	t.Helper()
	bin := os.Getenv("SPOCK_BIN")
	if bin == "" {
		t.Fatal("SPOCK_BIN must be an absolute path to the spock binary built from this checkout")
	}
	dir := t.TempDir()
	checker, err := warehouse.NewChecker(bin, specPath(t), filepath.Join(dir, "cache"), filepath.Join(dir, "tmp"))
	if err != nil {
		t.Fatal(err)
	}
	return checker
}

func specPath(t *testing.T) string {
	t.Helper()
	_, file, _, ok := runtime.Caller(0)
	if !ok {
		t.Fatal("cannot locate test source")
	}
	return filepath.Join(filepath.Dir(file), "spec", "stock_ledger.spock")
}

func requireOwnCancel(t *testing.T, trace []byte, own, other warehouse.State) {
	t.Helper()
	if got := len(traceLines(trace)); got != 3 {
		t.Fatalf("attempt recorded %d lines, want 3: %s", got, trace)
	}
	cancel := traceLine(t, trace, 2)
	if !bytes.Contains(cancel, stateJSON(t, own)) || bytes.Contains(cancel, stateJSON(t, other)) {
		t.Fatalf("cancel line is not this attempt's snapshot: %s", cancel)
	}
}

func traceLine(t *testing.T, trace []byte, index int) []byte {
	t.Helper()
	lines := traceLines(trace)
	if index < 0 || index >= len(lines) {
		t.Fatalf("trace line %d missing in %s", index, trace)
	}
	return lines[index]
}

func traceLines(trace []byte) [][]byte {
	return bytes.Split(bytes.TrimRight(trace, "\n"), []byte("\n"))
}

func stateJSON(t *testing.T, state warehouse.State) []byte {
	t.Helper()
	// The recorded object is {"free":N,"held":M}. Matching that substring shows
	// which snapshot was stored, without asking the model what it should be.
	var buf bytes.Buffer
	buf.WriteString(`"free":`)
	buf.Write(intJSON(t, state.Free))
	buf.WriteString(`,"held":`)
	buf.Write(intJSON(t, state.Held))
	return buf.Bytes()
}

func intJSON(t *testing.T, n int) []byte {
	t.Helper()
	if n < 0 || n > 9 {
		t.Fatalf("fixture state integer %d is outside the one-digit encoding this comparison uses", n)
	}
	return []byte{'0' + byte(n)}
}
