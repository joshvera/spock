---- MODULE ExistsVarProphecy ----
EXTENDS Integers

Candidates == {"c1", "c2", "c3", "c4"}

VARIABLES round, proposal, votes, decided
vars == <<round, proposal, votes, decided>>

Init ==
    /\ round = 0
    /\ proposal = "None"
    /\ votes = 0
    /\ decided = "None"

Propose ==
    /\ decided = "None" /\ proposal = "None"
    /\ \E c \in Candidates :
        /\ proposal' = c
        /\ votes' = 0
    /\ UNCHANGED <<round, decided>>

CastVote ==
    /\ decided = "None" /\ proposal # "None" /\ votes < 2
    /\ votes' = votes + 1
    /\ UNCHANGED <<round, proposal, decided>>

AbortRound ==
    /\ decided = "None" /\ proposal # "None" /\ votes < 2 /\ round < 2
    /\ round' = round + 1
    /\ proposal' = "None"
    /\ votes' = 0
    /\ UNCHANGED decided

Commit ==
    /\ decided = "None" /\ votes = 2 /\ proposal # "None"
    /\ decided' = proposal
    /\ UNCHANGED <<round, proposal, votes>>

Next ==
    \/ Propose
    \/ CastVote
    \/ AbortRound
    \/ Commit
    \/ UNCHANGED vars

Spec == Init /\ [][Next]_vars

ProphecyAgreement ==
    \EE winner :
        /\ decided = "None"
        /\ winner \in Candidates
        /\ [][ /\ winner' = winner
               /\ (decided = "None" /\ decided' = winner) \/ (decided' = decided)
             ]_<<decided, winner>>

====
