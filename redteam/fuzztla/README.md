# Spock in FuzzTLA

[FuzzTLA](https://github.com/tlaplus/model-checker-hardening) generates random TLA+ modules,
checks each with TLC and other checkers, and reports where they disagree. Its generic checker
slot (its ADR 0033) takes any tool that answers as TLC does. This directory makes Spock one:
every generated module is translated to Spock, checked, and compared with TLC's verdict and
distinct-state count. The spock binary still reads no TLA+: the translator is a test tool.

| file | what |
|---|---|
| `tla2spock.py` | FuzzTLA's typed JSON IR (`{ir}`) to a `.spock` spec |
| `spock_tlc.py` | the generic checker: translate, `spock check --json --workers 1`, TLC's exit statuses and statistics line |
| `spock.toml` | the `[generic]` table for `fuzztla init --generic` |
| `campaign.sh` | init a corpus with Spock vs TLC, run it, print the disagreements (TLA+ and IR) and triage them |
| `run-local.sh` | the same on a Mac or any big machine, for runs past Actions' 6 h |
| `capture.sh`, `capture.toml` | a stand-in checker that keeps FuzzTLA's inputs, for developing the translator |

## Running

Campaigns run on a big machine with a persistent corpus: `redteam/fuzztla/run-local.sh
[ENTRIES] [CORPUS]` (JDK 25, Maven, Python 3, Rust). It builds FuzzTLA from Josh's fork,
`joshvera/model-checker-hardening`, at `FUZZTLA_REV` in the workflow; bump it after pulling
upstream into the fork. Disagreements land in `CORPUS/differ/` with each entry's TLA+, IR,
envelope (both verdicts) and the triage CSVs. Grow a corpus with `fuzztla run --continue`.
`MAX_CPUS=3` caps the cores a run uses, so the machine stays usable; on 4 cores a
1,000-entry campaign takes about 5 minutes.

Results live on the fork, as upstream keeps its own: a campaign report in
`docs/reports/corpusNN-spock-pbt.md`, real Spock bugs in `findings/spock/`, and intended
Spock-vs-TLC differences in `conformance/`. Translator gaps are fixed here. Nothing is filed on
tlaplus/model-checker-hardening without Josh's say-so.

GitHub Actions (`.github/workflows/fuzztla.yml`) only smoke-tests the translator: a fresh
200-entry campaign on every push that touches this directory. Its disagreements are the
`fuzztla-campaign` artifact, and a base64 tarball between `BEGIN-TARBALL` and `END-TARBALL` in
the Campaign step's log.

FuzzTLA limits each checker's memory with a systemd user scope, which CI runners and macOS
lack, so campaigns set `[workflow.generic] max_heap_mb = 0` and `spock_tlc.py` limits spock's
address space itself (`SPOCK_FUZZ_MEM_MB`, default 4096).

## The fragment and TLC's semantics

The corpus is invariants only (`properties = false`): no temporal properties or fairness,
and no `Apalache`/`Variants` operators (`apalache = false`). The translator expands every
operator, LET and LAMBDA where it is applied and keeps TLC's semantics where Spock's differ:

- **Integers** are TLC's 32 bits: overflow, `\div` by 0, `%` by a nonpositive divisor, `^`
  with a negative exponent and `0^0` are errors (exit 75); `\div` floors. A literal outside
  32 bits anywhere in the module refuses it, as TLC does (FuzzTLA prints -2^31 as `-2147483648`,
  which TLC reads as a too-big literal).
- **Laziness:** operator arguments are evaluated where used (call by name), and
  `[x \in S |-> e][a]` evaluates `e` at `a` only, as TLC's lazy functions do; so does
  `<<..., [x \in S |-> e], ...>>[i]` unless `i` picks that function. `DOMAIN [x \in S |-> e]`
  builds the function, evaluating `e` everywhere, as TLC does.
- **Every domain first:** `{e : x \in S, y \in T}`, `S \X T` and `[x \in S, y \in T |-> e]`
  evaluate every domain before iterating, so an empty `S` does not hide an error in `T`.
- **A constant-level invariant** (level as SANY computes it: syntactically, LET definitions
  and unused arguments included) is evaluated once before any state, as TLC does: FALSE fails
  the check ("The invariant of Inv is equal to FALSE", exit 75) even with no initial state,
  and an error there is ignored. It becomes a Spock assumption; `spock_tlc.py` maps a false
  one to 75 and, on an error in one, checks again without the assumptions.
- `DOMAIN` of a record or tuple evaluates its operand, and `UNCHANGED e` is `e' = e` for any
  state expression `e`.
- **CHOOSE** takes Spock's least element; TLC takes the first in its own order. They agree on
  integers and Booleans; strings and model values are variant constructors in Java's string
  order. **CASE** takes the first true guard; no true guard and no OTHER is an error.
- Strings and model values are constructors of one variant type per TLA+ type; tuples and
  records are structs; sequences index from 0 in Spock, so `s[i]` becomes `s[i - 1]`.
- `Int`, `Nat`, `STRING` and `Seq(S)` can't be enumerated, by TLC or by Spock. All four
  translate as the right side of `\in` and `\subseteq` (each element is tested). `Int`, `Nat`
  and `STRING` also translate as either side of `\intersect` (the other side is filtered), as
  the right side of `\`, and in `IsFiniteSet` (FALSE). When the filtering side is empty, the
  other is still evaluated, as TLC does, so an error in it shows. Elsewhere they are an error,
  as in TLC.
  As a value TLC can hold, they are refused (exit 1, unsupported): a set element (`{Int}`),
  the element in `Int \in S`, the left side of `Int \subseteq S`, a variable's value
  (`x' = Int`), and a function over them (`[x \in Int |-> e]`) other than one applied at once.
  Spock's types aren't values and its sets and maps are finite, so there is no port.
- `SUBSET S` with 20 or more elements in `S` is an error, as TLC refuses to build a set of
  more than 1,000,000 elements; `x \in SUBSET S` is tested as `x \subseteq S`, as in TLC.
  `UNION SUBSET S` is `S`, an error from 17 elements on: TLC sums the members' sizes
  (n * 2^(n-1)) against the same limit.
- `^` with base 0, 1 or -1 is computed in closed form; any other base overflows by exponent 32.

What the translator can't handle exits 1 (a crash in FuzzTLA's terms) with
`Spock translation: unsupported: ...`, so a gap in it never reads as a Spock verdict.

## Exit statuses

| Spock | spock_tlc.py | FuzzTLA reads |
|---|---|---|
| 0 | 0, with `N states generated, M distinct states found, 0 states left on queue.` | pass, and the state count |
| 10 from a constant-level invariant | 75 | evaluation failure, as TLC |
| 10, 11, 12, 13 | same | counterexample |
| 150, cause `undefined` | 75 | evaluation failure |
| a literal outside 32 bits | 75 | evaluation failure |
| anything else, or no translation | 1 | crash |
