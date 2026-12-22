package spocktest

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"strings"
)

const (
	driveInitBufBytes = 64 << 10
	driveMaxLineBytes = 4 << 20
)

// ResetRequest is sent by `spock test` (`mode = drive`) and `spock trace drive`
// at the start of every run and every `ddmin` shrink replay.
type ResetRequest struct {
	Run    int            `json:"run"`
	Seed   uint64         `json:"seed"`
	Faults map[string]int `json:"faults,omitempty"`
}

// StepRequest is sent by `spock test` (`mode = drive`) and `spock trace drive`
// for each model-enabled action step.
type StepRequest struct {
	// Action is the short action name with any `Type::` / `mod::` prefix stripped
	// (e.g. "reserve" for "State::reserve").
	Action string
	// RawAction is the full qualified action name sent by spock (e.g. "State::reserve").
	RawAction string
	// Args holds the raw JSON-encoded positional action arguments.
	Args []json.RawMessage
}

// Driver handles closed-loop model-driven test commands from `spock test` (`mode = drive`)
// or `spock trace drive`.
//
// Reset and Step return the observable state snapshot (any struct or map[string]any
// that marshals to a JSON object) or an error reported back as `{"error":"..."}`.
type Driver interface {
	Reset(req ResetRequest) (any, error)
	Step(req StepRequest) (any, error)
}

// DriverFuncs adapts plain functions into a Driver.
type DriverFuncs struct {
	ResetFunc func(req ResetRequest) (any, error)
	StepFunc  func(req StepRequest) (any, error)
}

// Reset calls ResetFunc.
func (f DriverFuncs) Reset(req ResetRequest) (any, error) {
	if f.ResetFunc == nil {
		return nil, errors.New("spocktest: ResetFunc is nil")
	}
	return f.ResetFunc(req)
}

// Step calls StepFunc.
func (f DriverFuncs) Step(req StepRequest) (any, error) {
	if f.StepFunc == nil {
		return nil, errors.New("spocktest: StepFunc is nil")
	}
	return f.StepFunc(req)
}

// ShortAction strips any module or type prefix up to the last "::"
// (e.g. "State::reserve" -> "reserve").
func ShortAction(action string) string {
	if idx := strings.LastIndex(action, "::"); idx >= 0 {
		return action[idx+2:]
	}
	return action
}

// DecodeArg unmarshals the positional JSON argument at index into type T.
func DecodeArg[T any](args []json.RawMessage, index int) (T, error) {
	var zero T
	if index < 0 || index >= len(args) {
		return zero, fmt.Errorf("spocktest: missing argument %d (have %d)", index, len(args))
	}
	var out T
	if err := json.Unmarshal(args[index], &out); err != nil {
		return zero, fmt.Errorf("spocktest: argument %d: %w", index, err)
	}
	return out, nil
}

type wireRequest struct {
	Op     string            `json:"op"`
	Run    int               `json:"run"`
	Seed   uint64            `json:"seed"`
	Faults map[string]int    `json:"faults,omitempty"`
	Action string            `json:"action,omitempty"`
	Args   []json.RawMessage `json:"args,omitempty"`
}

type wireResponse struct {
	State json.RawMessage `json:"state,omitempty"`
	Error string          `json:"error,omitempty"`
}

// ServeDrive runs the line-delimited JSON stdio protocol for `spock test`
// (`mode = drive`) and `spock trace drive` until `{"op":"quit"}`, EOF, or ctx cancellation.
func ServeDrive(ctx context.Context, in io.Reader, out io.Writer, d Driver) error {
	if d == nil {
		return errors.New("spocktest: driver must not be nil")
	}
	scanner := bufio.NewScanner(in)
	scanner.Buffer(make([]byte, 0, driveInitBufBytes), driveMaxLineBytes)
	enc := json.NewEncoder(out)
	enc.SetEscapeHTML(false)

	for scanner.Scan() {
		if err := ctx.Err(); err != nil {
			return err
		}
		line := bytes.TrimSpace(scanner.Bytes())
		if len(line) == 0 {
			continue
		}

		var req wireRequest
		if err := json.Unmarshal(line, &req); err != nil {
			if encErr := enc.Encode(wireResponse{Error: fmt.Sprintf("invalid json: %v", err)}); encErr != nil {
				return encErr
			}
			continue
		}

		switch req.Op {
		case "reset":
			state, err := callDriverSafe(func() (any, error) {
				return d.Reset(ResetRequest{
					Run:    req.Run,
					Seed:   req.Seed,
					Faults: req.Faults,
				})
			})
			if err := writeDriveResult(enc, state, err); err != nil {
				return err
			}
		case "step":
			state, err := callDriverSafe(func() (any, error) {
				return d.Step(StepRequest{
					Action:    ShortAction(req.Action),
					RawAction: req.Action,
					Args:      req.Args,
				})
			})
			if err := writeDriveResult(enc, state, err); err != nil {
				return err
			}
		case "quit":
			return nil
		default:
			if encErr := enc.Encode(wireResponse{Error: fmt.Sprintf("unknown op %q", req.Op)}); encErr != nil {
				return encErr
			}
		}
	}
	return scanner.Err()
}

// DriveMain runs d against os.Stdin and os.Stdout for a `mode = drive` binary
// entrypoint (`func main()`), exiting with status 1 if a fatal I/O error occurs.
func DriveMain(d Driver) {
	if err := ServeDrive(context.Background(), os.Stdin, os.Stdout, d); err != nil {
		fmt.Fprintf(os.Stderr, "spocktest drive: %v\n", err)
		os.Exit(1)
	}
}

func callDriverSafe(fn func() (any, error)) (state any, err error) {
	defer func() {
		if r := recover(); r != nil {
			state = nil
			err = fmt.Errorf("panic: %v", r)
		}
	}()
	return fn()
}

func writeDriveResult(enc *json.Encoder, state any, opErr error) error {
	if opErr != nil {
		return enc.Encode(wireResponse{Error: opErr.Error()})
	}
	if state == nil {
		return enc.Encode(wireResponse{Error: "driver returned nil state"})
	}
	raw, err := json.Marshal(state)
	if err != nil {
		return enc.Encode(wireResponse{Error: fmt.Sprintf("marshal state: %v", err)})
	}
	trimmed := bytes.TrimSpace(raw)
	if len(trimmed) == 0 || trimmed[0] != '{' {
		return enc.Encode(wireResponse{Error: "state must serialize to a JSON object"})
	}
	return enc.Encode(wireResponse{State: trimmed})
}
