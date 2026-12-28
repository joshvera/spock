package spocktest

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"
)

// Exit codes emitted by `spock trace --json`.
const (
	ExitMatches      = 0
	ExitInvariant    = 12
	ExitStepProperty = 13
	ExitDiverges     = 14
	ExitCoverage     = 16
	ExitCheckerError = 150
	ExitBudget       = 20
)

const (
	defaultTimeout = 30 * time.Second
	maxStdoutBytes = 4 << 20
	maxStderrBytes = 64 << 10
)

// Options configures a `spock trace` invocation and optional coverage gates.
type Options struct {
	// Model selects the named model in the `.spock` file (`--model`).
	Model string
	// Root overrides the import root directory (`--root`).
	Root string
	// SpockBin overrides the path to the `spock` executable.
	// When empty, SPOCK_BIN and then PATH are consulted.
	SpockBin string
	// MaxStates bounds candidate states tracked per line (`--max-states`).
	MaxStates int
	// Timeout bounds subprocess execution. Defaults to 30s if zero.
	Timeout time.Duration

	// Coverage gates forwarded to `spock trace`.
	RequireAllActions bool
	RequireActions    []string
	RequireAllFields  bool
	RequireFields     []string
	// MaxStutters sets `--max-stutters` when non-nil.
	MaxStutters *int

	// Coverage optionally records matching reports into a suite-wide tracker.
	Coverage *CoverageTracker

	// Daemon submits traces to `spockd` (`--daemon`) for warm JIT reuse.
	Daemon bool
	// NoDaemon forces local execution (`--no-daemon`) even if `spockd` is running.
	NoDaemon bool
	// Socket overrides the `spockd` Unix domain socket path (`--socket`).
	Socket string
}

// IntPtr is a helper for setting optional integer fields such as Options.MaxStutters.
func IntPtr(n int) *int { return &n }

// Location is a file/line/column diagnostic site from spock.
type Location struct {
	File   string `json:"file"`
	Line   int    `json:"line"`
	Column int    `json:"column"`
}

// Step is a single state transition in a behavior or miss explanation.
type Step struct {
	Action *string         `json:"action"`
	Args   []any           `json:"args"`
	State  json.RawMessage `json:"state"`
}

// MatchedStep is one state in the matching behavior returned by `spock trace`.
type MatchedStep struct {
	Line   *int            `json:"line"`
	Action *string         `json:"action"`
	Args   []any           `json:"args"`
	State  json.RawMessage `json:"state"`
}

// Difference describes a single field mismatch in a divergence explanation.
type Difference struct {
	Path string          `json:"path"`
	Seen json.RawMessage `json:"seen"`
	Spec json.RawMessage `json:"spec"`
}

// Why explains why a candidate state did not match a trace line.
type Why struct {
	Kind        string       `json:"kind"`
	Arguments   [][]any      `json:"arguments,omitempty"`
	Step        *Step        `json:"step,omitempty"`
	Differences []Difference `json:"differences,omitempty"`
}

// Miss pairs a reachable predecessor state with why the next line failed.
type Miss struct {
	From *Step `json:"from"`
	Why  Why   `json:"why"`
}

// Outcome is the discriminated verdict of a `spock trace --json` report.
type Outcome struct {
	Kind     string    `json:"kind"`
	Name     string    `json:"name,omitempty"`
	Line     *int      `json:"line,omitempty"`
	Errors   []string  `json:"errors,omitempty"`
	Misses   []Miss    `json:"misses,omitempty"`
	Message  string    `json:"message,omitempty"`
	Location *Location `json:"location,omitempty"`
	// Cause is "budget" on an error when the run could be in more states than
	// --max-states allows.
	Cause string `json:"cause,omitempty"`
}

// CoverageSummary is the per-trace coverage reported by `spock trace --json`.
type CoverageSummary struct {
	Actions        []string `json:"actions"`
	LeafActions    []string `json:"leaf_actions"`
	MissingActions []string `json:"missing_actions"`
	ObservedFields []string `json:"observed_fields"`
	SpecFields     []string `json:"spec_fields"`
	MissingFields  []string `json:"missing_fields"`
	Stutters       int      `json:"stutters"`
}

