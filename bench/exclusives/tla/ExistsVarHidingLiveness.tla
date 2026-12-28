---- MODULE ExistsVarHidingLiveness ----
EXTENDS Integers

VARIABLES phase, retries, queued_batches, active_slot
vars == <<phase, retries, queued_batches, active_slot>>

Init ==
    /\ phase = "Waiting"
    /\ retries = 0
    /\ queued_batches = 0
    /\ active_slot = 0

AcceptBatch ==
    /\ phase = "Waiting" /\ queued_batches < 2
    /\ queued_batches' = queued_batches + 1
    /\ UNCHANGED <<phase, retries, active_slot>>

Enqueue ==
    /\ phase = "Waiting"
    /\ phase' = "Active"
    /\ retries' = 0
    /\ UNCHANGED <<queued_batches, active_slot>>

RetryWork ==
    /\ phase = "Active" /\ retries < 2
    /\ retries' = retries + 1
    /\ UNCHANGED <<phase, queued_batches, active_slot>>

Complete ==
    /\ phase = "Active"
    /\ phase' = "Done"
    /\ retries' = 0
    /\ UNCHANGED <<queued_batches, active_slot>>

RotateSlot ==
    /\ phase = "Done"
    /\ active_slot' = (active_slot + 1) % 3
    /\ UNCHANGED <<phase, retries, queued_batches>>

Next ==
    \/ AcceptBatch
    \/ Enqueue
    \/ RetryWork
    \/ Complete
    \/ RotateSlot

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(Enqueue)
    /\ WF_vars(Complete)
    /\ WF_vars(RotateSlot)

FairHidingRefinement ==
    \EE slot :
        /\ slot \in 0..2
        /\ phase = "Waiting"
        /\ [][ /\ slot' = slot
               /\ (  (phase = "Waiting" /\ phase' = "Active")
                  \/ (phase = "Active" /\ phase' = "Done"))
             ]_<<phase, slot>>
        /\ WF_<<phase, slot>>(phase = "Waiting" /\ phase' = "Active" /\ slot' = slot)
        /\ WF_<<phase, slot>>(phase = "Active" /\ phase' = "Done" /\ slot' = slot)

====
