# RFD0008 Slice 2: logs in the system's own terms (design draft)

- Status: phase A built (branch `rfd0008-slice2-mapping`, merged into `test-generation`); phase B
  designed, not built. "As built" below says where the build differs from the draft.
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

The pattern syntax above is a sketch; the built port is
`crates/spock/tests/fixtures/ewd998_trace/ewd998_chan_trace.spock`.

### As built (phase A)

- **A line's steps are the mapper's successors that `next` also takes, or the state itself
  (a stutter).** That is TLC's `TraceSpec`: `[Next \/ UNCHANGED vars]_vars` and the line's
  `IsX`. So a forged state, or a call that skips a guard `next` puts around it, matches
  nothing; the front end needn't forbid either. A line with no such step diverges, and
  its miss says so (`Why::NotNext`: "maps the line only to states no step of next reaches").
- **Static check:** the mapper's shape (`(self, line) -> State`, not `init` or `next`), and
  no call on a state another call gave (chains are phase B).
- **Step names come from `next`**, as in slice 1: the witness shows the innermost action
  `next` names (`incr(a)`), with `// line N`. Naming a step by the mapper's call (#45) is
  not built: it needs the engine to carry the mapper's call site with its successor.
- **The contract:** no new `Event` field. A line is an `Event` that names the model's
  `log` action with one argument, the line: `action: Some((log, [Seen::Is(line)]))`. The
  reader turns `{"line": .., "state": ..}` into it. `Model.log: Option<ActionId>` is the
  only addition to `spock_ir`.
- **The start:** a log whose first line is a mapped line starts at an initial state no
  line names (event line 0, printed `// start`). The reader says so in the trace's type:
  `Trace.unnamed_start`, and `Trace.mapped` (the log action) when any line is the system's
  own. A line that names the log action as `{"action": ..}` is a line in the spec's terms:
  it is not mapped, and a first line must still be an initial state.
- **Engine:** the mapper is compiled once as an entry with one parameter register
  (`Compiled.log`, `Vm::run_with`); per state, its successors go in a set, and `next`'s
  successors in that set match. Both backends; the CLI tests pass with `SPOCK_VM=1`.
