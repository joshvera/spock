package warehouse

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
)

// ErrSealed is returned when an attempt records another step after its trace
// was taken. A sealed recorder cannot affect a later attempt.
var ErrSealed = errors.New("recorder is sealed")

// Recorder is one attempt's observations. NewRecorder is the only constructor,
// and a recorder is not a package-level value, so two attempts do not share one.
type Recorder struct {
	lines  [][]byte
	frozen []byte
	sealed bool
}

// NewRecorder records initial, the state read before any step of this attempt.
func NewRecorder(initial State) (*Recorder, error) {
	line, err := marshalState(initial)
	if err != nil {
		return nil, err
	}
	return &Recorder{lines: [][]byte{line}}, nil
}

// Step records action and the post-state read from the implementation.
// args is empty: reserve and cancel take no argument besides the ledger.
func (r *Recorder) Step(action string, observed State) error {
	if r.sealed {
		return ErrSealed
	}
	if action == "" {
		return errors.New("action name is empty")
	}
	observed = State{Free: observed.Free, Held: observed.Held}
	line, err := json.Marshal(stepRecord{
		Action: action,
		Args:   []struct{}{},
		State:  observed,
	})
	if err != nil {
		return err
	}
	r.lines = append(r.lines, line)
	return nil
}

// NDJSON seals the attempt and returns its JSON lines. A later call returns
// the same bytes. It does not read the ledger again.
func (r *Recorder) NDJSON() []byte {
	if !r.sealed {
		var buf bytes.Buffer
		for _, line := range r.lines {
			buf.Write(line)
			buf.WriteByte('\n')
		}
		r.frozen = buf.Bytes()
		r.lines = nil
		r.sealed = true
	}
	return bytes.Clone(r.frozen)
}

func marshalState(state State) ([]byte, error) {
	line, err := json.Marshal(initRecord{State: State{Free: state.Free, Held: state.Held}})
	if err != nil {
		return nil, fmt.Errorf("record initial state: %w", err)
	}
	return line, nil
}

type initRecord struct {
	State State `json:"state"`
}

type stepRecord struct {
	Action string     `json:"action"`
	Args   []struct{} `json:"args"`
	State  State      `json:"state"`
}
