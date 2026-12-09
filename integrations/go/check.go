package warehouse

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
	"sync"
	"time"
)

// Exit codes of `spock trace` on 0.13.0. A usage error (exit 2) is not a verdict.
const (
	ExitMatch        = 0
	ExitInvariant    = 12
	ExitStepProperty = 13
	ExitDiverges     = 14
	ExitCoverage     = 16
	ExitChecker      = 150
)

const (
	checkTimeout = 15 * time.Second
	maxStdout    = 1 << 20
	maxStderr    = 64 << 10
)

// Checker runs `spock trace SPEC - --model NAME --json` once per call.
// It holds no recorder. Concurrent calls do not share observations.
//
// spock 0.13.0 rejects `trace --no-cache` (exit 2, no report). This command
// does not pass that flag. Trace does not read the suite cache; SPOCK_CACHE_DIR
// still pins any incidental write to this side's cache.
type Checker struct {
	bin      string
	spec     string
	cacheDir string
	tmpDir   string
}

// NewChecker binds an absolute spock binary and spec. cacheDir and tmpDir are
// the only places the subprocess may use for cache and temporary files.
func NewChecker(bin, spec, cacheDir, tmpDir string) (Checker, error) {
	if !filepath.IsAbs(bin) || !filepath.IsAbs(spec) {
		return Checker{}, errors.New("spock binary and spec must be absolute paths")
	}
	info, err := os.Stat(bin)
	if err != nil {
		return Checker{}, fmt.Errorf("spock binary: %w", err)
	}
	if info.IsDir() || info.Mode()&0o111 == 0 {
		return Checker{}, fmt.Errorf("%s is not executable", bin)
	}
	if _, err := os.Stat(spec); err != nil {
		return Checker{}, fmt.Errorf("spec: %w", err)
	}
	if cacheDir == "" || tmpDir == "" {
		return Checker{}, errors.New("cache and tmp directories are required")
	}
	if err := os.MkdirAll(cacheDir, 0o755); err != nil {
		return Checker{}, err
	}
	if err := os.MkdirAll(tmpDir, 0o755); err != nil {
		return Checker{}, err
	}
	return Checker{bin: bin, spec: spec, cacheDir: cacheDir, tmpDir: tmpDir}, nil
}

// Check asks spock whether trace is one behavior of model. A missing binary,
// a usage error, or a report whose exit code disagrees with its outcome is an
// error, not a match and not a divergence.
func (c Checker) Check(ctx context.Context, model string, trace []byte) (Verdict, error) {
	if model == "" {
		return Verdict{}, errors.New("model name is empty")
	}
	if len(trace) == 0 {
		return Verdict{}, errors.New("trace is empty")
	}
	if _, ok := ctx.Deadline(); !ok {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, checkTimeout)
		defer cancel()
	}
	stdout, stderr, exit, err := c.run(ctx, model, trace)
	if err != nil {
		return Verdict{}, err
	}
	verdict, err := parseReport(stdout, exit)
	if err != nil {
		return Verdict{}, &Failure{Op: "protocol", Exit: exit, Stderr: clip(stderr), Err: err}
	}
	return verdict, nil
}

