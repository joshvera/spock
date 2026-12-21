package stockledger_test

import (
	"os"
	"testing"

	"github.com/leostera/spock/plugins/go/spocktest"
	stockledger "github.com/leostera/spock/plugins/go/spocktest/examples/stock_ledger"
)

func requireFailingExamples(t *testing.T) {
	t.Helper()
	if os.Getenv("SPOCK_FAILING_EXAMPLES") == "" {
		t.Skip("set SPOCK_FAILING_EXAMPLES=1 to run intentionally failing Spock examples")
	}
}

func TestFailingDivergence(t *testing.T) {
	requireFailingExamples(t)
	rec := spocktest.Expect(t, specPath, "conserved")

	l := stockledger.New(2, rec.Logger())
	l.Reserve()
	l.CancelBuggy()
}

func TestFailingInvariantViolation(t *testing.T) {
	requireFailingExamples(t)
	rec := spocktest.Expect(t, specPath, "lost_unit")

	l := stockledger.New(2, rec.Logger())
	l.Reserve()
	l.CancelBuggy()
}

func TestFailingCoverageGate(t *testing.T) {
	requireFailingExamples(t)
	rec := spocktest.Expect(t, specPath, "conserved")

	l := stockledger.New(2, rec.Logger())
	l.Reserve()
}
