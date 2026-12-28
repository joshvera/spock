package spocktest

import "testing"

func TestBudgetReportExits20(t *testing.T) {
	stdout := []byte(`{"version":1,"spec":"s.spock","model":"m","trace":"-","outcome":{"kind":"error","message":"the run could be in more than 1 states","cause":"budget"},"states":2,"matched":1,"behavior":[]}`)
	report, err := parseReport(stdout, 20, "")
	if err != nil {
		t.Fatal(err)
	}
	if report.ExitCode != 20 || report.Outcome.Kind != "error" {
		t.Fatalf("expected exit 20/error, got %d/%q", report.ExitCode, report.Outcome.Kind)
	}
}