func (c Checker) run(ctx context.Context, model string, trace []byte) ([]byte, []byte, int, error) {
	cmd := exec.CommandContext(ctx, c.bin, "trace", c.spec, "-", "--model", model, "--json")
	cmd.Env = append(os.Environ(),
		"SPOCK_CACHE_DIR="+c.cacheDir,
		"TMPDIR="+c.tmpDir,
		"NO_COLOR=1",
	)
	cmd.WaitDelay = 2 * time.Second
	stdoutPipe, err := cmd.StdoutPipe()
	if err != nil {
		return nil, nil, 0, err
	}
	stderrPipe, err := cmd.StderrPipe()
	if err != nil {
		return nil, nil, 0, err
	}
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return nil, nil, 0, err
	}
	if err := cmd.Start(); err != nil {
		return nil, nil, 0, &Failure{Op: "start", Err: err}
	}

	var stdout, stderr []byte
	var stdoutErr, stderrErr, copyErr error
	var reads sync.WaitGroup
	reads.Add(2)
	go func() {
		defer reads.Done()
		stdout, stdoutErr = readLimited(stdoutPipe, maxStdout)
	}()
	go func() {
		defer reads.Done()
		stderr, stderrErr = readLimited(stderrPipe, maxStderr)
	}()
	_, copyErr = io.Copy(stdin, bytes.NewReader(trace))
	closeErr := stdin.Close()
	reads.Wait()

	waitErr := cmd.Wait()
	if ctx.Err() != nil {
		return nil, nil, 0, &Failure{Op: "wait", Stderr: clip(stderr), Err: ctx.Err()}
	}
	if err := errors.Join(stdoutErr, stderrErr); err != nil {
		return nil, nil, 0, &Failure{Op: "read", Stderr: clip(stderr), Err: err}
	}
	exit, err := exitCode(waitErr)
	if err != nil {
		return nil, nil, 0, &Failure{Op: "wait", Stderr: clip(stderr), Err: err}
	}
	// A success means spock read the trace. An early refusal may close stdin
	// first; keep that report and do not turn the incidental EPIPE into the result.
	if exit == ExitMatch && (copyErr != nil || closeErr != nil) {
		return nil, nil, exit, &Failure{
			Op:     "stdin",
			Exit:   exit,
			Stderr: clip(stderr),
			Err:    errors.Join(copyErr, closeErr),
		}
	}
	return stdout, stderr, exit, nil
}

func exitCode(err error) (int, error) {
	if err == nil {
		return 0, nil
	}
	var exitErr *exec.ExitError
	if errors.As(err, &exitErr) {
		return exitErr.ExitCode(), nil
	}
	return 0, err
}

func readLimited(r io.Reader, max int) ([]byte, error) {
	buf, err := io.ReadAll(io.LimitReader(r, int64(max)+1))
	if err != nil {
		return nil, err
	}
	if len(buf) > max {
		return nil, fmt.Errorf("output exceeded %d bytes", max)
	}
	return buf, nil
}

func clip(stderr []byte) string {
	const max = 512
	if len(stderr) <= max {
		return string(stderr)
	}
	return string(stderr[:max]) + "…"
}

// Failure is a transport or protocol problem. It is not evidence about the model.
type Failure struct {
	Op     string
	Exit   int
	Stderr string
	Err    error
}

func (f *Failure) Error() string {
	var buf bytes.Buffer
	fmt.Fprintf(&buf, "spock trace %s", f.Op)
	if f.Exit != 0 {
		fmt.Fprintf(&buf, " (exit %d)", f.Exit)
	}
	if f.Err != nil {
		fmt.Fprintf(&buf, ": %s", f.Err.Error())
	}
	if f.Stderr != "" {
		fmt.Fprintf(&buf, ": %s", f.Stderr)
	}
	return buf.String()
}

func (f *Failure) Unwrap() error { return f.Err }

// Verdict is one completed spock trace report whose exit code matches its outcome.
type Verdict struct {
	kind     outcomeKind
	exit     int
	model    string
	states   int
	matched  int
	line     int
	property string
}

type outcomeKind int

const (
	outcomeNone outcomeKind = iota
	outcomeMatches
	outcomeDiverges
	outcomeInvariant
	outcomeStepProperty
	outcomeCoverage
	outcomeCheckerError
)

// Matches reports that some behavior explains every recorded state.
func (v Verdict) Matches() bool { return v.kind == outcomeMatches }

// Diverges reports that no behavior explains the state at line.
func (v Verdict) Diverges() (line int, ok bool) {
	if v.kind != outcomeDiverges {
		return 0, false
	}
	return v.line, true
}

// Invariant reports that a matching behavior violates the named invariant at line.
func (v Verdict) Invariant() (name string, line int, ok bool) {
	if v.kind != outcomeInvariant {
		return "", 0, false
	}
	return v.property, v.line, true
}

// Exit is the process status that agreed with this outcome.
func (v Verdict) Exit() int { return v.exit }

