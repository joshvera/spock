module ewd426_7 {
  import self_stabilization(N = 6, K = 7).*

  // TLA+ TokenRing.tla checks the counter pattern modulo 7, not only the number of tokens.
  val typeOK = system.keys() == 0.to(6) and 0.to(6).forall(j => 0.to(6).contains(system.get(j)))
  val uniqueToken = 0.to(7).exists(i => and {
      0.to(i - 1).forall(j => system.get(j) == system.get(0)),
      i.to(6).forall(j => system.get(j) == (system.get(0) + 6) % 7),
  })
  temporal stab = step.weakFair(Set(system)) implies eventually(always(uniqueToken))
}
