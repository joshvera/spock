pub type Cancellation {
  ReturnUnit
  DropCredit
}

pub opaque type Warehouse {
  Warehouse(free: Int, held: Int)
}

pub type Snapshot {
  Snapshot(free: Int, held: Int)
}

pub fn new() -> Warehouse {
  Warehouse(free: 2, held: 0)
}

pub fn reserve(warehouse: Warehouse) -> Result(Warehouse, Nil) {
  case warehouse.free > 0 {
    True -> Ok(Warehouse(free: warehouse.free - 1, held: warehouse.held + 1))
    False -> Error(Nil)
  }
}

pub fn cancel(
  warehouse: Warehouse,
  cancellation: Cancellation,
) -> Result(Warehouse, Nil) {
  case warehouse.held > 0 {
    True -> {
      let credit = case cancellation {
        ReturnUnit -> 1
        DropCredit -> 0
      }
      Ok(Warehouse(free: warehouse.free + credit, held: warehouse.held - 1))
    }
    False -> Error(Nil)
  }
}

// Read the implementation, not a model-derived prediction of the next state.
pub fn snapshot(warehouse: Warehouse) -> Snapshot {
  Snapshot(free: warehouse.free, held: warehouse.held)
}
