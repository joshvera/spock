package dst

import (
	"encoding/json"
	"os"
	"strconv"
	"strings"
)

// EnvSeed reads SPOCK_SEED from the environment as an unsigned 64-bit integer.
// It returns 0 if the variable is unset or invalid.
func EnvSeed() uint64 {
	raw := strings.TrimSpace(os.Getenv("SPOCK_SEED"))
	if raw == "" {
		return 0
	}
	v, err := strconv.ParseUint(raw, 10, 64)
	if err != nil {
		return 0
	}
	return v
}

// EnvSteps reads SPOCK_STEPS from the environment as a non-negative integer,
// returning defaultSteps if unset, negative, or invalid.
func EnvSteps(defaultSteps int) int {
	raw := strings.TrimSpace(os.Getenv("SPOCK_STEPS"))
	if raw == "" {
		return defaultSteps
	}
	v, err := strconv.Atoi(raw)
	if err != nil || v < 0 {
		return defaultSteps
	}
	return v
}

// EnvFaults parses SPOCK_FAULTS as a JSON object. It returns an empty non-nil
// map if the variable is unset or cannot be decoded as a JSON object.
func EnvFaults() map[string]any {
	raw := strings.TrimSpace(os.Getenv("SPOCK_FAULTS"))
	if raw == "" {
		return map[string]any{}
	}
	var out map[string]any
	if err := json.Unmarshal([]byte(raw), &out); err != nil || out == nil {
		return map[string]any{}
	}
	return out
}

// FaultInt extracts an integer parameter from a faults map returned by EnvFaults,
// falling back to defaultVal when the key is missing or not numeric.
func FaultInt(faults map[string]any, key string, defaultVal int) int {
	if faults == nil {
		return defaultVal
	}
	v, ok := faults[key]
	if !ok {
		return defaultVal
	}
	switch n := v.(type) {
	case float64:
		return int(n)
	case int:
		return n
	case int64:
		return int(n)
	case uint64:
		return int(n)
	case json.Number:
		if i, err := n.Int64(); err == nil {
			return int(i)
		}
	}
	return defaultVal
}

// Uint64Ptr returns a pointer to v, useful for optional quota arguments such as
// Ctl.VFSSetMaxBytes(dst.Uint64Ptr(4096)).
func Uint64Ptr(v uint64) *uint64 {
	return &v
}
