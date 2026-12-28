import gleeunit_spock as spock

pub type Ledger {
  Ledger(free: Int, held: Int)
}

pub fn snapshot(l: Ledger) {
  [#("free", spock.int(l.free)), #("held", spock.int(l.held))]
}

pub fn new(initial_free: Int) -> Ledger {
  let l = Ledger(free: initial_free, held: 0)
  spock.emit_init(snapshot(l))
  l
}

pub fn reserve(l: Ledger) -> Ledger {
  let next = Ledger(free: l.free - 1, held: l.held + 1)
  spock.emit_step("reserve", snapshot(next))
  next
}

pub fn cancel(l: Ledger) -> Ledger {
  let next = Ledger(free: l.free + 1, held: l.held - 1)
  spock.emit_step("cancel", snapshot(next))
  next
}

/// Intentionally buggy cancel: forgets to restore `free`.
pub fn cancel_buggy(l: Ledger) -> Ledger {
  let next = Ledger(free: l.free, held: l.held - 1)
  spock.emit_step("cancel", snapshot(next))
  next
}
