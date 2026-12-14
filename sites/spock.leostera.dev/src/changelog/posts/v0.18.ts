import type { ReleasePost } from '../types.ts';

export const V0_18: ReleasePost = {
  slug: 'v0.18',
  version: '0.18.0',
  tag: 'v0.18.0',
  prevTag: 'v0.17.0',
  date: '2026-12-14',
  dateLabel: 'Dec. 14, 2026',
  title: '#1 fastest TLA+ model checker, universal WASI DST, TLA+/Quint migration, and host OOM protection',
  summary:
    'Spock 0.18.0 takes #1 overall on the 158-spec TLA+ Arena real-specs leaderboard (21.33 s auto / 89.23 s 1-worker, 158/158 exact TLC parity), adds universal WASI deterministic simulation testing (spock test), TLA+/Quint migration (spock migrate), static & state-space linting (spock lint), unified spock daemon + 16-tool spock mcp, and zero-OOM host memory protection.',
  ogImage: 'https://spock.leostera.dev/og/v0.18.png',
  intro: [
    'Spock 0.18.0 is out — and it is now the **fastest exact-state TLA+ model checker** across the 158 real-world specifications of the TLA+ Arena leaderboard, finishing all 158 specs in **21.33 s** (multi-core) and **89.23 s** (single-threaded) with **158/158 exact TLC state-count parity** and zero mismatches.',
    'Beyond raw speed (a **1.26× geomean** single-threaded CPU speedup over 0.17 across our core protocol suite), 0.18 ships four major workflow leaps: universal **WASI Deterministic Simulation Testing** (`spock test`), automated **TLA+ and Quint migration** (`spock migrate`), a **spec linter** (`spock lint`), a unified local **`spock daemon` + 16-tool `spock mcp`** server, and automatic **host OOM protection** across CPU, Metal GPU, and daemon.',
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
          text: 'Every real-world spec in [tlaplus/Examples](https://github.com/tlaplus/Examples) exercises a different hot path: bit-packed state hashing, tiny nested maps and sets, quantized action loops, and mixed-size BFS frontiers. Over 13 targeted engine waves in 0.18, we redesigned the CPU hot loop from the ground up — without changing a single semantic answer or giving up exact canonical state storage:',
        },
        {
          kind: 'items',
          items: [
            '**Wyhash fold + 4-lane state hashing:** replaced byte-by-byte state mixing with 128-bit multiply-fold hashing and 4-lane unrolling for states with 8+ words.',
            '**Synchronous hybrid Tier-1 promotion:** promotes hot models to Cranelift native machine code synchronously with a narrow `init_heavy` threshold so small specs pay zero JIT startup overhead while large specs hit native speed immediately.',
            '**Direct value-passing infallible JIT helpers (`helper_fast`):** eliminates frame/error-channel marshalling across pure helper calls inside hot transitions.',
            '**Cache-line-aligned `SmallL1` (512 × 64 B) & `empty_words`:** keeps small-state insertion and deduplication inside L1 cache without touching the main open-addressed table.',
          ],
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
          text: 'Across our 9-spec single-threaded CPU regression suite, 0.18.0 is **1.26× faster (geomean)** than 0.17.0 (up to **1.49×** faster on `btree.spock` and **1.43×** on `allocator_implementation.spock`):',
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
      heading: 'Universal WASI DST and model-driven testing (spock test)',
      blocks: [
        {
          kind: 'p',
          text: 'Model checking proves the design; **`spock test`** closes the loop against real production code. Declare `test name { .. }` blocks alongside models in any `.spock` file and run them deterministically across seeds, schedules, and injected faults:',
        },
        {
          kind: 'items',
          items: [
            '**Universal WASI DST (`mode = dst`):** compile your code to WASI Preview 1 (Rust, Go, Python, Ruby, TypeScript, BEAM, Zig, or C) and run it inside `spock-dst-wasm` with a deterministic virtual filesystem (power loss, torn writes, corruption), virtual clock, virtual network (partitions, drops, reordering), and deterministic host SQLite with sub-millisecond snapshot/restore.',
            '**Closed-loop model-driven testing (`mode = drive`):** Spock drives any executable over line-delimited JSON stdio, explores novel states with coverage-guided search, probes strictly-disabled actions, and shrinks any divergence or invariant violation down to a minimal failing prefix with `ddmin`.',
            '**Existing test-suite plugins stay first-class:** if you already have a Jest, Vitest, Go, pytest, Ruby, Elixir, Erlang, Gleam, Kotlin, C#, or Swift test suite, keep running it and pipe independently observed NDJSON traces to `spock trace <spec> - --json`.',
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
      ],
    },
    {
      id: 'migrate',
      heading: 'Migrate TLA+ and Quint specs with spock migrate',
      blocks: [
        {
          kind: 'p',
          text: 'Teams with existing TLA+ (`.tla` + `.cfg`) or Quint (`.qnt`) specifications no longer need to port them by hand. **`spock migrate`** parses TLA+ (via Tree-sitter) and Quint into idiomatic, statically typed `.spock` — inferring struct/enum/range/map types, translating primed actions and `UNCHANGED` clauses into clean record updates, and verifying 1:1 state parity.',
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
          text: 'Core compiler crates (`spock_syntax`, `spock_types`, `spock_ir`, `spock_engine`) remain strictly `.spock`-only; all migration logic is cleanly isolated in the new `spock_migrate` crate.',
        },
      ],
    },
    {
      id: 'lint-daemon-cli',
      heading: 'spock lint, unified spock daemon, 16-tool spock mcp, and a cleaner CLI',
      blocks: [
        {
          kind: 'items',
          items: [
            '**`spock lint`:** detects modeling bugs (vacuous invariants, shadowed bindings, unused actions, missing fairness) and state-space bloat (unbounded counters, missing symmetry), with concrete fix hints — wired directly into `spock lint`, `spock lsp`, and `spock mcp`.',
            '**Single binary (`spock daemon`):** removed the separate `spockd` executable. `spock daemon` (`start | status | watch | stop | serve`) keeps a warm Cranelift JIT cache, watches files to pre-warm checks, and runs a 150 ms host memory watchdog.',
            '**16-tool `spock mcp`:** exposes check, prove, lint, migrate, trace, fmt, and daemon tools over stdio for coding agents.',
            '**Tightened 12-command CLI + hidden `spock x`:** dropped redundant `spock generate` and `spock trace drive`, removed no-op check flags (`--coi`, `--por`, `--reduce`), and grouped developer diagnostics (`ir`, `types`, `dump-smt`, `memory`) under hidden `spock x`.',
          ],
        },
      ],
    },
    {
      id: 'oom-gpu',
      heading: 'Zero-OOM host memory protection and Metal GPU hardening',
      blocks: [
        {
          kind: 'p',
          text: 'Exploring an unbounded spec should never freeze your laptop or trigger the OS OOM killer. Spock 0.18 enforces a zero-dependency automatic host RAM safety floor (10% of host RAM, clamped to 512 MiB–4 GiB) plus an optional explicit **`--max-memory`** / `$SPOCK_MAX_MEMORY` cap (e.g. `16G`, `4096M`, `75%`) across CPU BFS, Apple Silicon Metal GPU (85% `recommended_max_working_set_size`), and `spock daemon`.',
        },
        {
          kind: 'p',
          text: 'When a check hits the budget, it stops cleanly in milliseconds with exit code 150 and `Out of available memory` (never polluting the result cache). Inspect live host memory stats anytime with `spock x memory`. We also fixed recursive call-argument unrolling cycles in Metal GPU lowering (`MCbtree --gpu` now finishes in 0.70 s instead of hanging, with 158/158 Arena specs completing cleanly under `--gpu`).',
        },
      ],
    },
  ],
  footerLinks: [
    { label: 'Explore the new interactive /benchmarks matrix', href: '/benchmarks' },
    { label: 'Read the full SKILL.md guide (spock skill)', href: '/install.md' },
    { label: 'Browse v0.18.0 on GitHub', href: 'https://github.com/leostera/spock/releases/tag/v0.18.0' },
  ],
};
