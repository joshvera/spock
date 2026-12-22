package stockledger_test

import (
	"testing"

	"github.com/leostera/spock/plugins/go/spocktest"
	stockledger "github.com/leostera/spock/plugins/go/spocktest/examples/stock_ledger"
)

const specPath = "spec/stock_ledger.spock"

func TestLedgerConformsViaSlog(t *testing.T) {
	t.Parallel()
	rec := spocktest.Expect(t, specPath, "conserved")

	l := stockledger.New(2, rec.Logger())
	l.Reserve()
	l.Cancel()
}

func TestLedgerPartialOptOut(t *testing.T) {
	t.Parallel()
	rec := spocktest.Expect(t, specPath, "conserved", spocktest.Partial())

	l := stockledger.New(2, rec.Logger())
	l.Reserve()
}

func TestLedgerConformsViaStructs(t *testing.T) {
	t.Parallel()
	rec := spocktest.Expect(t, specPath, "conserved")

	type snap struct {
		Free int `json:"free"`
		Held int `json:"held"`
	}
	rec.Init(snap{Free: 2, Held: 0})
	rec.Step("reserve", snap{Free: 1, Held: 1})
	rec.Step("cancel", snap{Free: 2, Held: 0})
}
