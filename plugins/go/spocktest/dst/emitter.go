package dst

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"sync"
)

// Emitter writes buffered JSON-lines (JSONL) execution traces to an io.Writer
// (typically os.Stdout) for validation by spock test (mode = dst).
// Emitter is safe for concurrent use by multiple goroutines.
type Emitter struct {
	mu  sync.Mutex
	buf *bufio.Writer
	err error
}

// NewEmitter returns a buffered JSONL trace Emitter writing to w.
func NewEmitter(w io.Writer) *Emitter {
	return &Emitter{
		buf: bufio.NewWriterSize(w, 8192),
	}
}

// StdoutEmitter returns a buffered JSONL trace Emitter writing to os.Stdout.
func StdoutEmitter() *Emitter {
	return NewEmitter(os.Stdout)
}

type initLine struct {
	State json.RawMessage `json:"state"`
}

type stepLine struct {
	Action string          `json:"action"`
	Args   []any           `json:"args"`
	State  json.RawMessage `json:"state"`
}

// Init emits the initial state line: {"state": ...}.
func (e *Emitter) Init(state any) error {
	rawState, err := marshalStateObject(state)
	if err != nil {
		return e.recordErr(fmt.Errorf("dst: init state: %w", err))
	}
	return e.writeRecord(initLine{State: rawState})
}

// Step emits a named action transition with positional arguments:
// {"action": ..., "args": [...], "state": ...}.
func (e *Emitter) Step(action string, args []any, state any) error {
	if action == "" {
		return e.recordErr(errors.New("dst: action name must not be empty"))
	}
	rawState, err := marshalStateObject(state)
	if err != nil {
		return e.recordErr(fmt.Errorf("dst: step %q state: %w", action, err))
	}
	if args == nil {
		args = []any{}
	}
	return e.writeRecord(stepLine{
		Action: action,
		Args:   args,
		State:  rawState,
	})
}

// Step0 emits a zero-argument action transition:
// {"action": ..., "args": [], "state": ...}.
func (e *Emitter) Step0(action string, state any) error {
	return e.Step(action, []any{}, state)
}

// Flush flushes all buffered trace lines to the underlying writer.
func (e *Emitter) Flush() error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if err := e.buf.Flush(); err != nil {
		if e.err == nil {
			e.err = err
		}
		return err
	}
	return nil
}

// Err returns the first error encountered while encoding or writing trace lines.
func (e *Emitter) Err() error {
	e.mu.Lock()
	defer e.mu.Unlock()
	return e.err
}

func (e *Emitter) recordErr(err error) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.err == nil {
		e.err = err
	}
	return err
}

func (e *Emitter) writeRecord(v any) error {
	var line bytes.Buffer
	enc := json.NewEncoder(&line)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(v); err != nil {
		return e.recordErr(fmt.Errorf("dst: encode trace line: %w", err))
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	if _, err := e.buf.Write(line.Bytes()); err != nil {
		if e.err == nil {
			e.err = err
		}
		return err
	}
	return nil
}

func marshalStateObject(state any) (json.RawMessage, error) {
	if state == nil {
		return nil, errors.New("state must not be nil")
	}
	raw, err := json.Marshal(state)
	if err != nil {
		return nil, err
	}
	trimmed := bytes.TrimSpace(raw)
	if len(trimmed) == 0 || trimmed[0] != '{' {
		return nil, errors.New("state must serialize to a JSON object")
	}
	return json.RawMessage(trimmed), nil
}
