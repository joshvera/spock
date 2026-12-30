---- MODULE EarlyStopOrder_TTrace_1798647179 ----
EXTENDS Sequences, TLCExt, EarlyStopOrder_TEConstants, Toolbox, Naturals, TLC, EarlyStopOrder

_expression ==
    LET EarlyStopOrder_TEExpression == INSTANCE EarlyStopOrder_TEExpression
    IN EarlyStopOrder_TEExpression!expression
----

_trace ==
    LET EarlyStopOrder_TETrace == INSTANCE EarlyStopOrder_TETrace
    IN EarlyStopOrder_TETrace!trace
----

_inv ==
    ~(
        TLCGet("level") = Len(_TETrace)
        /\
        used = ({r1})
        /\
        local = ((n1 :> {r1} @@ n2 :> {r1}))
    )
----

_init ==
    /\ used = _TETrace[1].used
    /\ local = _TETrace[1].local
----

_next ==
    /\ \E i,j \in DOMAIN _TETrace:
        /\ \/ /\ j = i + 1
              /\ i = TLCGet("level")
        /\ used  = _TETrace[i].used
        /\ used' = _TETrace[j].used
        /\ local  = _TETrace[i].local
        /\ local' = _TETrace[j].local

\* Uncomment the ASSUME below to write the states of the error trace
\* to the given file in Json format. Note that you can pass any tuple
\* to `JsonSerialize`. For example, a sub-sequence of _TETrace.
    \* ASSUME
    \*     LET J == INSTANCE Json
    \*         IN J!JsonSerialize("EarlyStopOrder_TTrace_1798647179.json", _TETrace)

=============================================================================

 Note that you can extract this module `EarlyStopOrder_TEExpression`
  to a dedicated file to reuse `expression` (the module in the 
  dedicated `EarlyStopOrder_TEExpression.tla` file takes precedence 
  over the module `EarlyStopOrder_TEExpression` below).

---- MODULE EarlyStopOrder_TEExpression ----
EXTENDS Sequences, TLCExt, EarlyStopOrder_TEConstants, Toolbox, Naturals, TLC, EarlyStopOrder

expression == 
    [
        \* To hide variables of the `EarlyStopOrder` spec from the error trace,
        \* remove the variables below.  The trace will be written in the order
        \* of the fields of this record.
        used |-> used
        ,local |-> local
        
        \* Put additional constant-, state-, and action-level expressions here:
        \* ,_stateNumber |-> _TEPosition
        \* ,_usedUnchanged |-> used = used'
        
        \* Format the `used` variable as Json value.
        \* ,_usedJson |->
        \*     LET J == INSTANCE Json
        \*     IN J!ToJson(used)
        
        \* Lastly, you may build expressions over arbitrary sets of states by
        \* leveraging the _TETrace operator.  For example, this is how to
        \* count the number of times a spec variable changed up to the current
        \* state in the trace.
        \* ,_usedModCount |->
        \*     LET F[s \in DOMAIN _TETrace] ==
        \*         IF s = 1 THEN 0
        \*         ELSE IF _TETrace[s].used # _TETrace[s-1].used
        \*             THEN 1 + F[s-1] ELSE F[s-1]
        \*     IN F[_TEPosition - 1]
    ]

=============================================================================



Parsing and semantic processing can take forever if the trace below is long.
 In this case, it is advised to uncomment the module below to deserialize the
 trace from a generated binary file.

\*
\*---- MODULE EarlyStopOrder_TETrace ----
\*EXTENDS IOUtils, EarlyStopOrder_TEConstants, TLC, EarlyStopOrder
\*
\*trace == IODeserialize("EarlyStopOrder_TTrace_1798647179.bin", TRUE)
\*
\*=============================================================================
\*

---- MODULE EarlyStopOrder_TETrace ----
EXTENDS EarlyStopOrder_TEConstants, TLC, EarlyStopOrder

trace == 
    <<
    ([used |-> {},local |-> (n1 :> {} @@ n2 :> {})]),
    ([used |-> {r1},local |-> (n1 :> {r1} @@ n2 :> {})]),
    ([used |-> {r1},local |-> (n1 :> {r1} @@ n2 :> {r1})])
    >>
----


=============================================================================

---- MODULE EarlyStopOrder_TEConstants ----
EXTENDS EarlyStopOrder

CONSTANTS n1, n2, r1, r2

=============================================================================

---- CONFIG EarlyStopOrder_TTrace_1798647179 ----
CONSTANTS
    Nodes = { n1 , n2 }
    Refs = { r1 , r2 }
    UniqueRefs = FALSE
    n1 = n1
    r2 = r2
    r1 = r1
    n2 = n2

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
\* Generated on Wed Dec 30 16:12:59 GMT 2026