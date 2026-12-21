package stockledger

import "log/slog"

// Ledger is a production stock ledger with zero Spock dependency —
// it only accepts a standard *slog.Logger.
type Ledger struct {
	Free int `json:"free"`
	Held int `json:"held"`
	log  *slog.Logger
}

func New(initialFree int, log *slog.Logger) *Ledger {
	if log == nil {
		log = slog.Default()
	}
	l := &Ledger{Free: initialFree, Held: 0, log: log}
	l.log.Info("init", "free", l.Free, "held", l.Held)
	return l
}

func (l *Ledger) Reserve() {
	l.Free--
	l.Held++
	l.log.Info("reserve", "free", l.Free, "held", l.Held)
}

func (l *Ledger) Cancel() {
	l.Free++
	l.Held--
	l.log.Info("cancel", "free", l.Free, "held", l.Held)
}

// CancelBuggy intentionally drops a unit (forgets to restore Free).
func (l *Ledger) CancelBuggy() {
	l.Held--
	l.log.Info("cancel", "free", l.Free, "held", l.Held)
}