// Model is the model the report says it checked.
func (v Verdict) Model() string { return v.model }

// States is how many states the trace contained.
func (v Verdict) States() int { return v.states }

// Matched is how many states, from the first, a behavior matched.
func (v Verdict) Matched() int { return v.matched }

func (v Verdict) String() string {
	switch v.kind {
	case outcomeMatches:
		return fmt.Sprintf("matches model %s (%d/%d states, exit %d)", v.model, v.matched, v.states, v.exit)
	case outcomeDiverges:
		return fmt.Sprintf("diverges at line %d (%d/%d states, exit %d)", v.line, v.matched, v.states, v.exit)
	case outcomeInvariant:
		return fmt.Sprintf("invariant %s at line %d (exit %d)", v.property, v.line, v.exit)
	case outcomeStepProperty:
		return fmt.Sprintf("step property %s at line %d (exit %d)", v.property, v.line, v.exit)
	case outcomeCoverage:
		return fmt.Sprintf("coverage (exit %d)", v.exit)
	case outcomeCheckerError:
		return fmt.Sprintf("checker error (exit %d)", v.exit)
	default:
		return "no verdict"
	}
}

type traceReport struct {
	Version int    `json:"version"`
	Model   string `json:"model"`
	Outcome struct {
		Kind string `json:"kind"`
		Name string `json:"name"`
		Line *int   `json:"line"`
	} `json:"outcome"`
	States  int `json:"states"`
	Matched int `json:"matched"`
}

func parseReport(stdout []byte, exit int) (Verdict, error) {
	dec := json.NewDecoder(bytes.NewReader(bytes.TrimSpace(stdout)))
	var raw traceReport
	if err := dec.Decode(&raw); err != nil {
		return Verdict{}, fmt.Errorf("report is not JSON: %w", err)
	}
	if dec.More() {
		return Verdict{}, errors.New("report has trailing data")
	}
	if raw.Version != 1 {
		return Verdict{}, fmt.Errorf("report version %d", raw.Version)
	}
	kind, wantExit, err := outcomeOf(raw.Outcome.Kind)
	if err != nil {
		return Verdict{}, err
	}
	if exit != wantExit {
		return Verdict{}, fmt.Errorf("exit %d disagrees with outcome %q (expected %d)", exit, raw.Outcome.Kind, wantExit)
	}
	verdict := Verdict{
		kind:     kind,
		exit:     exit,
		model:    raw.Model,
		states:   raw.States,
		matched:  raw.Matched,
		property: raw.Outcome.Name,
	}
	if raw.Outcome.Line != nil {
		verdict.line = *raw.Outcome.Line
	}
	if err := verdict.requireShape(); err != nil {
		return Verdict{}, err
	}
	return verdict, nil
}

func outcomeOf(kind string) (outcomeKind, int, error) {
	switch kind {
	case "matches":
		return outcomeMatches, ExitMatch, nil
	case "diverges":
		return outcomeDiverges, ExitDiverges, nil
	case "invariant":
		return outcomeInvariant, ExitInvariant, nil
	case "step_property":
		return outcomeStepProperty, ExitStepProperty, nil
	case "coverage":
		return outcomeCoverage, ExitCoverage, nil
	case "error":
		return outcomeCheckerError, ExitChecker, nil
	default:
		return outcomeNone, 0, fmt.Errorf("unknown outcome %q", kind)
	}
}

func (v Verdict) requireShape() error {
	switch v.kind {
	case outcomeDiverges, outcomeInvariant, outcomeStepProperty:
		if v.line < 1 {
			return fmt.Errorf("%s report has no line", v.kindName())
		}
	}
	switch v.kind {
	case outcomeInvariant, outcomeStepProperty:
		if v.property == "" {
			return fmt.Errorf("%s report has no property name", v.kindName())
		}
	}
	return nil
}

func (v Verdict) kindName() string {
	switch v.kind {
	case outcomeDiverges:
		return "diverges"
	case outcomeInvariant:
		return "invariant"
	case outcomeStepProperty:
		return "step_property"
	default:
		return "report"
	}
}
