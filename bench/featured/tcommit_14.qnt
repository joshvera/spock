// Port of the abstract TCommit protocol (specifications/transaction_commit/TCommit.tla).
module tcommit_14 {
  pure val RM = 1.to(14)
  var status: int -> str
  action init = status' = RM.mapBy(_ => "working")
  val canCommit = RM.forall(i => Set("prepared", "committed").contains(status.get(i)))
  val notCommitted = RM.forall(i => status.get(i) != "committed")
  action step = {
    nondet i = RM.oneOf()
    any {
      all { status.get(i) == "working", status' = status.set(i, "prepared") },
      all { status.get(i) == "prepared", canCommit, status' = status.set(i, "committed") },
      all { Set("working", "prepared").contains(status.get(i)), notCommitted, status' = status.set(i, "aborted") },
    }
  }
  val consistent = RM.forall(i => RM.forall(j =>
    not(status.get(i) == "aborted" and status.get(j) == "committed")
  ))
}
