import type { ReleasePost } from '../types.ts';

export const V0_19: ReleasePost = {
  slug: 'v0.19',
  version: '0.19.0',
  tag: 'v0.19.0',
  prevTag: 'v0.18.0',
  date: '2026-12-21',
  dateLabel: 'Dec. 21, 2026',
  title: 'Built-in native SMT proofs, Metal GPU liveness, actors, and mechanized type-directed optimizations',
  summary:
    'Spock 0.19.0 ships a built-in pure-Rust CDCL(T) SMT solver (default for spock prove and --symbolic with zero z3 dependency), a Metal GPU LTL liveness SCC engine, type-directed CPU/GPU optimizations mechanized in 46 Lean 4 theorems, first-class RFD0026 actor syntax, bidirectional TLA+/Quint migration, atomic spock upgrade, stricter trace validation gates, runtime = bunkerd, and C11/C++20/Zig WASI SDKs.',
  ogImage: 'https://spock.leostera.dev/og/v0.19.png',
  intro: [
    'Spock 0.19.0 removes the last external runtime dependency from unbounded verification while expanding both the language and the engine. **`spock prove`** and **`spock check --symbolic`** now run on a built-in, pure-Rust CDCL(T) SMT solver with 100% Spock language coverage and verified proof certificates — no external `z3` install required.',
    'On the explicit engine side, Apple Silicon Metal gains a full **LTL liveness SCC engine**, fused Pass-1 slot claiming, native `Nat` and fixed-width `BitVec` support, and static interval / mixed-radix state packing. On CPU, unboxed bitset sets, `SmallCtor1`, a branchless hybrid bit-packed `SeenSet` (**-33% peak RSS** on Slush), and opt-in **`--auto-symmetry`** all land backed by **46 mechanized Lean 4 theorems** (`0 sorry`). Rounding out the release are first-class **actor syntax** (RFD0026), reverse `.spock` export to TLA+ and Quint, SHA-256 verified **`spock upgrade`**, richer trace validation and witness enumeration, **`runtime = bunkerd`**, zero-dependency C11/C++20/Zig SDKs, an interactive MCP REPL, and multi-file `TraceSession` support in `spock_wasm`.',
    'If you already have Spock installed, upgrade to 0.19.0 with:',
  ],
  installCmd: 'curl -fsSL https://spock.leostera.dev/install.sh | sh',
  sections: [
    {
      id: 'native-smt',
      heading: 'Built-in pure-Rust native CDCL(T) SMT solver (zero z3 dependency)',
      blocks: [
        {
          kind: 'p',
          text: 'Previously, running `spock prove` or `spock check --symbolic` required installing `z3` or `cvc5` separately. In 0.19.0, Spock’s own pure-Rust **CDCL(T) SMT solver** is the default backend — shipping inside the single `spock` binary with zero external dependencies and covering **100% of the Spock language**.',
        },
        {
          kind: 'bullets',
          items: [
            '*Complete theory stack:* EUF congruence closure, exact LRA/LIA Simplex with Farkas proof verification and Gomory cuts, a QF_BV/UFBV bit-blaster (`u8..u64`, `i8..i64` with exact `bv2nat`/`int2bv` coupling), a pure-Rust IEEE-754 QF_FP bit-blaster (`f16`/`f32`/`f64`), Seq/String with model-driven refinement, Arrays, ADTs, and quantifiers (finite expansion, E-matching, and MBQI).',
            '*Incremental & proof-carrying:* persistent incremental `push`/`pop` CDCL(T) solving, content-addressed `ProofCert` caching, and incremental RUP proof verification.',
            '*Differential cross-checking:* external `--solver z3` and `--solver cvc5` remain available whenever you want an independent second opinion.',
          ],
        },
        {
          kind: 'code',
          lang: 'terminal',
          caption: 'Unbounded proofs and bounded symbolic checks work out of the box with no external solver',
          code: `$ spock prove spec/tcommit.spock --model unbounded
$ spock check spec/protocol.spock --model any_n --symbolic --depth 8`,
        },
      ],
    },
    {
      id: 'metal-gpu',
      heading: 'Metal GPU LTL liveness SCC engine and GPU numeric/packing upgrades',
      blocks: [
        {
          kind: 'p',
          text: 'Metal GPU model checking moves beyond safety invariants in 0.19.0 with a native **GPU LTL liveness SCC engine**. Exact-state recording BFS, wait-free claim/commit, active-edge compaction, trivial-stutter skipping, Orzan coloring SCC decomposition, weak/strong fairness verification, and Emerson-Lei pruning all execute directly on Apple Silicon — replaying any counterexample on CPU for an exact shortest concrete lasso trace.',
        },
        {
          kind: 'bullets',
          items: [
            '*Fused Pass-1 slot claiming:* `live_record_expand` now claims empty slots and accumulates claim counts directly in Pass 1 whenever no table rehash is needed, cutting CF1S 4 liveness runs to **0.252 s** median.',
            '*Native GPU `Nat` and `BitVec`:* `spock check --gpu` now lowers `Nat` and fixed-width integers (`u8..u64`, `i8..i64`) natively instead of falling back to CPU.',
            '*Static interval & mixed-radix packing:* per-field static integer intervals, mixed-radix product packing, dense algebraic sum-type packing, and pressure-aware Metal slab growth fit even larger exact state spaces comfortably in unified memory.',
          ],
        },
      ],
    },
    {
      id: 'cpu-lean',
      heading: 'Type-directed CPU optimizations, mechanized in 46 Lean 4 theorems',
      blocks: [
        {
          kind: 'p',
          text: 'Spock’s static type system tells the compiler far more about state layout than an untyped checker ever sees. 0.19.0 turns those static guarantees into faster, smaller exact-state exploration on CPU — with every optimization formally mechanized in Lean 4 (**46 theorems, `0 sorry`**):',
        },
        {
          kind: 'bullets',
          items: [
            '*Unboxed bitset `Set<T>` + `SetDom` JIT:* small finite-domain sets live in unboxed bitset words with static `SetDom` specialization in Cranelift JIT.',
            '*Unboxed `SmallCtor1`:* single-payload enum variants lower through a dedicated unboxed representation and `Op2::Ctor1` JIT fast path.',
            '*Branchless hybrid bit-packed `SeenSet`:* `StatePacker` compiles a branchless `WordPlan` that packs states directly into batches and skips unpacking on seen hits — cutting **peak RSS by 33%** on Slush while keeping 100% exact state storage.',
            '*Opt-in static symmetry inference (`--auto-symmetry`):* statically identifies symmetric atom types (`infer_symmetric_atom_types`) to shrink state spaces automatically when enabled.',
          ],
        },
      ],
    },
    {
      id: 'actors',
      heading: 'First-class actor syntax (RFD0026) and updated editor highlighters',
      blocks: [
        {
          kind: 'p',
          text: 'Distributed protocols no longer require hand-rolled per-process maps, message bags, and boilerplate `next` dispatchers. RFD0026 introduces contextual **`actor`**, **`loop`**, **`done`**, **`receive`**, **`send`**, **`send_all`**, and **`&self`** syntax with structural message interfaces derived directly from `receive` arms.',
        },
        {
          kind: 'p',
          text: 'Mailboxes are configured per `model` along Ordering, Multiplicity, Durability, and capacity (`Cap(N)`), with declarative fault injection (`drop`, `duplicate`, `reorder`, `crash`) automatically lowered and marked `hidden` for trace validation. Because actors desugar cleanly into standard `spock_ir`, CPU JIT, Metal/CUDA GPU, native `spock prove`, `spock trace`, `spock test`, `spock lint`, and `spock migrate` all support actors out of the box.',
        },
        {
          kind: 'code',
          lang: 'spock',
          caption: 'Actors derive structural message interfaces from `receive` arms and expose `&self` for their own PID',
          code: `actor TM(TMState) {
    init() { TMState { phase: Collecting, prepared: {} } }
    done(self) { self.phase == Committed || self.phase == Aborted }

    action commit(self) {
        require all rm: RM { rm in self.prepared };
        send_all(RM, Commit);
        TMState { ..self, phase: Committed }
    }

    loop(self) {
        any {
            receive {
                Prepared(rm: RM) => TMState { ..self, prepared: self.prepared | { rm } },
            },
            self.commit(),
        }
    }
}`,
        },
        {
          kind: 'p',
          text: 'The Tree-sitter grammar, Neovim plugin (`editors/spock.nvim`), VS Code extension, and web highlighters are all updated for the new actor syntax and `&self`.',
        },
      ],
    },
    {
      id: 'migrate-upgrade',
      heading: 'Reverse TLA+/Quint export and atomic spock upgrade',
      blocks: [
        {
          kind: 'p',
          text: '**`spock migrate`** is now bidirectional. Alongside importing `.tla` and `.qnt` specs into Spock, you can export a `.spock` model back to **TLA+** (`.tla` + `.cfg`) or **Quint** (`.qnt`) — useful for sharing models with teams already running TLC or Apalache, or cross-checking specifications across ecosystems.',
        },
        {
          kind: 'p',
          text: 'Keeping the CLI current is now a built-in command too: **`spock upgrade`** fetches the target GitHub Release, verifies the archive against `SHA256SUMS.txt`, and atomically replaces the binary in place (with `--check`, `--version`, `--force`, and `--json`).',
        },
        {
          kind: 'code',
          lang: 'terminal',
          caption: 'Export a .spock model to TLA+ or Quint, and self-upgrade with SHA-256 verification',
          code: `$ spock migrate spec/two_phase.spock --to tla -o TwoPhase.tla
$ spock migrate spec/two_phase.spock --to quint -o two_phase.qnt
$ spock upgrade --check`,
        },
      ],
    },
    {
      id: 'trace-validation',
      heading: 'Stricter trace validation, witness enumeration, and write diagnostics',
      blocks: [
        {
          kind: 'p',
          text: '0.19.0 closes subtle blind spots in trace conformance and test generation so a green trace check actually proves what your test harness intended:',
        },
        {
          kind: 'bullets',
          items: [
            '*Bound hidden steps (`--max-hidden <N>`):* cap how many `hidden` transitions the checker may insert between two logged events.',
            '*Require completion (`--require-terminal`, `--complete`):* gate trace checks on every surviving final candidate satisfying `terminal`, and require an explicit trailing `{"end": true}` marker so truncated logs cannot silently pass.',
            '*Per-state field gates & projection:* enforce field presence on every logged state (`--require-all-fields-every-state`, `--require-fields-every-state`), project traces without rewriting files (`--observe-fields`), and pass multiple trace files to gate union coverage across a suite.',
            '*Goal & projection witness generation:* `spock trace gen` adds bounded `--goal` witness enumeration, `--project` shortest-path corpus collection, and `--inputs-only` output.',
            '*Unwitnessed write diagnostics:* explain unwitnessed write mutations and flag undefined behavior directly in engine reports.',
          ],
        },
      ],
    },
    {
      id: 'dst-sdks-mcp',
      heading: 'runtime = bunkerd, native WASI SDKs, interactive MCP REPL, and WASM',
      blocks: [
        {
          kind: 'p',
          text: 'Connecting real implementations and coding agents to your specs gets faster and reaches more runtimes in 0.19.0:',
        },
        {
          kind: 'bullets',
          items: [
            '*In-process `runtime = bunkerd`:* run TypeScript/JavaScript DST targets in-process via the `libbunkerd_bun` ABI v4 loader (with opt-in static linking via `SPOCK_BUNKERD_STATIC_LIB`), alongside a hardened `spock-dst-wasm` simulation runtime.',
            '*C11, C++20, and Zig SDKs:* reusable, zero-dependency SDKs for writing WASI DST, trace, and drive targets directly in systems languages.',
            '*Interactive MCP REPL & `spock daemon`:* step models interactively from coding agents through new REPL tools in `spock mcp`, backed by the unified `spock daemon`.',
            '*`spock_wasm` upgrades:* multi-file `options.files` support, stateful `TraceSession` with frontier reopen, and configurable Worker check budgets.',
          ],
        },
      ],
    },
    {
      id: 'upgrading',
      heading: 'Upgrading to 0.19.0',
      blocks: [
        {
          kind: 'p',
          text: 'Install or upgrade with the shell installer, Cargo, or npm (and once on 0.19.0, future updates take a single `spock upgrade`):',
        },
        {
          kind: 'code',
          lang: 'terminal',
          code: `# Shell installer
$ curl -fsSL https://spock.leostera.dev/install.sh | sh

# Once on 0.19.0+, upgrade directly from the CLI
$ spock upgrade

# Cargo
$ cargo install --locked spock-cli --version 0.19.0

# npm
$ npm install -D spock-cli@0.19.0`,
        },
        {
          kind: 'links',
          items: [
            { label: 'Explore the interactive /benchmarks matrix', href: '/benchmarks' },
            { label: 'Read the full install & workflow guide', href: '/install.md' },
            { label: 'Browse v0.19.0 on GitHub', href: 'https://github.com/leostera/spock/releases/tag/v0.19.0' },
          ],
        },
      ],
    },
  ],
};
