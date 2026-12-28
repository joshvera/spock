---- MODULE Gap ----
EXTENDS Integers
CONSTANT Ballot
VARIABLE bal
TypeOK == bal \in Ballot \cup {-1}
Init == bal = -5
Next == bal' = 0
Spec == Init /\ [][Next]_bal
====
