---- MODULE EarlyStopOrder ----
\* Minimal ±1 distinct-state count mismatch reproducer (derived from
\* supabase/realtime rollcall/tla/Presence1.tla + Presence1_w1.cfg).
\*
\* With UniqueRefs = FALSE, both TLC and Spock find `OwnedOnce` violated at depth 3:
\*   TLC:   7 distinct states (8 generated)  -- iterates r outer: (n1,r1), (n2,r1), (n1,r2), (n2,r2)
\*   Spock: 8 distinct states (9 generated)  -- iterates n outer: (n1,r1), (n1,r2), (n2,r1), (n2,r2)
\* With UniqueRefs = TRUE (exhaustive `ok`), both report identical distinct state counts.
CONSTANTS Nodes, Refs, UniqueRefs
VARIABLES local, used
vars == <<local, used>>

Init ==
  /\ local = [n \in Nodes |-> {}]
  /\ used = {}

Track(n, r) ==
  /\ UniqueRefs => r \notin used
  /\ local' = [local EXCEPT ![n] = local[n] \cup {r}]
  /\ used' = used \cup {r}

Untrack(n, r) ==
  /\ r \in local[n]
  /\ local' = [local EXCEPT ![n] = local[n] \ {r}]
  /\ UNCHANGED used

Next == \E n \in Nodes, r \in Refs : Track(n, r) \/ Untrack(n, r)
Spec == Init /\ [][Next]_vars
OwnedOnce == \A n, m \in Nodes : n /= m => local[n] \cap local[m] = {}
====
