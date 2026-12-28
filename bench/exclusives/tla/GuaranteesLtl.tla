---- MODULE GuaranteesLtl ----
EXTENDS Integers

VARIABLES stage, epoch, retries, env_valid, sys_valid
vars == <<stage, epoch, retries, env_valid, sys_valid>>

Init ==
    /\ stage = "Idle"
    /\ epoch = 0
    /\ retries = 0
    /\ env_valid = TRUE
    /\ sys_valid = TRUE

ClientSubmit ==
    /\ stage = "Idle"
    /\ stage' = "Sent"
    /\ retries' = 0
    /\ UNCHANGED <<epoch, env_valid, sys_valid>>

NetworkRetry ==
    /\ stage = "Sent" /\ retries < 2
    /\ retries' = retries + 1
    /\ UNCHANGED <<stage, epoch, env_valid, sys_valid>>

NetworkDeliver ==
    /\ stage = "Sent"
    /\ stage' = "Delivered"
    /\ UNCHANGED <<epoch, retries, env_valid, sys_valid>>

WorkerProcess ==
    /\ stage = "Delivered"
    /\ stage' = "Processing"
    /\ UNCHANGED <<epoch, retries, env_valid, sys_valid>>

WorkerCommit ==
    /\ stage = "Processing"
    /\ stage' = "Committed"
    /\ UNCHANGED <<epoch, retries, env_valid, sys_valid>>

CycleReset ==
    /\ stage = "Committed"
    /\ stage' = "Idle"
    /\ epoch' = IF epoch < 3 THEN epoch + 1 ELSE 0
    /\ retries' = 0
    /\ env_valid' = TRUE
    /\ sys_valid' = TRUE

Next ==
    \/ ClientSubmit
    \/ NetworkRetry
    \/ NetworkDeliver
    \/ WorkerProcess
    \/ WorkerCommit
    \/ CycleReset

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(ClientSubmit)
    /\ WF_vars(NetworkDeliver)
    /\ WF_vars(WorkerProcess)
    /\ WF_vars(WorkerCommit)

EnvOk == env_valid /\ retries <= 2
SysOk == sys_valid /\ (stage = "Committed" => env_valid)

EnvLtl == []EnvOk /\ ((stage = "Sent") ~> (stage = "Delivered"))
SysLtl == []SysOk /\ ((stage = "Delivered") ~> (stage = "Committed")) /\ <>(stage = "Committed")

LtlGuarantees == EnvLtl -+-> SysLtl

====
