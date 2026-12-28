package spocktest

import (
	"fmt"
	"sort"
	"strings"
	"sync"
	"testing"
)

// CoverageRequirement defines aggregate coverage gates across one or more traces.
type CoverageRequirement struct {
	RequireAllActions bool
	RequireActions    []string
	RequireAllFields  bool
	RequireFields     []string
	MaxStutters       *int
}

// CoverageResult summarizes whether a CoverageRequirement passed.
type CoverageResult struct {
	OK             bool
	MissingActions []string
	MissingFields  []string
	Stutters       int
	Message        string
}

// CoverageTracker accumulates action, field, and stutter coverage across multiple tests.
// It is safe for concurrent use by parallel Go tests.
type CoverageTracker struct {
	mu          sync.Mutex
	traces      int
	lines       int
	stutters    int
	actions     map[string]struct{}
	leafActions map[string]struct{}
	fields      map[string]struct{}
	specFields  map[string]struct{}
}

// NewCoverageTracker creates a new suite-level coverage tracker.
func NewCoverageTracker() *CoverageTracker {
	return &CoverageTracker{
		actions:     make(map[string]struct{}),
		leafActions: make(map[string]struct{}),
		fields:      make(map[string]struct{}),
		specFields:  make(map[string]struct{}),
	}
}

// Record incorporates a completed trace report's coverage into the tracker.
func (c *CoverageTracker) Record(report *Report) {
	if report == nil {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	c.traces++
	c.lines += report.States
	if report.Coverage == nil {
		return
	}
	c.stutters += report.Coverage.Stutters
	for _, a := range report.Coverage.Actions {
		c.actions[a] = struct{}{}
	}
	for _, a := range report.Coverage.LeafActions {
		c.leafActions[a] = struct{}{}
	}
	for _, f := range report.Coverage.ObservedFields {
		c.fields[f] = struct{}{}
	}
	for _, f := range report.Coverage.SpecFields {
		c.specFields[f] = struct{}{}
	}
}

// Check evaluates req against the coverage recorded so far.
func (c *CoverageTracker) Check(req CoverageRequirement) CoverageResult {
	c.mu.Lock()
	defer c.mu.Unlock()

	if c.traces == 0 {
		return CoverageResult{
			OK:      false,
			Message: "spock coverage failed: no traces recorded",
		}
	}

	missingActionsSet := make(map[string]struct{})
	if req.RequireAllActions {
		for a := range c.leafActions {
			if _, ok := c.actions[a]; !ok {
				missingActionsSet[a] = struct{}{}
			}
		}
	}
	for _, wanted := range req.RequireActions {
		if !actionMatched(c.actions, wanted) {
			missingActionsSet[wanted] = struct{}{}
		}
	}

	missingFieldsSet := make(map[string]struct{})
	if req.RequireAllFields {
		for f := range c.specFields {
			if _, ok := c.fields[f]; !ok {
				missingFieldsSet[f] = struct{}{}
			}
		}
	}
	for _, wanted := range req.RequireFields {
		if !fieldMatched(c.fields, c.specFields, wanted) {
			missingFieldsSet[wanted] = struct{}{}
		}
	}

	missingActions := sortedKeys(missingActionsSet)
	missingFields := sortedKeys(missingFieldsSet)

	var problems []string
	if len(missingActions) > 0 {
		problems = append(problems, "missing actions: "+strings.Join(missingActions, ", "))
	}
	if len(missingFields) > 0 {
		problems = append(problems, "missing fields: "+strings.Join(missingFields, ", "))
	}
	if req.MaxStutters != nil && c.stutters > *req.MaxStutters {
		problems = append(problems, fmt.Sprintf("stutters %d exceeded max %d", c.stutters, *req.MaxStutters))
	}

	if len(problems) == 0 {
		return CoverageResult{
			OK:       true,
			Stutters: c.stutters,
			Message:  fmt.Sprintf("spock coverage ok (%d/%d actions, %d/%d fields, %d stutters)", len(c.actions), len(c.leafActions), len(c.fields), len(c.specFields), c.stutters),
		}
	}
	return CoverageResult{
		OK:             false,
		MissingActions: missingActions,
		MissingFields:  missingFields,
		Stutters:       c.stutters,
		Message:        "spock coverage failed: " + strings.Join(problems, "; "),
	}
}

// AssertCoverage fails the test if req is not satisfied.
func (c *CoverageTracker) AssertCoverage(t testing.TB, req CoverageRequirement) {
	t.Helper()
	res := c.Check(req)
	if !res.OK {
		t.Fatal(res.Message)
	}
}

func actionMatched(observed map[string]struct{}, wanted string) bool {
	if _, ok := observed[wanted]; ok {
		return true
	}
	suffix := "::" + wanted
	for name := range observed {
		if strings.HasSuffix(name, suffix) {
			return true
		}
	}
	return false
}

func fieldMatched(observed, specFields map[string]struct{}, wanted string) bool {
	if _, ok := observed[wanted]; ok {
		return true
	}
	prefix := wanted + "."
	found := false
	for field := range specFields {
		if strings.HasPrefix(field, prefix) {
			found = true
			if _, ok := observed[field]; !ok {
				return false
			}
		}
	}
	return found
}

func sortedKeys(m map[string]struct{}) []string {
	if len(m) == 0 {
		return nil
	}
	out := make([]string, 0, len(m))
	for k := range m {
		out = append(out, k)
	}
	sort.Strings(out)
	return out
}
