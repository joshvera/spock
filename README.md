# spock 🖖

**Know your system does what you meant.**

Write down what your system must do, in a language that reads like a little Rust. spock
checks every way it can run, shows the shortest path to each bug, and tells you the first
step where your real code stops matching. Every answer is exact and machine-readable, so
you, your CI or your coding agent can fix, rerun and see it get closer.

[Try it in your browser](https://spock.leostera.dev/try) · [Install](#install) ·
[Examples](examples/README.md) · [Book (draft)](https://spock.leostera.dev/book)

## Design and code check each other

A spec only helps if the code follows it. spock closes the loop:

1. **Check the design.** spock explores every state the spec can reach and prints the
   shortest run that breaks a property.
2. **Pick the inputs that matter.** Name a behavior you care about, and spock finds the
   shortest sequence of actions that reaches it.
3. **Replay them against the real system.** Log what the code did, one JSON line per step,
   and `spock trace` points at the first step where it stopped following the spec.
4. **Fix either side and replay the same case.** The saved inputs become a regression test.

Two workers each add one to a shared counter. In a log of the real run, the second write
produced 1:

```console
$ spock trace counter.spock run.jsonl --model two_procs
error: no behavior of two_procs matches line 5 of run.jsonl
 --> run.jsonl:5:1
  |
5 | {"action":"write","args":["b"],"state":{"x":1}}
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
the spec's State::write(b) gives x = 2, and the line says x = 1
```

The [bug-hunting examples](examples/README.md#a-bug-hunting-pattern-swap-the-order-read-both-views)
run the whole loop against SQLite, RxJS and lru-cache.

## Exact answers, not samples

- **Every state, not a sample.** spock explores every state your model can reach and stores
  each one exactly, on the CPU and the GPU. A pass means no reachable state breaks the
  property, not that a thousand random runs didn't.
- **The shortest path to each bug,** showing only what each step changed.
- **Proofs for every size.** `spock prove` checks inductive invariants for any number of
  processes or values, and tells you whether a failure is a real bug or an invariant that
  needs strengthening.
- **The same answers as TLC** on 180 models from the TLA+ examples.
- **A defined meaning.** The semantics of the language and its temporal operators are
  mechanized in Lean 4, in [`formal/TypedTLA`](formal/TypedTLA/).

spock is exact about the model you wrote, and `spock trace` about the runs you logged.

## A signal your agent can climb

Every check ends in a verdict an agent can act on: an exit code for what was found, `--json`
with the shortest failing run, the first line where the code diverged, and the actions or
fields a run never exercised. An agent can fix, rerun and know it got closer; a pass means
the check holds, not that the output looked right. `spock skill` teaches agents to write,
check and trace specs:

```console
$ mkdir -p ~/.agents/skills/spock && spock skill > ~/.agents/skills/spock/SKILL.md
```

## Questions spock answers

| Ask | Write | Try |
|---|---|---|
| Can anything bad happen? | `invariants = [State::safe]` | [Museum capacity](examples/museum_capacity.spock) |
| Does every step keep its promise? | `step_properties = [..]` | [Seat reservations](examples/seat_reservations.spock) |
| Does it hold for every size? | `inductive = [..]`, `spock prove` | [Stock ledger](examples/stock_ledger.spock) |
| Does it always finish? | `eventually(P)` with `fairness` | [Tide ferry](examples/tide_ferry.spock) |
| From every state, is there still a way back? | `always(possibly(P))` | [Recovery routes](examples/recovery_routes.spock) |
| Must every path get back? | `inevitably(P)` | [Recovery routes](examples/recovery_routes.spock) |
| Within how many steps? | `within(2) { leads_to(A, B) }` | [Lease deadline](examples/lease_deadline.spock) |
| Did the review happen first, on this run? | `always(B ==> once(A))` | [Signed release](examples/signed_release.spock) |
| Do random retries get through? | `almost_surely(eventually(P))` | [Retry delivery](examples/retry_delivery.spock) |
| Does a counter wrap where the code's does? | `u8`, `wrapping_add` | [Sequence window](examples/sequence_window.spock) |

Each example pairs a model that holds with one that is supposed to fail.

## Fast enough for every commit

Specs compile to machine code and use every core, about 10 times faster than TLC on the same
cores, or run exactly on Apple and NVIDIA GPUs. An unchanged check answers from the cache.
`spock test` checks every model in CI against what it expects, including models that must
fail. It runs from Cargo or npm, in Vitest, in the browser and in Cloudflare Workers.

## Install

```console
$ cargo install --locked spock-cli    # or: npm install -D spock-cli
$ git clone https://github.com/leostera/spock && cd spock
$ spock test examples/
```

## Go deeper

- [The book (draft)](https://spock.leostera.dev/book) teaches spock from the first spec.
- [The examples](examples/README.md) each ask one question about a system.
- [The language guide](docs/rfds/RFD0001-spock-language.md#guide-level-explanation) covers
  types, actions, properties, fairness and models. `spock skill` has a TLA+ translation table.
- [Questions about time](docs/rfds/RFD0012-branching-and-bounded-properties.md): possible and
  inevitable, deadlines, history and probability. [Liveness](docs/rfds/RFD0006-liveness.md)
  covers `eventually`, `leads_to` and fairness.
- [Trace validation](docs/rfds/RFD0008-trace-validation.md) and the
  [`spock_trace`](crates/spock_trace/README.md) crate check real runs, including from Rust
  tests.
- [Proofs](docs/rfds/RFD0009-contracts-and-proofs.md), [the GPU](docs/rfds/RFD0010-gpu-model-checking.md),
  [WebAssembly and Workers](docs/rfds/RFD0011-wasm-and-workers.md) and
  [benchmarks](bench/README.md).
- [`specs/`](specs/) has over 120 specs ported from the TLA+ examples, among them Paxos,
  two-phase commit and the bakery algorithm.
- `spock --help` lists every command and option.

## Papers

- [*Spock: Statically Typed Temporal Logic of Actions with Native Compilation, Automatic
  Proofs, and Trace Conformance*](https://spock.leostera.dev/paper.pdf) ([source](paper/spock.tex))
- [*Typed Temporal Logic of Actions*](https://spock.leostera.dev/typed-tla.pdf)
  ([source](paper/typed-tla.tex))

To cite either, use [`CITATION.cff`](CITATION.cff) or GitHub's **Cite this repository**.

## License

MIT, in [`LICENSE`](LICENSE). The specs in [`specs/`](specs/) are ports of
[tlaplus/Examples](https://github.com/tlaplus/Examples), MIT-licensed by the TLA+ project and
its contributors.