// Report is the validated v1 JSON report returned by `spock trace --json`.
type Report struct {
	Version   int              `json:"version"`
	Spec      string           `json:"spec"`
	Model     *string          `json:"model"`
	Trace     string           `json:"trace"`
	Outcome   Outcome          `json:"outcome"`
	States    int              `json:"states"`
	Matched   int              `json:"matched"`
	Most      int              `json:"most"`
	Generated uint64           `json:"generated"`
	Seconds   float64          `json:"seconds"`
	Behavior  []MatchedStep    `json:"behavior"`
	Coverage  *CoverageSummary `json:"coverage,omitempty"`
	ExitCode  int              `json:"-"`
}

// Matches reports whether the trace conformed and passed all requested coverage gates.
func (r *Report) Matches() bool {
	return r != nil && r.Outcome.Kind == "matches" && r.ExitCode == ExitMatches
}

// Summary formats a concise human-readable explanation of the report.
func (r *Report) Summary() string {
	label := r.Spec
	if r.Model != nil && *r.Model != "" {
		label = fmt.Sprintf("%s (model %s)", r.Spec, *r.Model)
	}
	line := 0
	if r.Outcome.Line != nil {
		line = *r.Outcome.Line
	}
	switch r.Outcome.Kind {
	case "matches":
		return fmt.Sprintf("trace conforms to %s (%d/%d states)", label, r.Matched, r.States)
	case "diverges":
		var b strings.Builder
		fmt.Fprintf(&b, "trace diverges from %s at line %d (%d/%d states matched)", label, line, r.Matched, r.States)
		if len(r.Outcome.Misses) > 0 {
			b.WriteString("\n\n  why:")
			for i, miss := range r.Outcome.Misses {
				if i >= 5 {
					break
				}
				switch miss.Why.Kind {
				case "differs":
					act := "init"
					if miss.Why.Step != nil && miss.Why.Step.Action != nil {
						act = *miss.Why.Step.Action
					}
					var parts []string
					for _, d := range miss.Why.Differences {
						parts = append(parts, fmt.Sprintf("%s: spec expects %s, observed %s", d.Path, string(d.Spec), string(d.Seen)))
					}
					fmt.Fprintf(&b, "\n    %s -> %s", act, strings.Join(parts, ", "))
				case "not_enabled":
					from := "init"
					if miss.From != nil && miss.From.Action != nil {
						from = *miss.From.Action
					}
					fmt.Fprintf(&b, "\n    action is not enabled after %s", from)
				case "arguments":
					raw, _ := json.Marshal(miss.Why.Arguments)
					fmt.Fprintf(&b, "\n    action enabled only with arguments: %s", string(raw))
				}
			}
		}
		writeBehavior(&b, r.Behavior, line, "diverges here")
		return b.String()
	case "invariant":
		var b strings.Builder
		fmt.Fprintf(&b, "trace violates invariant %s in %s at line %d (%d/%d states)", r.Outcome.Name, label, line, r.Matched, r.States)
		writeBehavior(&b, r.Behavior, line, "invariant violated")
		return b.String()
	case "step_property":
		var b strings.Builder
		fmt.Fprintf(&b, "trace violates step property %s in %s at line %d (%d/%d states)", r.Outcome.Name, label, line, r.Matched, r.States)
		writeBehavior(&b, r.Behavior, line, "step property violated")
		return b.String()
	case "coverage":
		var b strings.Builder
		fmt.Fprintf(&b, "trace failed coverage gates for %s (%d/%d states matched)\n\n  coverage errors:", label, r.Matched, r.States)
		for _, e := range r.Outcome.Errors {
			fmt.Fprintf(&b, "\n    - %s", e)
		}
		b.WriteString("\n\n  hint: pass spocktest.Partial() or spocktest.WithFields(false) if a partial scenario is intentional")
		return b.String()
	case "error":
		return fmt.Sprintf("spock trace error for %s: %s", label, r.Outcome.Message)
	default:
		return fmt.Sprintf("spock trace outcome %q (exit %d)", r.Outcome.Kind, r.ExitCode)
	}
}

