# RFD0008 Slice 2: logs in the system's own terms (design draft)

- Status: draft for review, not yet built. Branch `rfd0008-slice2-mapping` off upstream `bf4484d`.
- Research behind it: "Trace log mapping design" (project report), with notes on TLA+ trace
  validation (EWD998ChanTrace, CCF, etcd), Lamport's interface refinement, other tools
  (PObserve, Spec Explorer, Mocket, quint-connect, ...), and Leo's issues #37 to #53.
- Slice 3 (several logs, branch `rfd0008-slice3-merge`) composes with this: see "Slice 3".

## What RFD0008 already fixes

"A spock action takes a line of the system's log, a value of a type the user declares, and
yields the spec steps it stands for. It can call the spec's actions, compose them, require
what the line says of the state, or stutter. The engine checks that each step it yields is
a step of `next`. EWD998ChanTrace, checked against TLC, is its test." Rejected already: a
TLA+-style trace spec, and compiling each line into a predicate (0.2 to 1 ms a function).

## Meaning

A mapper `m(self, line: L) -> State` gives, for each line `l`, a relation on spec states:
the paths `s = s0 -> s1 -> ... -> sk` (k >= 0) its branches allow, where every `s(i) ->
s(i+1)` is a step of `next` and k = 0 is a stutter. The engine keeps, as now, the set of
states the run could be in, and replaces it after each line with the image of the
relation, closed under `hidden`. A log is accepted iff the set is never empty. This is
`S ∩ T ≠ ∅` with the log seen through `m`, as in Slice 1, not refinement. In Lamport's
terms (Specifying Systems §10.8) the mapper is the interface refinement `IR`, and the
search over candidate states is the `∃∃ h` that hides the spec's variables. Lines that
don't say enough (signal-with-start not saying whether it started a workflow) are branches
of `m`, which the set carries until a later line rules one out: the search plays the part
a prophecy variable would in a refinement proof.

## The mapper, in spock

```rust
// The log's lines, as the system writes them (here EWD998's Java log).
type LogMsg = | Tok { q: Int, color: Color } | Pl | Trm
type Line =
    | Send { snd: Node, rcv: Node, msg: LogMsg }
    | Recv { snd: Node, rcv: Node, msg: LogMsg }
    | Deactivate { node: Node }

impl State {
    action from_log(self, line: Line) -> State {
        match line {
            // send_msg picks the receiver itself: the line pins it.
            Send { snd, rcv, msg: Pl } => {
                let t = self.send_msg(snd);
                require number_of_msg(t.inbox[rcv]) > number_of_msg(self.inbox[rcv]);
                t
            }
            Send { snd, msg: Tok { .. }, .. } => {
                if snd == 0 { self.initiate_probe() } else { self.pass_token(snd) }
            }
            Recv { rcv, msg: Pl, .. } => self.recv_msg(rcv),
            // The spec moves the token atomically: receiving it is a stutter that checks it.
            Recv { rcv, msg: Tok { q, color }, .. } => {
                require has_token(self.inbox[rcv], q, color);
                self
            }
            Deactivate { node } => self.deactivate(node),
            Send { msg: Trm, .. } | Recv { msg: Trm, .. } => {
                require all i: Node { !self.active[i] };
                self
            }
        }
    }
}

model ewd998_trace {
    const N = 5;
    init = State::trace_init;   // all active and white, as TraceInit
    next = State::next;
    log = State::from_log;      // lines are values of from_log's second parameter
}
```

(Pattern syntax above is illustrative; or-patterns and nested `..` may need spelling out.)

Rules the front end checks (the mapper is an ordinary action plus these):

1. **No forged states.** Every path yields `self` (a stutter) or a state bound from a call
   of an action on `self` or on a state bound so (`let t = self.a(..); ... t`). A struct
   literal of the state type is an error. So each step is computed by the spec.
