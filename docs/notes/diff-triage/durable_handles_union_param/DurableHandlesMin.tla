---- MODULE DurableHandlesMin ----
\* Minimal reproducer for microsoft/duroxide DurableHandles.tla
\* (ProtocolDropTrace.cfg & ProtocolRefusal.cfg).
\*
\* TLC finds `Inv` violated at 9 distinct states (rc=12).
\* `spock migrate` succeeds cleanly (rc=0) but narrows `reply_msg(s)` to `s: High`
\* instead of the widened sum `UnionVal` (`High | Atom | Int`), emitting a partial
\* match `VHigh { val } => val, _ => choose _missing in {} { true }` at the call
\* site in `reply`. `spock check` then aborts at runtime (rc=150) on the first
\* legacy ("l") element before reaching the invariant violation.
CONSTANTS Slots, NoW, Mode
VARIABLE kids, pq, cq

Protocol == Mode = "Detach"
High == [e : {1}, n : {1}]
NoMsg == [t |-> "none"]
TickMsg == [t |-> "tick"]
NoId == [tag |-> "none", s |-> NoW]
ReplyMsg(s) == [t |-> "reply", s |-> s]
Link(x) == IF x.tag = "h" THEN [pe |-> 1, pid |-> [e |-> 1, n |-> 1]] ELSE [pe |-> 1, pid |-> x.s]
StartC(x) == IF Protocol THEN [t |-> "start", id |-> x, echo |-> Link(x)] ELSE [t |-> "start", id |-> x]
Decode(m) == IF m.s \in High THEN m.s.e ELSE 0
Reply(k) == IF Protocol THEN ReplyMsg(k.echo.pid) ELSE ReplyMsg(k.id.s)

Init ==
  /\ kids = {}
  /\ pq = {TickMsg}
  /\ cq = {StartC([tag |-> tag, s |-> IF tag = "h" THEN 1 ELSE s]) : tag \in {"h", "l"}, s \in Slots}
          \cup {StartC(NoId)}

Fetch ==
  \E m \in cq :
    /\ m.id.tag # "none"
    /\ kids' = kids \cup {[id |-> m.id, echo |-> IF Protocol THEN m.echo ELSE NoMsg]}
    /\ cq' = cq \ {m}
    /\ pq' = pq

Send ==
  \E k \in kids :
    /\ pq' = pq \cup {Reply(k)}
    /\ kids' = kids /\ cq' = cq

Next == Fetch \/ Send
Spec == Init /\ [][Next]_<<kids, pq, cq>>
Inv == ~(\E m \in pq : m.t = "reply" /\ Decode(m) = 0)
====