func writeBehavior(b *strings.Builder, steps []MatchedStep, failLine int, tag string) {
	if len(steps) == 0 {
		return
	}
	b.WriteString("\n\n  trace:")
	hasFail := false
	for _, s := range steps {
		ln := 0
		if s.Line != nil {
			ln = *s.Line
		}
		act := "init"
		if s.Action != nil {
			act = *s.Action
		}
		marker := ""
		if ln == failLine {
			hasFail = true
			marker = "  <-- " + tag
		}
		fmt.Fprintf(b, "\n    %2d  %-18s %s%s", ln, act, string(s.State), marker)
	}
	if failLine > 0 && !hasFail {
		fmt.Fprintf(b, "\n    %2d  x %s", failLine, tag)
	}
}

// ProtocolError represents a missing binary, subprocess/timeout fault, or invalid CLI JSON protocol.
// It is never a model verdict.
type ProtocolError struct {
	Op       string
	ExitCode int
	Stderr   string
	Err      error
}

func (e *ProtocolError) Error() string {
	var b strings.Builder
	fmt.Fprintf(&b, "spocktest %s", e.Op)
	if e.ExitCode != 0 {
		fmt.Fprintf(&b, " (exit %d)", e.ExitCode)
	}
	if e.Err != nil {
		fmt.Fprintf(&b, ": %v", e.Err)
	}
	if e.Stderr != "" {
		fmt.Fprintf(&b, ": %s", e.Stderr)
	}
	return b.String()
}

func (e *ProtocolError) Unwrap() error { return e.Err }

// ConformanceError is returned when `spock trace` returns a valid non-matching verdict.
type ConformanceError struct {
	Report *Report
}

func (e *ConformanceError) Error() string {
	return e.Report.Summary()
}

// FindBinary locates the `spock` executable: explicit path -> SPOCK_BIN -> PATH.
func FindBinary(explicit string) (string, error) {
	candidate := explicit
	if candidate == "" {
		candidate = os.Getenv("SPOCK_BIN")
	}
	if candidate != "" {
		abs, err := filepath.Abs(candidate)
		if err != nil {
			return "", &ProtocolError{Op: "binary", Err: err}
		}
		info, err := os.Stat(abs)
		if err != nil {
			return "", &ProtocolError{Op: "binary", Err: err}
		}
		if info.IsDir() || info.Mode()&0o111 == 0 {
			return "", &ProtocolError{Op: "binary", Err: fmt.Errorf("%s is not executable", abs)}
		}
		return abs, nil
	}
	found, err := exec.LookPath("spock")
	if err != nil {
		return "", &ProtocolError{
			Op:  "binary",
			Err: errors.New("spock binary not found (install spock-cli, put spock on PATH, or set SPOCK_BIN)"),
		}
	}
	return found, nil
}

// Check runs `spock trace` on trace against spec and returns the validated v1 Report.
func Check(ctx context.Context, trace *Trace, spec string, opts Options) (*Report, error) {
	if trace == nil {
		return nil, &ProtocolError{Op: "input", Err: errors.New("trace is nil")}
	}
	ndjson, err := trace.NDJSON()
	if err != nil {
		return nil, &ProtocolError{Op: "input", Err: err}
	}
	return CheckNDJSON(ctx, ndjson, spec, opts)
}

