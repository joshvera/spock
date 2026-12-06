# EWD998ChanTrace, checked by spock (RFD0008 Slice 2)

The acceptance test of RFD0008 Slice 2: the Java implementation's log from tlaplus/Examples
(`specifications/ewd998/EWD998ChanTrace.ndjson`, MIT), checked against EWD998Chan through the
model's `log` action, as TLC checks it through `EWD998ChanTrace.tla`.

- The spec is `specs/ewd998_chan.spock`: its `trace` model, `Line` and `from_log` port
  `EWD998ChanTrace.tla` (`trace_init` is TraceInit, `from_log` is TraceNextConstraint's
  disjunction, a `match` arm per `IsX`), next to the spec they check, as `hidden` is.
- `ewd998_chan_trace.jsonl`: the log in the order TLC checks it (CausalOrder over the vector
  clocks, dumped by `tlc/OrderDump.tla`), decoded by `decode.py` into spock's encoding of
  `Line`. Decoding is the host's (RFD0014): it renames and drops the clocks, nothing else.
  Ordering several logs is Slice 3's.
- `tlc/`: how the answers were compared. `mutants.py` writes 51 mutants of the ordered log
  (token q and color, swapped and dropped lines, receivers, deactivated nodes, failures);
  `compare.sh` runs TLC on each through `EWD998ChanTraceOrdered.tla` (the trace spec with
  `TraceLog` taken in file order) and spock on its decoding. On 2026-12-06 (tla2tools
  v1.8.0) both accepted the log and the same 17 mutants, rejected the other 34, and
  rejected each at the same line: `tlc/compare-2026-12-06.txt` (TLC's breakpoint hit count
  is spock's line plus one, for the header).
