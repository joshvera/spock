---- MODULE tla_counter ----
EXTENDS Naturals

VARIABLE x

Init == x = 0

Next ==
    \/ (x < 4 /\ x' = x + 1)
    \/ (x = 4 /\ x' = 0)

Bounded == x <= 4
====