// CheckNDJSON runs `spock trace` on raw NDJSON bytes against spec.
func CheckNDJSON(ctx context.Context, ndjson []byte, spec string, opts Options) (*Report, error) {
	if len(bytes.TrimSpace(ndjson)) == 0 {
		return nil, &ProtocolError{Op: "input", Err: errors.New("trace is empty")}
	}
	bin, err := FindBinary(opts.SpockBin)
	if err != nil {
		return nil, err
	}
	specPath, err := filepath.Abs(spec)
	if err != nil {
		return nil, &ProtocolError{Op: "spec", Err: err}
	}
	if opts.Root != "" {
		absRoot, err := filepath.Abs(opts.Root)
		if err != nil {
			return nil, &ProtocolError{Op: "root", Err: err}
		}
		opts.Root = absRoot
	}
	args := buildArgs(specPath, opts)
	timeout := opts.Timeout
	if timeout <= 0 {
		timeout = defaultTimeout
	}
	if _, hasDeadline := ctx.Deadline(); !hasDeadline {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, timeout)
		defer cancel()
	}

	stdout, stderr, exit, err := runSubprocess(ctx, bin, args, ndjson)
	if err != nil {
		return nil, err
	}
	report, err := parseReport(stdout, exit, opts.Model)
	if err != nil {
		return nil, &ProtocolError{Op: "protocol", ExitCode: exit, Stderr: clip(stderr), Err: err}
	}
	if report.Matches() && opts.Coverage != nil {
		opts.Coverage.Record(report)
	}
	return report, nil
}

// AssertConforms checks trace against spec and fails the Go test if the trace
// does not conform or if spock cannot be executed.
func AssertConforms(t testing.TB, trace *Trace, spec string, opts Options) *Report {
	t.Helper()
	report, err := Check(context.Background(), trace, spec, opts)
	if err != nil {
		t.Fatalf("spocktest: %v", err)
	}
	if !report.Matches() {
		t.Fatalf("spocktest: %s", report.Summary())
	}
	return report
}

func buildArgs(specPath string, opts Options) []string {
	args := []string{"trace", specPath, "-"}
	if opts.Model != "" {
		args = append(args, "--model", opts.Model)
	}
	if opts.Root != "" {
		args = append(args, "--root", opts.Root)
	}
	if opts.MaxStates > 0 {
		args = append(args, "--max-states", strconv.Itoa(opts.MaxStates))
	}
	if opts.RequireAllActions {
		args = append(args, "--require-all-actions")
	}
	if len(opts.RequireActions) > 0 {
		args = append(args, "--require-actions", strings.Join(opts.RequireActions, ","))
	}
	if opts.RequireAllFields {
		args = append(args, "--require-all-fields")
	}
	if len(opts.RequireFields) > 0 {
		args = append(args, "--require-fields", strings.Join(opts.RequireFields, ","))
	}
	if opts.MaxStutters != nil {
		args = append(args, "--max-stutters", strconv.Itoa(*opts.MaxStutters))
	}
	if opts.Daemon {
		args = append(args, "--daemon")
	}
	if opts.NoDaemon {
		args = append(args, "--no-daemon")
	}
	if opts.Socket != "" {
		args = append(args, "--socket", opts.Socket)
	}
	args = append(args, "--json")
	return args
}

