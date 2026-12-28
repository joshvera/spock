---- MODULE Fork ----
EXTENDS Naturals
CONSTANT Count
VARIABLE owner
Seats == 0..(Count - 1)
TypeOK == owner \in Seats \cup {Count}
Init == owner = Count
Next == \/ owner = Count /\ owner' \in Seats
        \/ owner # Count /\ owner' = Count
Spec == Init /\ [][Next]_owner
====
