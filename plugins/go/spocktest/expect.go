package spocktest

import (
	"context"
	"encoding/json"
	"errors"
	"log/slog"
	"sync"
	"testing"
	"time"
)

// ExpectOption configures a Recorder created by Expect.
type ExpectOption func(*expectConfig)

type expectConfig struct {
	opts           Options
	partial        bool
	fieldsDisabled bool
	actionsOnly    bool
	initState      any
	hasInit        bool
	defaultLogger  bool
	minLevel       slog.Level
	slogMapper     SlogMapper
}

// SlogMapper optionally translates a raw slog.Record into a Spock trace event.
// Return ok=false to ignore unrelated log lines.
// Kind must be "init", "step", or "observe".
type SlogMapper func(r slog.Record) (kind string, action string, state any, ok bool)

// Partial relaxes strict coverage defaults (RequireAllActions, RequireAllFields,
// MaxStutters=0) for intentional partial-scenario tests.
func Partial() ExpectOption {
	return func(c *expectConfig) {
		c.partial = true
	}
}

// WithInit pre-seeds the initial state observation before the test runs.
// Useful for systems that only emit transition events and never an init event.
func WithInit(state any) ExpectOption {
	return func(c *expectConfig) {
		c.initState = state
		c.hasInit = true
	}
}

// WithFields controls whether state fields are captured and required.
// Passing false enables action-only mode: slog/recorder steps emit empty `{}`
// states and RequireAllFields is disabled.
func WithFields(enabled bool) ExpectOption {
	return func(c *expectConfig) {
		c.fieldsDisabled = !enabled
		c.actionsOnly = !enabled
	}
}

// WithDefaultLogger installs the Recorder's slog.Logger as slog.Default() for
// the duration of the test and restores the previous default in t.Cleanup.
// Do not combine WithDefaultLogger with t.Parallel().
func WithDefaultLogger() ExpectOption {
	return func(c *expectConfig) {
		c.defaultLogger = true
	}
}

// WithSlogLevel sets the minimum slog.Level captured by Recorder.Logger()
// (defaults to slog.LevelDebug so debug state-transition logs are captured).
func WithSlogLevel(level slog.Level) ExpectOption {
	return func(c *expectConfig) {
		c.minLevel = level
	}
}

// WithSlogMapper registers an optional mapper for translating prose slog
// messages into Spock trace events.
func WithSlogMapper(fn SlogMapper) ExpectOption {
	return func(c *expectConfig) {
		c.slogMapper = fn
	}
}

// WithSpockBin overrides the path to the `spock` executable.
func WithSpockBin(path string) ExpectOption {
	return func(c *expectConfig) {
		c.opts.SpockBin = path
	}
}

// WithRoot overrides the `--root` import directory passed to `spock trace`.
func WithRoot(dir string) ExpectOption {
	return func(c *expectConfig) {
		c.opts.Root = dir
	}
}

// WithTimeout overrides the subprocess timeout (default 30s).
func WithTimeout(d time.Duration) ExpectOption {
	return func(c *expectConfig) {
		c.opts.Timeout = d
	}
}

// WithCoverage attaches a suite-wide CoverageTracker.
func WithCoverage(tracker *CoverageTracker) ExpectOption {
	return func(c *expectConfig) {
		c.opts.Coverage = tracker
	}
}

// WithRequireActions requires specific action names.
func WithRequireActions(actions ...string) ExpectOption {
	return func(c *expectConfig) {
		c.opts.RequireActions = append(c.opts.RequireActions, actions...)
	}
}

// WithRequireFields requires specific state field names.
func WithRequireFields(fields ...string) ExpectOption {
	return func(c *expectConfig) {
		c.opts.RequireFields = append(c.opts.RequireFields, fields...)
	}
}

// WithMaxStutters overrides `--max-stutters`.
func WithMaxStutters(n int) ExpectOption {
	return func(c *expectConfig) {
		c.opts.MaxStutters = IntPtr(n)
	}
}

// WithDaemon submits trace checks to `spockd` (`--daemon`) for warm JIT reuse.
func WithDaemon() ExpectOption {
	return func(c *expectConfig) {
		c.opts.Daemon = true
		c.opts.NoDaemon = false
	}
}

// WithNoDaemon forces local execution (`--no-daemon`) even if `spockd` is running.
func WithNoDaemon() ExpectOption {
	return func(c *expectConfig) {
		c.opts.NoDaemon = true
		c.opts.Daemon = false
	}
}