func runSubprocess(ctx context.Context, bin string, args []string, input []byte) ([]byte, []byte, int, error) {
	cmd := exec.CommandContext(ctx, bin, args...)
	cmd.Env = append(os.Environ(), "NO_COLOR=1")
	cmd.WaitDelay = 2 * time.Second

	stdoutPipe, err := cmd.StdoutPipe()
	if err != nil {
		return nil, nil, 0, &ProtocolError{Op: "pipe", Err: err}
	}
	stderrPipe, err := cmd.StderrPipe()
	if err != nil {
		return nil, nil, 0, &ProtocolError{Op: "pipe", Err: err}
	}
	stdinPipe, err := cmd.StdinPipe()
	if err != nil {
		return nil, nil, 0, &ProtocolError{Op: "pipe", Err: err}
	}
	if err := cmd.Start(); err != nil {
		return nil, nil, 0, &ProtocolError{Op: "start", Err: err}
	}

	var stdout, stderr []byte
	var stdoutErr, stderrErr error
	var wg sync.WaitGroup
	wg.Add(2)
	go func() {
		defer wg.Done()
		stdout, stdoutErr = readLimited(stdoutPipe, maxStdoutBytes)
	}()
	go func() {
		defer wg.Done()
		stderr, stderrErr = readLimited(stderrPipe, maxStderrBytes)
	}()

	_, copyErr := io.Copy(stdinPipe, bytes.NewReader(input))
	closeErr := stdinPipe.Close()
	wg.Wait()

	waitErr := cmd.Wait()
	if ctx.Err() != nil {
		return nil, nil, 0, &ProtocolError{Op: "timeout", Stderr: clip(stderr), Err: ctx.Err()}
	}
	if err := errors.Join(stdoutErr, stderrErr); err != nil {
		return nil, nil, 0, &ProtocolError{Op: "read", Stderr: clip(stderr), Err: err}
	}
	exit, err := extractExitCode(waitErr)
	if err != nil {
		return nil, nil, 0, &ProtocolError{Op: "wait", Stderr: clip(stderr), Err: err}
	}
	if exit == ExitMatches && (copyErr != nil || closeErr != nil) {
		return nil, nil, exit, &ProtocolError{
			Op:       "stdin",
			ExitCode: exit,
			Stderr:   clip(stderr),
			Err:      errors.Join(copyErr, closeErr),
		}
	}
	return stdout, stderr, exit, nil
}

func extractExitCode(err error) (int, error) {
	if err == nil {
		return 0, nil
	}
	var exitErr *exec.ExitError
	if errors.As(err, &exitErr) {
		return exitErr.ExitCode(), nil
	}
	return 0, err
}

func readLimited(r io.Reader, limit int) ([]byte, error) {
	buf, err := io.ReadAll(io.LimitReader(r, int64(limit)+1))
	if err != nil {
		return nil, err
	}
	if len(buf) > limit {
		return nil, fmt.Errorf("output exceeded %d bytes", limit)
	}
	return buf, nil
}

func clip(b []byte) string {
	const limit = 512
	s := strings.TrimSpace(string(b))
	if len(s) <= limit {
		return s
	}
	return s[:limit] + "…"
}

func parseReport(stdout []byte, exit int, expectedModel string) (*Report, error) {
	trimmed := bytes.TrimSpace(stdout)
	if len(trimmed) == 0 {
		return nil, errors.New("spock trace wrote no JSON report")
	}
	dec := json.NewDecoder(bytes.NewReader(trimmed))
	var report Report
	if err := dec.Decode(&report); err != nil {
		return nil, fmt.Errorf("report is not valid JSON: %w", err)
	}
	if dec.More() {
		return nil, errors.New("report has trailing data")
	}
	if report.Version < 1 || report.Version > 3 {
		return nil, fmt.Errorf("unsupported report version %d", report.Version)
	}
	if report.Outcome.Kind == "gate_failed" {
		report.Outcome.Kind = "coverage"
	}
	expectedExit, ok := exitForKind(report.Outcome.Kind)
	if !ok {
		return nil, fmt.Errorf("unknown outcome kind %q", report.Outcome.Kind)
	}
	// A run past --max-states is an error with cause "budget", exit 20.
	if report.Outcome.Kind == "error" && report.Outcome.Cause == "budget" {
		expectedExit = ExitBudget
	}
	if exit != expectedExit {
		return nil, fmt.Errorf("exit %d disagrees with outcome %q (expected %d)", exit, report.Outcome.Kind, expectedExit)
	}
	if expectedModel != "" && report.Outcome.Kind != "error" {
		if report.Model == nil || *report.Model != expectedModel {
			return nil, fmt.Errorf("report model disagrees with requested %q", expectedModel)
		}
	}
	report.ExitCode = exit
	return &report, nil
}

func exitForKind(kind string) (int, bool) {
	switch kind {
	case "matches":
		return ExitMatches, true
	case "invariant":
		return ExitInvariant, true
	case "step_property":
		return ExitStepProperty, true
	case "diverges":
		return ExitDiverges, true
	case "coverage":
		return ExitCoverage, true
	case "error":
		return ExitCheckerError, true
	default:
		return 0, false
	}
}