2. **Only steps of `next`.** Each action called must name steps of `next` (`step_actions`,
   the existing `NAMES_NO_STEP` rule). At run time the engine also checks each step `s -> t`
   is a successor of `next` from `s` named `a(args)`: a direct call can skip a guard that
   `next` puts around it (EWD998's `system` requires `i != 0` before `pass_token(i)`).
3. **The step is named by the call that bound it**, tail or not (`let t = self.send_msg(snd);
   require ..; t` is `send_msg(snd)`). This is what #45 asks for: the witness shows the
   action the mapper called, the public one, not an inner one it reaches.
4. **`require` on the line, on `self`, and on bound states** is how a line says what it saw;
   `any`, `match` and `if` branch. Every branch that survives goes in the set.

## Phases

**Phase A (build first, enough for EWD998ChanTrace and most of Star):** each path of the
mapper is a stutter or exactly one call. Two calls in a row (`self.a().b()`) are an error
that points to phase B.

- `spock_ir` (contract, announce to the front end): `Model.log: Option<ActionId>`; `Event`
  gains `mapped: Option<Value>` (the line's value) with `action: None`, `state: Unknown`.
  One `Event` per source line, `Event.line` its line.
- Front end: `log = State::f;` in a model; checks 1 to 3; `spock_types::trace` decodes each
  line as a value of `L` when the model has `log` (spock's JSON value encoding, as Slice 1
  reads arguments). No init line: the model's `init` (a trace model can restrict it).
- Engine: compile the mapper as one more entry, taking the line as an argument (interned,
  as Slice 1 interns what a trace saw; no per-line compiling). `Session::push` on a mapped
  event: close under `hidden`, run the mapper from each state, keep successors that pass
  check 2, deduplicate. Witness states say `// line N via from_log: send_msg(1)`.
- Reports keep three outcomes apart (PObserve, Mocket and quint-connect all do; TLC can't):
  a line that doesn't decode is an input error (150); a mapper step that isn't a step of
  `next` is a mapping error (150, naming the mapper's arm); no branch fits from any state
  is a divergence (14), with misses per arm ("Send/Pl: send_msg(2) enabled but no successor
  grows inbox[3]"). The report names the mapper (#53: a mapped match must not read as a
  match on spec-terms lines) and gives the set's size per line (TV §4.5: a loose mapper
  explains wrong runs away; the size makes that visible).

**Phase B:** chains and batches. A path may call several actions in a row; each is a real
step of `next` (invariants checked between them, each in the witness), not a fused
`\cdot` step. A line's sequence field maps with `for item in line.items { .. }` in a mapper
only (spock actions don't loop or recurse), one step per item in order. This is Star's
`trusted.inbox.take` and CCF's `UpdateTerm · HandleAppendEntries`. The engine needs the
states between the calls: either new mark instructions in both backends, or the front end
lowering each path to a sequence of one-call segments the engine drives. Decide after A.

## Star

- `trusted.admit`, `orch.task.*`: one call each, phase A.
- `orch.inbox.event` by signal-with-start: `any { self.start_and_signal(id), self.signal(id) }`
  in phase A; the set keeps both until a later line decides. Cheaper still if Star logs
  whether a run started (Temporal returns the run; worth checking).
- `trusted.inbox.take`, a batch: phase B's `for`, or in phase A a spec action `take_batch`.
- Decoding: Star writes `{"event":"trusted.admit",...}` (tag inside, dotted names). Phase A
  decodes spock's own encoding only, so a host adapter renames (vitest-spock's
  `RecordMapper`, typed by `spock types --lang ts`): a rename, with no semantics in it. RFD0014
  already puts decoding and allowlisting on the host. A declarative tag table in the model
  is an option later.

## Slice 3

- One `Event` per source line, in phases A and B (steps inside a line are positions
  `(line, k)` in the witness only), so Slice 3's edges target lines.
- Correlation keys are fields of the line value (`Event.mapped`), such as Star's
  `delivery_id`: Slice 3's join rules name a field path of `L`. The mapper never sees
  ordering fields; it is a function of (state, line) with no memory across lines, so any
  interleaving Slice 3 picks can call it.

## EWD998ChanTrace acceptance test

- Fixture: the tlaplus/Examples `.ndjson` (655 lines, N = 5) with the header dropped,
  ordered as TLC orders it (`CausalOrder`, vector clocks) and renamed to spock's encoding
  by a script kept beside it. Slice 3 later reads the per-node order itself.
- Model: `hidden = []` (TLC's trace spec has none), no `state_constraint` (it would cut
  real trace states), `init` all active and white.
- Pass: spock accepts it as TLC does, and rejects the same mutated copies TLC rejects
  (swap two lines, drop a send, change a token's q or color, a failure line).

## Open decisions (recommended default first)

1. Name: `log = State::f;` in the model (or `map`, `from`). Leo's call in the end.
2. Phase A forbids chains (vs fused `\cdot` steps now): real steps keep invariants and
   witnesses honest; fusing is easy to add and hard to take back.
3. Decoding on the host for now (vs a tag table in spock).
4. Mapping errors exit 150 with their own message (vs a new exit code).
5. A mapped log has no init line; the model's `init` starts it.