// WithSocket overrides the `spockd` Unix domain socket path (`--socket`).
func WithSocket(path string) ExpectOption {
	return func(c *expectConfig) {
		c.opts.Socket = path
	}
}

// Recorder collects trace observations during a test and automatically checks
// conformance against a Spock model in t.Cleanup.
// Recorder is safe for concurrent use by multiple goroutines (including under -race).
type Recorder struct {
	tb          testing.TB
	trace       *Trace
	actionsOnly bool
	minLevel    slog.Level
	slogMapper  SlogMapper

	mu         sync.Mutex
	closed     bool
	recordErrs []error
}

// Expect starts a trace Recorder for `specPath` and `model` and registers a
// t.Cleanup hook that runs `spock trace` automatically when the test ends.
//
// By default, strict coverage gates are enabled (RequireAllActions=true,
// RequireAllFields=true, MaxStutters=0). Pass Partial() or WithFields(false)
// to relax them.
//
// If the test has already failed (t.Failed()), the cleanup check is skipped so
// normal Go assertion failures are not obscured.
func Expect(tb testing.TB, specPath, model string, opts ...ExpectOption) *Recorder {
	tb.Helper()

	cfg := expectConfig{
		opts: Options{
			Model: model,
		},
		minLevel: slog.LevelDebug,
	}
	for _, fn := range opts {
		if fn != nil {
			fn(&cfg)
		}
	}

	if !cfg.partial {
		cfg.opts.RequireAllActions = true
		if !cfg.fieldsDisabled {
			cfg.opts.RequireAllFields = true
		}
		if cfg.opts.MaxStutters == nil {
			cfg.opts.MaxStutters = IntPtr(0)
		}
	}

	rec := &Recorder{
		tb:          tb,
		trace:       NewTrace(),
		actionsOnly: cfg.actionsOnly,
		minLevel:    cfg.minLevel,
		slogMapper:  cfg.slogMapper,
	}

	if cfg.hasInit {
		state := cfg.initState
		if rec.actionsOnly || state == nil {
			state = map[string]any{}
		}
		if err := rec.trace.Init(state); err != nil {
			tb.Fatalf("spocktest: WithInit: %v", err)
		}
	}

	if cfg.defaultLogger {
		prev := slog.Default()
		slog.SetDefault(rec.Logger())
		tb.Cleanup(func() {
			slog.SetDefault(prev)
		})
	}

	tb.Cleanup(func() {
		tb.Helper()
		rec.mu.Lock()
		rec.closed = true
		errs := append([]error(nil), rec.recordErrs...)
		rec.mu.Unlock()

		if tb.Failed() {
			return
		}
		if len(errs) > 0 {
			tb.Fatalf("spocktest: slog recording error: %v", errors.Join(errs...))
			return
		}
		AssertConforms(tb, rec.trace, specPath, cfg.opts)
	})

	return rec
}

// Init records the initial state observation (any Go struct or map[string]any).
func (r *Recorder) Init(state any) {
	r.tb.Helper()
	if r.actionsOnly || state == nil {
		state = map[string]any{}
	}
	if err := r.trace.Init(state); err != nil {
		r.tb.Fatalf("%v", err)
	}
}

// Step records a named action and post-state observation (any Go struct or map[string]any).
func (r *Recorder) Step(action string, state any, args ...any) {
	r.tb.Helper()
	if r.actionsOnly || state == nil {
		state = map[string]any{}
	}
	if err := r.trace.Step(action, state, args...); err != nil {
		r.tb.Fatalf("%v", err)
	}
}

// Observe records an unlabeled state observation.
func (r *Recorder) Observe(state any) {
	r.tb.Helper()
	if r.actionsOnly || state == nil {
		state = map[string]any{}
	}
	if err := r.trace.Observe(state); err != nil {
		r.tb.Fatalf("%v", err)
	}
}

// Trace returns the underlying *Trace for advanced inspection or explicit Check calls.
func (r *Recorder) Trace() *Trace {
	return r.trace
}

// Logger returns a *slog.Logger that feeds structured log records into this Recorder.
// Safe for t.Parallel() tests when passed into the system under test.
func (r *Recorder) Logger() *slog.Logger {
	return slog.New(r.Handler())
}

