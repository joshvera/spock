import type { ReleasePost } from '../types.ts';

export const V0_18: ReleasePost = {
  slug: 'v0.18',
  version: '0.18.0',
  tag: 'v0.18.0',
  prevTag: 'v0.17.0',
  date: '2026-12-14',
  dateLabel: 'Dec. 14, 2026',
  title: 'Closing the loop on formal verification with agents',
  summary:
    'Spock 0.18.0 closes the end-to-end verification loop for humans and coding agents: #1 speed on the 158-spec TLA+ Arena, universal WASI deterministic simulation (spock test), TLA+/Quint migration (spock migrate), spock lint, unified spock daemon + 16-tool spock mcp, and host OOM protection.',
  ogImage: 'https://spock.leostera.dev/og/v0.18.png',
  intro: [
    'Spock 0.18.0 is out. Most formal tools stop at a green checkmark on a toy model and leave you — or your coding agent — to hope the real implementation agrees. This release closes that loop end to end: migrate existing specs (`spock migrate`), lint modeling mistakes (`spock lint`), check designs fast enough to stay in flow, test production code in a deterministic WASI sandbox (`spock test`), and drive every step through a unified `spock daemon` and 16-tool `spock mcp` server.',
    'Along the way, Spock became the **fastest exact-state TLA+ model checker** on the 158 real-world specifications of the TLA+ Arena leaderboard — finishing the entire corpus in **21.33 s** on multiple cores and **89.23 s** on a single core, with exact TLC state-count parity on all 158 specs and automatic host OOM protection so an unbounded model never freezes your machine.',
    'If you already have Spock installed, you can upgrade to 0.18.0 with:',
  ],
  installCmd: 'curl -fsSL https://spock.leostera.dev/install.sh | sh',
  sections: [
    {
      id: 'fastest-checker',
      heading: '#1 on the 158-spec TLA+ Arena leaderboard',
      blocks: [
        {
          kind: 'p',
          text: 'Real protocols stress very different parts of a model checker. Some spend almost all their time hashing small bit-packed records; others churn through nested maps, sets, and quantified action loops. In 0.18, we spent thirteen focused rounds tightening the CPU engine without relaxing exact canonical state storage or changing a single answer:',
        },
        {
          kind: 'bullets',
          items: [
            '*Faster state hashing:* replaced byte-by-byte mixing with a 128-bit wyhash fold and 4-lane unrolling for wider states.',
            '*Synchronous Tier-1 promotion:* tiny specs finish immediately in the interpreter with zero JIT startup cost, while larger models promote to Cranelift native machine code right away.',
            '*Direct JIT helpers:* pure helper calls inside hot transitions pass values directly without setting up frame or error-channel plumbing.',
            '*L1-friendly small-state table:* a cache-line-aligned `SmallL1` front table keeps compact states hot in L1 cache before spilling to the main seen set.',
          ],
        },
        {
          kind: 'p',
          text: 'On Apple M4 Pro with caching disabled, Spock finishes the full 158-spec [tlaplus/Examples](https://github.com/tlaplus/Examples) corpus ahead of `ttla 0.12.0` in both multi-core and single-worker runs:',
        },
        {
          kind: 'table',
          caption: '158 Real-Specs TLA+ Arena totals (Apple M4 Pro, --exact --no-cache, 158/158 exact TLC parity)',
          headers: ['Checker', 'Auto (12 workers)', 'Single worker (1w)', 'Parity'],
          numericCols: [1, 2],
          rows: [
            ['Spock 0.18.0 (default COI+POR)', '21.26 s', '—', '158 / 158'],
            ['Spock 0.18.0 (--exact)', '21.33 s', '89.23 s', '158 / 158 (exact TLC)'],
            ['ttla 0.12.0', '23.86 s', '91.15 s', '158 / 158'],
          ],
        },
        {
          kind: 'p',
          text: 'Compared against Spock 0.17.0 on our 9-spec single-threaded regression suite, 0.18.0 is **1.26× faster** (geometric mean), reaching **1.49×** on `btree.spock` and **1.43×** on `allocator_implementation.spock`:',
        },
        {
          kind: 'table',
          caption: 'Single-worker CPU speedups: Spock 0.18.0 vs. 0.17.0 (Apple M4 Pro, median of 3 runs, --no-cache)',
          headers: ['Spec', 'Distinct states', 'Spock 0.17 (1w)', 'Spock 0.18 (1w)', 'Speedup'],
          numericCols: [1, 2, 3, 4],
          rows: [
            ['btree.spock', '374,727', '2,041 ms', '1,374 ms', '1.49×'],
            ['allocator_implementation.spock', '17,701', '937 ms', '657 ms', '1.43×'],
            ['paxos.spock', '185,369', '1,290 ms', '944 ms', '1.37×'],
            ['readers_writers.spock', '21,527', '494 ms', '369 ms', '1.34×'],
            ['bcast_byz.spock', '45', '461 ms', '361 ms', '1.28×'],
            ['lamport_mutex.spock', '724,274', '1,014 ms', '800 ms', '1.27×'],
            ['paxos_commit.spock', '1,321,761', '4,116 ms', '3,438 ms', '1.20×'],
            ['bakery.spock', '655,200', '956 ms', '906 ms', '1.05×'],
            ['cf1s_folklore.spock', '2,057,174', '3,753 ms', '3,761 ms', '1.00×'],
          ],
        },
      ],
    },
    {
      id: 'wasi-dst',
      heading: 'Deterministic simulation testing with spock test',
      blocks: [
        {
          kind: 'p',
          text: 'Model checking tells you your *design* holds. It cannot tell you whether your implementation dropped a lock, misordered a retry, or corrupted a write-ahead log on power loss. In 0.18, **`spock test`** lets you declare executable `test` blocks right beside your models and run them deterministically across seeds, schedules, and injected faults.',
        },
        {
          kind: 'p',
          text: 'There are two modes depending on how your code is built:',
        },
        {
          kind: 'bullets',
          items: [
            '*Universal WASI DST (`mode = dst`):* compile your service to WASI Preview 1 (from Rust, Go, Python, Ruby, TypeScript, BEAM, Zig, or C) and run it inside `spock-dst-wasm`. Every clock tick, disk write, network packet, and SQLite query goes through a deterministic host that can inject torn writes, crashes, partitions, drops, and reordering — then replay any failure byte-for-byte.',
            '*Model-driven stdio testing (`mode = drive`):* point Spock at any executable speaking line-delimited JSON. Spock drives actions using coverage-guided exploration, probes actions that *should* be refused, and shrinks any counterexample down to a minimal failing trace with `ddmin`.',
          ],
        },
        {
          kind: 'code',
          lang: 'spock',
          caption: 'Declare deterministic simulation or model-driven tests right next to the model',
          code: `test ledger_drive {
    model = conserved;
    mode = drive;               // or \`dst\` (universal WASI / native Rust DST)
    runtime = bun;              // rust | js | bun | node | python | ruby | go | beam | exec
    entry = "driver/ledger.ts";
    strategy = coverage;
    seeds = 50;
    steps = 30;
    faults = { drop: 10, reorder: 20 };
    shrink = true;
    coverage = strict;
    expect = ok;
}`,
        },
        {
          kind: 'p',
          text: 'Existing test-suite integrations stay first-class. If you already test with Jest, Vitest, Go, pytest, Ruby, Elixir, Erlang, Gleam, Kotlin, C#, or Swift, keep your suite and pipe observed NDJSON traces straight into `spock trace <spec> - --json`.',
        },
      ],
    },
    {
      id: 'migrate',
      heading: 'Migrating TLA+ and Quint specs with spock migrate',
      blocks: [
        {
          kind: 'p',
          text: 'If your team already has TLA+ (`.tla` + `.cfg`) or Quint (`.qnt`) models, you no longer have to port them by hand. **`spock migrate`** parses TLA+ and Quint into idiomatic, statically typed `.spock` — inferring struct, enum, range, and map types, turning primed formulas and `UNCHANGED` clauses into clean record updates, and preserving exact model semantics.',
        },
        {
          kind: 'code',
          lang: 'terminal',
          caption: 'Translate a TLA+ spec and its .cfg file into typed .spock',
          code: `$ spock migrate TwoPhase.tla TwoPhase.cfg -o two_phase.spock
$ spock check two_phase.spock --exact`,
        },
        {
          kind: 'p',
          text: 'We hardened `spock migrate` against all 158 real-world specs in the TLA+ Arena leaderboard until every single one migrated cleanly and matched TLC state-for-state. The core compiler crates (`spock_syntax`, `spock_types`, `spock_ir`, `spock_engine`) stay strictly `.spock`-only; all migration code lives in the new `spock_migrate` crate.',
        },
      ],
    },
    {
      id: 'lint',
      heading: 'Catching modeling mistakes early with spock lint',
      blocks: [
        {
          kind: 'p',
          text: 'Some of the worst spec bugs still pass `spock check` — an invariant that is vacuously true, an action that can never fire, a shadowed binding, or an unbounded counter that quietly blows up the state space. **`spock lint`** combines static analysis with lightweight state-space checks to flag these patterns and suggest concrete fixes.',
        },
        {
          kind: 'p',
          text: 'The same lint engine runs in the CLI (`spock lint`), inside your editor via `spock lsp`, and as a tool in `spock mcp`.',
        },
      ],
    },
    {
      id: 'daemon-cli',
      heading: 'One binary, a unified daemon, and a smaller CLI',
      blocks: [
        {
          kind: 'p',
          text: 'Spock 0.18 drops the separate `spockd` executable. Everything now lives under a single `spock` binary, and **`spock daemon`** (`start`, `status`, `watch`, `stop`, `serve`) manages the warm Cranelift JIT cache, watches `.spock` files for edits, and serves background checks across your editor and test runners.',
        },
        {
          kind: 'p',
          text: 'For coding agents, **`spock mcp`** exposes 16 tools over stdio covering checking, proofs, linting, migration, trace validation, formatting, and daemon status. At the same time, we trimmed the top-level CLI down to 12 focused commands — removing redundant `spock generate` and `spock trace drive`, dropping no-op flags (`--coi`, `--por`, `--reduce`), and moving internal diagnostics (`ir`, `types`, `dump-smt`, `memory`) under a hidden `spock x` toolbox.',
        },
      ],
    },
    {
      id: 'oom-gpu',
      heading: 'Host OOM protection and Metal GPU hardening',
      blocks: [
        {
          kind: 'p',
          text: 'Exploring a huge or accidentally unbounded model should *never* freeze your laptop or wake the OS OOM killer. Spock 0.18 enforces an automatic host RAM safety floor — reserving 10% of host memory (clamped between 512 MiB and 4 GiB) — across CPU search, Apple Silicon Metal GPU search (capped at 85% of the GPU working set), and `spock daemon`.',
        },
        {
          kind: 'p',
          text: 'You can also set an explicit cap with **`--max-memory`** or `$SPOCK_MAX_MEMORY` (for example `16G`, `4096M`, or `75%`). When a run hits the ceiling, Spock stops cleanly in milliseconds with exit code `150` and `Out of available memory`, without polluting the result cache. You can inspect live host memory readings anytime via `spock x memory`.',
        },
        {
          kind: 'p',
          text: 'Finally, we fixed a cycle in recursive call-argument unrolling during Metal GPU lowering. `MCbtree --gpu` now completes in 0.70 s instead of hanging, and all 158 Arena specs complete cleanly under `--gpu`.',
        },
      ],
    },
    {
      id: 'upgrading',
      heading: 'Upgrading to 0.18.0',
      blocks: [
        {
          kind: 'p',
          text: 'Install or upgrade with the shell installer, Cargo, or npm:',
        },
        {
          kind: 'code',
          lang: 'terminal',
          code: `# Shell installer
$ curl -fsSL https://spock.leostera.dev/install.sh | sh

# Cargo
$ cargo install --locked spock-cli --version 0.18.0

# npm
$ npm install -D spock-cli@0.18.0`,
        },
        {
          kind: 'links',
          items: [
            { label: 'Explore the interactive /benchmarks matrix', href: '/benchmarks' },
            { label: 'Read the full install & workflow guide', href: '/install.md' },
            { label: 'Browse v0.18.0 on GitHub', href: 'https://github.com/leostera/spock/releases/tag/v0.18.0' },
          ],
        },
      ],
    },
  ],
};
