package warehouse

import "fmt"

// State is the ledger's own view of its stock after a step.
type State struct {
	Free int `json:"free"`
	Held int `json:"held"`
}

// Warehouse is a stock ledger. Cancel returns credit units to free stock.
// A correct ledger credits one unit. InjectDroppedCredit forgets that credit;
// Repair puts it back. Both changes are read from this value at cancel time,
// not from a model.
type Warehouse struct {
	free   int
	held   int
	credit int
}

// Open starts a ledger that owns stock free units and holds nothing.
func Open(stock int) (*Warehouse, error) {
	if stock < 0 {
		return nil, fmt.Errorf("stock %d is negative", stock)
	}
	return &Warehouse{free: stock, held: 0, credit: 1}, nil
}

// Reserve moves one free unit into held.
func (w *Warehouse) Reserve() error {
	if w.free < 1 {
		return fmt.Errorf("reserve: no free units (free=%d held=%d)", w.free, w.held)
	}
	w.free--
	w.held++
	return nil
}

// Cancel releases one held unit and credits free by the ledger's current credit.
func (w *Warehouse) Cancel() error {
	if w.held < 1 {
		return fmt.Errorf("cancel: nothing held (free=%d held=%d)", w.free, w.held)
	}
	w.held--
	w.free += w.credit
	return nil
}

// Snapshot reads the ledger. Callers record this value; they do not derive it
// from the model.
func (w *Warehouse) Snapshot() State {
	return State{Free: w.free, Held: w.held}
}

// InjectDroppedCredit makes a later cancel forget to return the unit.
func (w *Warehouse) InjectDroppedCredit() {
	w.credit = 0
}

// Repair restores the credit a cancel must return.
func (w *Warehouse) Repair() {
	w.credit = 1
}
