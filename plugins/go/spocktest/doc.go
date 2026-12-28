// Package spocktest records execution traces from Go programs and validates
// them against Spock specifications using `spock trace --json`, and provides
// `ServeDrive`/`DriveMain` helpers for `spock test` (`mode = drive`) stdio drivers.
//
// Typical usage inside a Go test:
//
//	func TestWarehouseConforms(t *testing.T) {
//		tr := spocktest.NewTrace()
//		_ = tr.Init(map[string]any{"free": 2, "held": 0})
//		_ = tr.Step("reserve", map[string]any{"free": 1, "held": 1})
//		_ = tr.Step("cancel", map[string]any{"free": 2, "held": 0})
//
//		spocktest.AssertConforms(t, tr, "specs/stock_ledger.spock", spocktest.Options{
//			Model:             "conserved",
//			RequireAllActions: true,
//			RequireAllFields:  true,
//		})
//	}
package spocktest
