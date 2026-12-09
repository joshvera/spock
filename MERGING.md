# Merging into `test-generation`

`test-generation` is this fork's trunk. A branch merges into it after the **quick gate**
passes; the long checks run **nightly** on Josh's Mac and report there. Don't run the long
checks before a merge unless the change needs them (below).

## The quick gate (before every merge)

    ci/gate.sh                       # finds ../conformance-testbed
    ci/gate.sh --testbed PATH        # or point it at a testbed checkout
    ci/gate.sh --no-testbed          # spock only

About 2.5 minutes on 4 cores after an engine change (seconds when only docs or CI
changed); the first run in a fresh checkout compiles everything, 5 to 7 minutes. It runs:

0. Nothing, if the branch changes nothing under `crates/`, `specs/`, `examples/`, `Cargo.*`.
1. `cargo clippy -D warnings` on the workspace without `spock_smt` and `spock_gpu`.
2. `cargo test` on the workspace without `spock_smt`, `spock_gpu` and the three `check_suite`
   tests that need z3, in the background while 3 to 5 run. Nothing in it needs a solver, a
   GPU or a baseline, so every failure is real. Most of its time is compiling and linking
   the test binaries; `check.rs` is the slowest to run (~55 s).
3. `cargo build --profile gate -p spock-cli`: release's optimizations without LTO and
   with incremental builds, about 10 s after a small engine change (release takes ~2 min).
4. `redteam/perf/verdict_diff.py` with `SPOCK_PACK=0`: the same answers and coverage in
   every `--cover` mode on Paxos and `sensor_trace`, a few seconds.
5. The conformance testbed's quick tests against that build (its `ci/gate.sh`, ~45 s):
   every driver's replay tests except Multi-Paxos's probe, write and value tiers and
   Lossy's every-refusal test.

CI (`.github/workflows/testbeds.yml`) runs on every push and PR: this gate, the whole
workspace's tests (only `ci/known-failures.txt` may fail, and a listed test that passes
fails too, so the list only shrinks), the testbed quick tests, the Paxos and Raft mutant
tables, and verdicts against b8f68b3 (the trunk before the perf work) with every
`--cover` mode at `SPOCK_PACK=0`, alone and together. Every step runs under `pipefail`,
and `verdict_diff.py` fails on any run that errors, on either side.

### When the quick gate is not enough

Run the extra check yourself only for changes it covers:

- Engine search, the seen set, or the IR: `spock_oracle --baseline <trunk build>` (about
  7 min in the cloud, no TLC needed), or wait for the night's run before building on it.
- `spock_gpu`: its tests, on a machine with CUDA; failures listed in
  `ci/known-failures.txt` are expected where the GPU is missing. CI runs `spock_smt`'s
  tests with z3 and cvc5 on every push.
- A change to what a testbed mutant tier catches: `cargo xtask mutants <protocol>` in the
  testbed, and update `.github/testbeds/<protocol>.expected` in the same commit.

## Nightly, on GitHub Actions

`.github/workflows/scheduled.yml` on the default branch (`main`) dispatches
test-generation's `testbeds.yml` with `long=true` every night at 07:23 UTC. The long
jobs: the Multi-Paxos mutant table (about an hour), every testbed test with the slow
tiers, the lossy refusals table, and `spock_oracle --baseline b8f68b3` on all pairs.
Dispatch it by hand (Actions, Testbeds, Run workflow, long) after a risky merge. A thread
that builds on the trunk checks the last nightly run first.

`ci/nightly.sh` is the same set run locally, for Josh's Mac or any big machine: its own
clones under `~/github/nightly`, plus the TLC oracle when `~/.cache/spock/tlc-deps` is
set up and the solver tests (`ci/test-known.sh --allow-passing`). `ci/install-nightly.sh`
makes it a launchd job; it isn't installed by default.

**No QuePaxa** in the gate, CI or the nightly run: Josh (Dec 6) wants no QuePaxa builds
until its storage and speed improve a lot. Heavy one-off runs go on the Mac by request.

Future jobs here: the parity matrix (workers, packed/plain, symmetry/plain, budget top-up) and JSON golden files.

## Updating the known failures

`ci/known-failures.txt` is `binary::test` for every test that fails where CUDA is missing,
and `ci/known-failures-no-z3.txt` every test that fails where `z3` isn't on PATH; the
second applies only on such a machine. CI installs z3 5.3.3 and cvc5, so every solver test
must pass there. When a nightly run reports a "new" failure that is really missing
tooling, add it to the right list; when a listed test is fixed, remove it.

z3 5.4 and later give up (`unknown`, or a timeout) on some array and quantifier queries that
5.3.3 decides (Z3Prover/z3#11154). Spock's answers stay sound, and the tests that meet those
queries accept `unknown` from such a z3; CI pins 5.3.3 so they check the full answer.