- **The report names the mapper (#53).** The summary counts a mapped log's lines (not its
  states, which include the start) and says what they went through: `two: ok, a behavior
  matches all 4 lines of ok.jsonl through State::from_log`. The JSON report has
  `"log": "State::from_log"` (absent for a trace in the spec's terms), so a tool reading it
  can't take a match through a mapper for a match of lines written in the spec's terms.
  `spock trace --log` (slice 3) names the mapper in its headline too.

### As built (phase B, chains)

- **A path's calls form one chain:** the first on `self`, each after it on the state the
  one before gave (`let t = self.incr(a); let u = t.incr(b); u`). The front end refuses a
  call on any other state (it would be a branch, not a later step). A chain is written in
  the log action itself: an action the log action reaches that calls on a state another of
  its calls gave is refused, since there the same words would make one step of that action,
  not a step per call.
- **Each call is a step of `next`** from the state before it, or a stutter. The compiler
  sets each chained state aside (`Inst::Note`, taken back by `Inst::Unnote` when the rest
  of the line is done; both backends) and the emitted state carries the list. The engine
  checks each hop against `next`'s successors (cached per state), checks invariants and
  step properties on every state between, and matches only the last state against what
  the line saw. A state bound but never stepped from (`let t = self.a(); require ..; t`)
  is not set aside: that is still one step.
- **Witness:** each step shows as `// line N.k` and the JSON behavior gives
  `"part": {"k": k, "of": n}`. A step is named by the call that made it (#45).
- **Divergence:** `Why::StepNotNext` ("maps the line to 2 steps, and step 1,
  State::reset, is no step of State::next from the one before"; JSON `step_not_next`).
- **Batches are split on the host** (Josh, Dec 6): a record that stands for several items
  maps to one line per item (`Mapped::Events` in `spock_trace`; a `RecordMapper` in
  vitest-spock may return an array). Each line is then its own step, or chain. No
  mapper-only `for` in Spock: that would be a language change, and host decoding (RFD0014)
  already owns splitting records.
- Not built yet: coverage by mapper arm.

## Phases

**Phase A (build first, enough for EWD998ChanTrace and most of Star):** each path of the
mapper is a stutter or exactly one call. Two calls in a row (`self.a().b()`) are an error
that points to phase B.

- Built as above. Exit codes: a line that doesn't decode is an input error (150); a mapper
  that fails (a `match` with no arm, an overflow) is an error at its line (150); a line no
  branch maps to a step of `next` is a divergence (14), with misses from up to 3 states:
  maps to nothing, maps only to states `next` doesn't reach, or maps to steps whose states
  differ from what the line saw.
- Not built yet: naming the mapper in the summary (#53), and coverage by mapper arm.

**Phase B (designed now, built after A):** chains and batches.

- **Chains.** `let a = self.recv(m); let b = a.update_term(t); b.handle_append(m)`: each
  call is a real step of `next`, checked by rule 2, with invariants and step properties
  checked on each state between, and each step in the witness as `// line N.k`. Not a fused
  `\cdot` step: fusing hides the middle state from invariants, and Phase A's rule (a path
  yields a state some call bound) already reads chains this way.
- **Batches.** In a mapper only, `for item in line.items { s = s.take(item) }` folds a
  sequence field of the line, in order, one step per item: `let s = self; for .. ; s`.
  Spock has no loops or recursion, so this is mapper-only syntax, bounded by the line.
  Star's `trusted.inbox.take`. An order-free batch (any interleaving) is not offered: it is
  k! branches, and a log that can't say the order should say less (a set) and the spec
  take it as one action.
- **Hidden steps** come between lines only, not between a line's steps (TLC's composed
  actions don't allow them either). A mapper that needs one calls it.
- **Reports.** A divergence inside a line names the line and the step: "line 41, step 3 of
  5 (take(m7)): not enabled". Coverage counts each step's action and the mapper's arm.
- **The set between steps** is deduplicated per step, so a batch of k items under an
  ambiguous mapping costs k times a line, not branches to the k.
- **Engine mechanism.** The engine needs each intermediate state. Recommended: the front
  end lowers each mapper path to a list of one-call segments (`seg_i(self, line, bound) ->
  State`, each an ordinary action with one call, so Phase A's machinery runs each one) and
  the engine drives the list; `for` becomes a segment run once per item. The alternative,
  new instructions in both backends that record states at each call, touches the code
  `tests/backends.rs` keeps equal, and Slice 1's engine owner would have to take it.
- **What Phase A must keep for this:** one `Event` per line, steps as positions `(line, k)`
  in the witness, and naming a step by the call that bound it. The draft above does all
  three.

## Star

- `trusted.admit`, `orch.task.*`: one call each, phase A.
- `orch.inbox.event` by signal-with-start: `any { self.start_and_signal(id), self.signal(id) }`
  in phase A; the set keeps both until a later line decides. Cheaper still if Star logs
  whether a run started (Temporal returns the run; worth checking).
- `trusted.inbox.take`, a batch: phase B's `for`, or in phase A a spec action `take_batch`.
- Decoding is the host's (RFD0014: "The adapter owns transport parsing, source identity,
  allowlisting, natural-event projection"). Star's `{"event":"trusted.admit",..}` becomes
  `{"line": {"Admit": {..}}}` in a mapper: `spock_trace::try_from_json_logs` in Rust, or
  `captureConsole({ mapper })` returning `{ line }` in TypeScript. A record the mapper is
  meant to understand and can't is an error (`Mapped::Invalid`, or a throw kept in
  `capture.unmapped`), never a silent skip; unrelated ones are skipped explicitly.

### Rejected: a tag table in the model

`decode Line by "event" { "trusted.admit" => Admit, .. }` beside `log` would let `spock
trace` read raw logs with no host code. Rejected for now: RFD0014 gives decoding to the
adapter, Leo has built only host-side mappers, and RFD0001 keeps strings out of spock. It
touches only the reader, so it can come later without changing the mapper or the engine.

## Slice 3

- Merged: each log given with `--log NAME=PATH` may be a mapped log. Its lines' `sends`,
  `receives` and `clock` sit beside `line`, and order it as any log's do. The mapper is a
  function of (state, line) with no memory across lines, so any order Slice 3 tries can
  call it. Join keys are still read from those JSON keys; naming a field of the line value
  (`delivery_id`) instead is a Slice 3 follow-up.

## EWD998ChanTrace acceptance test (passes)

- `crates/spock/tests/fixtures/ewd998_trace/`: the port of `EWD998ChanTrace.tla` (a `match`
  arm per `IsX`; `IsRecvToken` is a stutter or a step of `next` that leaves the token at the
  receiver, as TLC allows), the log in TLC's causal order (dumped by TLC), and how it was
  compared. `hidden = []`, no state constraint, `init` all active and white.
- spock accepts the log: 655 states, at most 5 candidates at a line, 11,138 successors,
  0.14 s. TLC: 659 distinct states, 11,147 generated, depth 655.
- On 51 mutants (token q and color, swapped and dropped lines, receivers, deactivated
  nodes, failures), spock and TLC (tla2tools v1.8.0, the trace spec with the log in file
  order) agree on every verdict, 17 accepted and 34 rejected, and reject at the same line.
  `tests/trace_ewd998.rs` keeps 12; `spock_trace/tests/ewd998_log.rs` decodes the raw log
  with a Rust mapper and checks it.

## Decisions

1. Settled (Josh, Dec 5): `log = State::f;` in the model.
2. Settled (Josh, Dec 5): phase A forbids chains; phase B makes them real steps.
3. Settled (Josh, Dec 5): decoding on the host; the tag table is rejected for now.
4. As built: a step `next` doesn't take matches nothing (TLC's semantics), not an error.
5. As built: a mapped log has no init line; the model's `init` starts it.
6. Built: the mapper in the summary and the JSON report (#53). Naming steps by the
   mapper's call (#45) is its own PR.
