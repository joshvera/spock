---- MODULE ForallVarLiveness ----
EXTENDS Integers

VARIABLES holder, busy, epochs
vars == <<holder, busy, epochs>>

Init ==
    /\ holder = 0
    /\ busy = FALSE
    /\ epochs = 0

Acquire ==
    /\ ~busy
    /\ busy' = TRUE
    /\ UNCHANGED <<holder, epochs>>

ReleaseAndPass ==
    /\ busy
    /\ LET next_holder == (holder + 1) % 4
       IN /\ holder' = next_holder
          /\ busy' = FALSE
          /\ epochs' = IF next_holder = 0 THEN (epochs + 1) % 4 ELSE epochs

Next == Acquire \/ ReleaseAndPass

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(Acquire)
    /\ WF_vars(ReleaseAndPass)

UniversalFairService ==
    \AA h :
        ([][h' = h]_<<vars, h>> /\ (h \in 0..3)) => []<>(busy /\ holder = h)

====