func (r *Recorder) recordError(err error) error {
	if err == nil {
		return nil
	}
	r.mu.Lock()
	if !r.closed {
		r.recordErrs = append(r.recordErrs, err)
	}
	r.mu.Unlock()
	return err
}

// Handler returns a slog.Handler backed by this Recorder.
func (r *Recorder) Handler() slog.Handler {
	return &slogHandler{rec: r}
}

type slogHandler struct {
	rec    *Recorder
	attrs  []slog.Attr
	groups []string
}

func (h *slogHandler) Enabled(_ context.Context, level slog.Level) bool {
	return level >= h.rec.minLevel
}

func (h *slogHandler) Handle(_ context.Context, record slog.Record) error {
	h.rec.mu.Lock()
	closed := h.rec.closed
	h.rec.mu.Unlock()
	if closed {
		return nil
	}

	if h.rec.slogMapper != nil {
		kind, action, state, ok := h.rec.slogMapper(record)
		if !ok {
			return nil
		}
		if h.rec.actionsOnly || state == nil {
			state = map[string]any{}
		}
		switch kind {
		case "init":
			return h.rec.recordError(h.rec.trace.Init(state))
		case "observe":
			return h.rec.recordError(h.rec.trace.Observe(state))
		default:
			return h.rec.recordError(h.rec.trace.Step(action, state))
		}
	}

	state := map[string]any{}
	if !h.rec.actionsOnly {
		for _, a := range h.attrs {
			addAttr(state, h.groups, a)
		}
		record.Attrs(func(a slog.Attr) bool {
			addAttr(state, h.groups, a)
			return true
		})
	}

	msg := record.Message
	switch {
	case msg == "init":
		return h.rec.recordError(h.rec.trace.Init(state))
	case msg == "start" && h.rec.trace.Len() == 0:
		return h.rec.recordError(h.rec.trace.Init(state))
	case msg == "observe" || msg == "":
		return h.rec.recordError(h.rec.trace.Observe(state))
	default:
		return h.rec.recordError(h.rec.trace.Step(msg, state))
	}
}

func (h *slogHandler) WithAttrs(attrs []slog.Attr) slog.Handler {
	cp := make([]slog.Attr, 0, len(h.attrs)+len(attrs))
	cp = append(cp, h.attrs...)
	cp = append(cp, attrs...)
	return &slogHandler{rec: h.rec, attrs: cp, groups: h.groups}
}

func (h *slogHandler) WithGroup(name string) slog.Handler {
	if name == "" {
		return h
	}
	next := make([]string, len(h.groups)+1)
	copy(next, h.groups)
	next[len(h.groups)] = name
	return &slogHandler{rec: h.rec, attrs: h.attrs, groups: next}
}

func addAttr(dst map[string]any, groups []string, a slog.Attr) {
	a.Value = a.Value.Resolve()
	if a.Equal(slog.Attr{}) {
		return
	}
	target := dst
	for _, g := range groups {
		sub, ok := target[g].(map[string]any)
		if !ok {
			sub = map[string]any{}
			target[g] = sub
		}
		target = sub
	}
	if a.Value.Kind() == slog.KindGroup && a.Key == "" {
		for _, sub := range a.Value.Group() {
			addAttr(target, nil, sub)
		}
		return
	}
	if a.Key == "" {
		return
	}
	val, ok := sanitizeSlogValue(a.Value)
	if !ok {
		return
	}
	target[a.Key] = val
}

func sanitizeSlogValue(v slog.Value) (any, bool) {
	switch v.Kind() {
	case slog.KindBool:
		return v.Bool(), true
	case slog.KindInt64:
		return v.Int64(), true
	case slog.KindUint64:
		return v.Uint64(), true
	case slog.KindFloat64:
		return v.Float64(), true
	case slog.KindString:
		return v.String(), true
	case slog.KindDuration:
		return v.Duration().String(), true
	case slog.KindTime:
		return v.Time().Format(time.RFC3339Nano), true
	case slog.KindGroup:
		m := map[string]any{}
		for _, a := range v.Group() {
			addAttr(m, nil, a)
		}
		return m, true
	case slog.KindAny:
		raw := v.Any()
		if raw == nil {
			return nil, true
		}
		// Safely drop non-JSON-encodable values (funcs, chans, etc.)
		if _, err := json.Marshal(raw); err != nil {
			return nil, false
		}
		return raw, true
	default:
		return nil, false
	}
}
