---- MODULE DurableHandlesMin_TTrace_1798647178 ----
EXTENDS DurableHandlesMin, Sequences, TLCExt, DurableHandlesMin_TEConstants, Toolbox, Naturals, TLC

_expression ==
    LET DurableHandlesMin_TEExpression == INSTANCE DurableHandlesMin_TEExpression
    IN DurableHandlesMin_TEExpression!expression
----

_trace ==
    LET DurableHandlesMin_TETrace == INSTANCE DurableHandlesMin_TETrace
    IN DurableHandlesMin_TETrace!trace
----

_inv ==
    ~(
        TLCGet("level") = Len(_TETrace)
        /\
        pq = ({[t |-> "tick"], [t |-> "reply", s |-> s1]})
        /\
        cq = ({[t |-> "start", id |-> [tag |-> "none", s |-> NoW], echo |-> [pe |-> 1, pid |-> NoW]], [t |-> "start", id |-> [tag |-> "h", s |-> 1], echo |-> [pe |-> 1, pid |-> [e |-> 1, n |-> 1]]], [t |-> "start", id |-> [tag |-> "l", s |-> s2], echo |-> [pe |-> 1, pid |-> s2]]})
        /\
        kids = ({[id |-> [tag |-> "l", s |-> s1], echo |-> [pe |-> 1, pid |-> s1]]})
    )
----

_init ==
    /\ kids = _TETrace[1].kids
    /\ cq = _TETrace[1].cq
    /\ pq = _TETrace[1].pq
----

_next ==
    /\ \E i,j \in DOMAIN _TETrace:
        /\ \/ /\ j = i + 1
              /\ i = TLCGet("level")
        /\ kids  = _TETrace[i].kids
        /\ kids' = _TETrace[j].kids
        /\ cq  = _TETrace[i].cq
        /\ cq' = _TETrace[j].cq
        /\ pq  = _TETrace[i].pq
        /\ pq' = _TETrace[j].pq

\* Uncomment the ASSUME below to write the states of the error trace
\* to the given file in Json format. Note that you can pass any tuple
\* to `JsonSerialize`. For example, a sub-sequence of _TETrace.
    \* ASSUME
    \*     LET J == INSTANCE Json
    \*         IN J!JsonSerialize("DurableHandlesMin_TTrace_1798647178.json", _TETrace)

=============================================================================

 Note that you can extract this module `DurableHandlesMin_TEExpression`
  to a dedicated file to reuse `expression` (the module in the 
  dedicated `DurableHandlesMin_TEExpression.tla` file takes precedence 
  over the module `DurableHandlesMin_TEExpression` below).

---- MODULE DurableHandlesMin_TEExpression ----
EXTENDS DurableHandlesMin, Sequences, TLCExt, DurableHandlesMin_TEConstants, Toolbox, Naturals, TLC

expression == 
    [
        \* To hide variables of the `DurableHandlesMin` spec from the error trace,
        \* remove the variables below.  The trace will be written in the order
        \* of the fields of this record.
        kids |-> kids
        ,cq |-> cq
        ,pq |-> pq
        
        \* Put additional constant-, state-, and action-level expressions here:
        \* ,_stateNumber |-> _TEPosition
        \* ,_kidsUnchanged |-> kids = kids'
        
        \* Format the `kids` variable as Json value.
        \* ,_kidsJson |->
        \*     LET J == INSTANCE Json
        \*     IN J!ToJson(kids)
        
        \* Lastly, you may build expressions over arbitrary sets of states by
        \* leveraging the _TETrace operator.  For example, this is how to
        \* count the number of times a spec variable changed up to the current
        \* state in the trace.
        \* ,_kidsModCount |->
        \*     LET F[s \in DOMAIN _TETrace] ==
        \*         IF s = 1 THEN 0
        \*         ELSE IF _TETrace[s].kids # _TETrace[s-1].kids
        \*             THEN 1 + F[s-1] ELSE F[s-1]
        \*     IN F[_TEPosition - 1]
    ]

=============================================================================



Parsing and semantic processing can take forever if the trace below is long.
 In this case, it is advised to uncomment the module below to deserialize the
 trace from a generated binary file.

\*
\*---- MODULE DurableHandlesMin_TETrace ----
\*EXTENDS DurableHandlesMin, IOUtils, DurableHandlesMin_TEConstants, TLC
\*
\*trace == IODeserialize("DurableHandlesMin_TTrace_1798647178.bin", TRUE)
\*
\*=============================================================================
\*

---- MODULE DurableHandlesMin_TETrace ----
EXTENDS DurableHandlesMin, DurableHandlesMin_TEConstants, TLC

trace == 
    <<
    ([pq |-> {[t |-> "tick"]},cq |-> {[t |-> "start", id |-> [tag |-> "none", s |-> NoW], echo |-> [pe |-> 1, pid |-> NoW]], [t |-> "start", id |-> [tag |-> "h", s |-> 1], echo |-> [pe |-> 1, pid |-> [e |-> 1, n |-> 1]]], [t |-> "start", id |-> [tag |-> "l", s |-> s1], echo |-> [pe |-> 1, pid |-> s1]], [t |-> "start", id |-> [tag |-> "l", s |-> s2], echo |-> [pe |-> 1, pid |-> s2]]},kids |-> {}]),
    ([pq |-> {[t |-> "tick"]},cq |-> {[t |-> "start", id |-> [tag |-> "none", s |-> NoW], echo |-> [pe |-> 1, pid |-> NoW]], [t |-> "start", id |-> [tag |-> "h", s |-> 1], echo |-> [pe |-> 1, pid |-> [e |-> 1, n |-> 1]]], [t |-> "start", id |-> [tag |-> "l", s |-> s2], echo |-> [pe |-> 1, pid |-> s2]]},kids |-> {[id |-> [tag |-> "l", s |-> s1], echo |-> [pe |-> 1, pid |-> s1]]}]),
    ([pq |-> {[t |-> "tick"], [t |-> "reply", s |-> s1]},cq |-> {[t |-> "start", id |-> [tag |-> "none", s |-> NoW], echo |-> [pe |-> 1, pid |-> NoW]], [t |-> "start", id |-> [tag |-> "h", s |-> 1], echo |-> [pe |-> 1, pid |-> [e |-> 1, n |-> 1]]], [t |-> "start", id |-> [tag |-> "l", s |-> s2], echo |-> [pe |-> 1, pid |-> s2]]},kids |-> {[id |-> [tag |-> "l", s |-> s1], echo |-> [pe |-> 1, pid |-> s1]]}])
    >>
----


=============================================================================

---- MODULE DurableHandlesMin_TEConstants ----
EXTENDS DurableHandlesMin

CONSTANTS s1, s2

=============================================================================

---- CONFIG DurableHandlesMin_TTrace_1798647178 ----
CONSTANTS
    Slots = { s1 , s2 }
    NoW = NoW
    Mode = "Detach"
    NoW = NoW
    s1 = s1
    s2 = s2

INVARIANT
    _inv

CHECK_DEADLOCK
    \* CHECK_DEADLOCK off because of PROPERTY or INVARIANT above.
    FALSE

INIT
    _init

NEXT
    _next

CONSTANT
    _TETrace <- _trace

ALIAS
    _expression
=============================================================================
\* Generated on Wed Dec 30 16:12:58 GMT 2026