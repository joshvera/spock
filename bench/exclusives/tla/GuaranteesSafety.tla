---- MODULE GuaranteesSafety ----
EXTENDS Integers

VARIABLES req, ack, credits, inflight, seq
vars == <<req, ack, credits, inflight, seq>>

Init ==
    /\ req = FALSE
    /\ ack = FALSE
    /\ credits = 2
    /\ inflight = 0
    /\ seq = 0

ClientSend ==
    /\ ~req /\ ~ack /\ inflight < credits /\ inflight < 4
    /\ req' = TRUE
    /\ inflight' = inflight + 1
    /\ UNCHANGED <<ack, credits, seq>>

ServerAck ==
    /\ req /\ ~ack
    /\ ack' = TRUE
    /\ UNCHANGED <<req, credits, inflight, seq>>

ClientComplete ==
    /\ req /\ ack /\ inflight > 0
    /\ req' = FALSE
    /\ inflight' = inflight - 1
    /\ seq' = IF seq < 7 THEN seq + 1 ELSE 0
    /\ UNCHANGED <<ack, credits>>

ServerRelease ==
    /\ ~req /\ ack
    /\ \E c \in 1..4 :
        /\ c >= inflight
        /\ ack' = FALSE
        /\ credits' = c
    /\ UNCHANGED <<req, inflight, seq>>

Next ==
    \/ ClientSend
    \/ ServerAck
    \/ ClientComplete
    \/ ServerRelease
    \/ UNCHANGED vars

Spec == Init /\ [][Next]_vars

ClientContract ==
    /\ (~req /\ inflight = 0)
    /\ [][ /\ ((req' /\ ~req) => (~ack /\ inflight < credits /\ inflight' = inflight + 1))
           /\ ((~req' /\ req) => (ack /\ inflight' + 1 = inflight))
           /\ ((req' = req) => (inflight' = inflight))
         ]_vars

ServerContract ==
    /\ (~ack /\ credits >= 1)
    /\ [][ /\ ((ack' /\ ~ack) => req)
           /\ ((~ack' /\ ack) => (~req /\ credits' >= inflight /\ credits' >= 1))
           /\ ((ack' = ack) => (credits' = credits))
         ]_vars

ClientGuaranteesServer == ClientContract -+-> ServerContract
ServerGuaranteesClient == ServerContract -+-> ClientContract

====
