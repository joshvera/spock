import type { ReleasePost } from '../types.ts';

export const V0_20: ReleasePost = {
  slug: 'v0.20',
  version: '0.20.0',
  tag: 'v0.20.0',
  prevTag: 'v0.19.0',
  date: '2026-12-23',
  dateLabel: 'Dec. 23, 2026',
  title: 'Check the TLA+ operators TLC refuses',
  summary:
    'Spock 0.20.0 checks the three TLA+ behavioral operators TLC has refused for 30 years — guarantees (-+->), exists_var (\\EE) with refines ... hiding, and forall_var (\\AA) — across explicit-state BFS/liveness (Phase 1 & Phase 2), native SMT prove/--symbolic, and TLA+ migration, backed by 74 Lean 4 theorems (0 sorry) and a 9-issue soundness hardening wave (#81–#89).',
  ogImage: 'https://spock.leostera.dev/og/v0.20.png',
  intro: [
    'For thirty years, TLA+ has included three behavioral operators that sit at the heart of compositional verification and refinement: Abadi–Lamport while-plus (`-+->`) for circular assume–guarantee reasoning, existential temporal hiding (`\\EE`) for history, stuttering, and prophecy variables, and universal temporal quantification (`\\AA`). And for thirty years, TLC has rejected all three on sight.',
    'Spock 0.20.0 (RFD0027) checks all three **exactly** — with zero new reserved keywords. **`guarantees(F, G)`**, **`exists_var x: T { F }`** (plus first-class **`refines ... hiding`** sugar), and **`forall_var x: T { F }`** run across both explicit-state backends (Cranelift JIT and VM, covering Phase 1 safety and Phase 2 general LTL / liveness), our built-in pure-Rust native SMT prover (`spock prove` and `spock check --symbolic`), two-way TLA+ migration (`spock migrate`), and Tree-sitter/Neovim/VS Code highlighting — all formally proved sound and complete in **74 Lean 4 theorems (`0 sorry`)** in `TypedTLA/TemporalOps.lean`. Rounding out the release is a 9-issue soundness hardening wave (**#81–#89**, reported by **Josh Vera**, [@joshvera](https://github.com/joshvera)) across COI, POR, fairness scoping, and TLA+ migration.',
    'If you already have Spock installed, you can upgrade to 0.20.0 with:',
  ],
  installCmd: 'curl -fsSL https://spock.leostera.dev/install.sh | sh',
  sections: [
    {
      id: 'guarantees',
      heading: 'Compose contracts without circularity using guarantees(F, G)',
      blocks: [
        {
          kind: 'p',
          text: 'Ordinary temporal implication `E ==> M` breaks down the moment two components depend on each other: `(E ==> M) && (M ==> E)` holds *vacuously* when both sides violate their contracts on the very same step. Abadi and Lamport introduced while-plus (`E -+-> M`) to fix that: `M` must hold **at least one step longer** than `E` along every finite prefix. That one-step asymmetry makes circular assume–guarantee composition sound: `(E -+-> M) && (M -+-> E)` implies both safety closures `C(E) && C(M)`.',
        },
        {
          kind: 'p',
          text: 'In Spock 0.20.0, write **`guarantees(F, G)`** directly in any `Temporal` property. If the environment breaks first at step 1 and the system breaks at step 2, `guarantees(F, G)` passes; if both break simultaneously on step 1, `F ==> G` passes vacuously while `guarantees(F, G)` catches the violation immediately and prints the exact shortest failing prefix.',
        },
        {
          kind: 'code',
          lang: 'spock',
          caption: 'Simultaneous contract failure vs. sound circular assume–guarantee composition',
          code: `struct State { req: Bool, ack: Bool }

impl State {
    action init() -> State { State { req: false, ack: false } }

    action next(self) -> State {
        any {
            self,
            { require !self.req && !self.ack; State { req: true, ack: false } },
            { require self.req && !self.ack;  State { req: true, ack: true } },
            { require self.req && self.ack;   State { req: false, ack: true } },
            { require !self.req && self.ack;  State { req: false, ack: false } },
        }
    }
}

fn env_c() -> Temporal {
    (fn(s: State) { !s.req })
        && always(fn(s: State, next: State) {
            (next.req && !s.req ==> !s.ack) && (!next.req && s.req ==> s.ack)
        })
}

fn sys_c() -> Temporal {
    (fn(s: State) { !s.ack })
        && always(fn(s: State, next: State) {
            (next.ack && !s.ack ==> s.req) && (!next.ack && s.ack ==> !s.req)
        })
}

// Sound circular assume-guarantee composition (Abadi-Lamport Theorem 1):
fn mutual() -> Temporal {
    guarantees(env_c(), sys_c()) && guarantees(sys_c(), env_c())
}

// Add liveness on top of the safety contract with guarantees(F, G) && (F ==> G):
fn full_ag() -> Temporal {
    guarantees(env_c(), sys_c()) && (env_c() ==> sys_c())
}

model handshake {
    init = State::init;
    next = State::next;
    properties = [mutual];
}`,
        },
        {
          kind: 'p',
          text: 'Under the hood, Phase 1 safety `guarantees(F, G)` compiles to a **1-bit deterministic `env_ok` monitor** folded straight into safety BFS (at most 2× product states, zero synthetic stutter edges). For Phase 2 arbitrary LTL formulas (such as `guarantees` over `leads_to`, `eventually`, or disjunctions of `always`), Spock computes safety-closure pruned GPVW Büchi automata and determinizes them on the fly via NFA→DFA powerset tracking.',
        },
      ],
    },
    {
      id: 'exists-var-hiding',
      heading: 'Verify prophecy, history, and stuttering refinements with exists_var and refines ... hiding',
      blocks: [
        {
          kind: 'p',
          text: 'Many real protocol refinements cannot be witnessed by a plain state function `State -> AbsState`. You need a **history** variable to remember a past decision, a **stuttering** variable to take multiple abstract steps during a single concrete step, or an Abadi–Lamport **prophecy** variable to guess a future nondeterministic choice. Previously that meant polluting your concrete `State` struct with auxiliary fields — and TLC still could not check prophecy variables directly.',
        },
        {
          kind: 'p',
          text: 'Spock 0.20.0 adds **`exists_var x: T { F }`** (Lamport’s `\\EE x : F`), **`after(x)`** to refer to the hidden variable’s next-state value inside step predicates (statically rejected in state predicates or on rigid quantifiers), and first-class refinement sugar **`refines = [abs_spec via State::as_abs hiding guess: Val]`** (including multi-variable `hiding (f: Bool, n: 0..=1)`). Your concrete `State` stays completely clean:',
        },
        {
          kind: 'code',
          lang: 'spock',
          caption: 'Check an Abadi–Lamport prophecy refinement directly — with zero auxiliary fields on State',
          code: `type Val;

struct AbsState { out: Option<Val>, prophecy: Val }
impl AbsState {
    action init() -> AbsState {
        any g: Val { AbsState { out: None, prophecy: g } }
    }
    action next(self) -> AbsState {
        require self.out == None;
        AbsState { out: Some(self.prophecy), prophecy: self.prophecy }
    }
}
spec abs_choice {
    init = AbsState::init;
    next = AbsState::next;
}

struct State { out: Option<Val> }
impl State {
    action init() -> State { State { out: None } }
    action next(self) -> State {
        if self.out == None {
            any v: Val { State { out: Some(v) } }
        } else {
            self
        }
    }
    fn as_abs(self, guess: Val) -> AbsState {
        AbsState { out: self.out, prophecy: guess }
    }
}

model refine_ok {
    type Val = {v1, v2, v3};
    init = State::init;
    next = State::next;
    refines = [abs_choice via State::as_abs hiding guess: Val];
}

// Or write behavioral quantification directly with after(x):
fn prophecy_prop() -> Temporal {
    exists_var guess: Val {
        (fn(s: State) { s.out == None })
            && always(fn(s: State, next: State) {
                (s.out == None && next.out == Some(guess) && after(guess) == guess)
                    || (next.out == s.out && after(guess) == guess)
            })
    }
}`,
        },
        {
          kind: 'p',
          text: 'Spock handles both safety and full liveness inside `exists_var` (including `refines ... hiding` when the abstract spec declares `weakly_fair` or `strongly_fair` fairness):',
        },
        {
          kind: 'bullets',
          items: [
            '*Phase 1 safety (`BitSet<T>` belief-set tracking):* during BFS, Spock maintains the exact subset of finite hidden values `T` still consistent with the visible prefix, closed under hidden-only stuttering transitions (`StutterReach`). By König’s Lemma, a finite concrete run can be extended to an infinite hidden witness if and only if the belief set stays nonempty.',
            '*Phase 2 liveness & abstract fairness:* for `eventually`, `always(eventually(...))`, or abstract `weakly_fair` / `strongly_fair` clauses inside `exists_var`, Spock projects the generalized Büchi automaton over `T`, applies per-SCC multi-acceptance counter degeneralization, and complements it via **Miyano–Hayashi** breakpoint complementation (for weak automata) or **Kupferman–Vardi** rank-based complementation (for general non-weak Büchi automata).',
          ],
        },
      ],
    },
    {
      id: 'forall-var',
      heading: 'Quantify over adversarial hidden histories with forall_var',
      blocks: [
        {
          kind: 'p',
          text: 'Where `exists_var` asks whether *some* hidden evolution witnesses a property, **`forall_var x: T { F }`** (Lamport’s `\\AA x : F`) asserts that `F` holds for **every** possible evolution of `x: T` — including adversarial hidden changes during visible stuttering steps. It satisfies exact De Morgan duality with `exists_var` (`forall_var x { F }` is equivalent to `!exists_var x { !F }`) and works for both safety and arbitrary LTL properties under model fairness.',
        },
        {
          kind: 'code',
          lang: 'spock',
          caption: 'Universal behavioral quantification catches adversarial hidden schedules and stutter changes',
          code: `struct State { x: Int }

impl State {
    action init() -> State { State { x: 0 } }
    action step(self) -> State {
        require self.x < 2;
        State { x: self.x + 1 }
    }
    action next(self) -> State { self.step() }
}

// Holds across every possible evolution of hidden h, under weak fairness:
fn reaches_two_conditionally() -> Temporal {
    forall_var h: Bool {
        always(fn(s: State) { h }) ==> eventually(fn(s: State) { s.x == 2 && h })
    }
}

// Caught even on a visible stutter: an adversary can flip h while s.x stays fixed!
fn stutter_adversary() -> Temporal {
    forall_var h: Bool {
        always(fn(s: State, next: State) { after(h) == h })
    }
}

model fair_forall {
    init = State::init;
    next = State::next;
    deadlock = false;
    fairness = [weakly_fair(State::step)];
    properties = [reaches_two_conditionally];
}`,
        },
        {
          kind: 'p',
          text: 'Spock lowers `forall_var x: T { F }` to an exact **`S × T` product graph** (explicitly including hidden transitions during visible stutters) and verifies it with the existing safety BFS and Büchi liveness engine across both Cranelift JIT and VM backends.',
        },
      ],
    },
    {
      id: 'smt-migrate-editors',
      heading: 'Native SMT proofs, TLA+ roundtrip migration, and editor support',
      blocks: [
        {
          kind: 'p',
          text: 'RFD0027 ships end-to-end across the entire Spock toolchain on day one — not just the explicit-state engine:',
        },
        {
          kind: 'bullets',
          items: [
            '*Native SMT (`spock prove` & `spock check --symbolic`):* `spock_smt` encodes `guarantees` (1 Boolean per step), `forall_var`, and belief-set `exists_var` / `refines ... hiding` for both bounded symbolic checking (returning exact shortest counterexample depths) and unbounded inductive `spock prove` — tested identically on Spock’s built-in pure-Rust `Native` solver and external `Z3`.',
            '*Two-way TLA+ migration (`spock migrate`):* imports TLA+ `-+->`, `\\EE`, and `\\AA` (including primed hidden variables and `UNCHANGED` clauses) straight into `guarantees(...)`, `exists_var`, `forall_var`, and `after(x)`, and exports `.spock` specs using those operators cleanly back to TLA+ (`.tla`) with full roundtrip validation.',
            '*Tree-sitter, Neovim, and VS Code highlighting:* `editors/tree-sitter-spock`, `editors/spock.nvim`, and `editors/vscode-spock` highlight `guarantees`, `exists_var`, `forall_var`, `after`, and `refines ... hiding` cleanly, with matching folds, indents, and locals queries.',
          ],
        },
        {
          kind: 'code',
          lang: 'terminal',
          caption: 'Check, prove, symbolically test, and roundtrip-migrate RFD0027 properties',
          code: `$ spock check spec/handshake.spock
$ spock prove spec/handshake.spock --model unbounded
$ spock check spec/prophecy.spock --symbolic --depth 6

# Import existing TLA+ specs using -+->, \\EE, or \\AA and export cleanly back
$ spock migrate HandshakeAG.tla HandshakeAG.cfg -o handshake_ag.spock
$ spock migrate handshake_ag.spock --to tla -o HandshakeAG_out.tla`,
        },
      ],
    },
    {
      id: 'lean-proofs',
      heading: '74 Lean 4 theorems proving Phase 1 & Phase 2 sound and complete',
      blocks: [
        {
          kind: 'p',
          text: 'Every semantic law and engine construction behind RFD0027 is formally mechanized in [`formal/TypedTLA/TypedTLA/TemporalOps.lean`](https://github.com/leostera/spock/blob/main/formal/TypedTLA/TypedTLA/TemporalOps.lean) — **4,171 lines**, **74 theorems**, **`0 sorry`**, zero Mathlib, and zero custom axioms (bringing Typed TLA’s full Lean 4 formalization past **25,300 lines** across 33 files):',
        },
        {
          kind: 'table',
          caption: 'Key mechanized theorems in TypedTLA/TemporalOps.lean (74 theorems, 0 sorry)',
          headers: ['Area', 'Representative theorems', 'What it guarantees'],
          rows: [
            [
              'Abadi–Lamport semantics',
              'guarantees_isSafety, guarantees_eq_closures, guarantees_composition, guarantees_strict_vs_imp_witness',
              'guarantees(F, G) is always safety, depends only on C(F)/C(G), supports sound circular composition, and strictly separates from F ==> G',
            ],
            [
              'Phase 1 safety engines',
              'safety_guarantees_iff_monitor, konig_lemma, safety_existsVar_iff_belief_nonempty, prophecy_existsVar_witness, forallVar_iff_product',
              '1-bit env_ok monitor, stuttering-closed BitSet<T> belief-set tracking (history/prophecy/stuttering), and S × T product graph are sound and complete',
            ],
            [
              'Phase 2 general LTL guarantees',
              'live_prune_preserves_language, safetyClosureAut_accepts_iff, guarantees_general_ltl_bfs_iff',
              'Live-state pruning and NFA→DFA safety-closure powerset tracking decide arbitrary LTL guarantees(F, G) exactly',
            ],
            [
              'Phase 2 liveness exists_var',
              'projNba_accepts_iff_exists_witness, gba_scc_degen_preserves_language, miyano_hayashi_weak_complement_iff, kv_ranking_sound, kv_ranking_complete_tight',
              'NBA projection, per-SCC multi-acceptance degeneralization, Miyano–Hayashi weak complementation, and tight 2m Kupferman–Vardi rank complementation are exact',
            ],
          ],
        },
      ],
    },
    {
      id: 'soundness-wave',
      heading: 'Soundness hardening across COI, POR, fairness, and migration (#81–#89)',
      blocks: [
        {
          kind: 'p',
          text: 'Huge thanks to **Josh Vera** ([@joshvera](https://github.com/joshvera)) for filing nine razor-sharp soundness issues (**#81–#89**) that caught subtle edge cases across our static reductions, fairness lowering, and TLA+ migrator. Every issue is fixed in 0.20.0 with dedicated regression suites verifying `exact == coi == por == (coi + por)` across both Cranelift JIT and VM backends:',
        },
        {
          kind: 'bullets',
          items: [
            '*COI & POR soundness (#81, #82, #83, #84):* eliminated `i64::MIN` `.abs()` panics in COI/POR range analysis (#81); stopped assuming unchecked `Range`-typed function parameters and temporary struct fields are bounded small integers so integer overflows are never missed (#82); kept dead fields of unyielded `State` literals live whenever evaluating them can error (#83); and pinned all state fields whenever whole `State` values are observed via equality, `Map` keys, or `Set` membership (#84).',
            '*Fairness & temporal quantifier scoping (#85, #86):* closure parameters inside `weakly_fair`, `strongly_fair`, and temporal predicates now properly shadow outer quantifier binders of the same name (#85), and quantifier scopes are cleanly restored so binders never leak to sibling fairness clauses or clobber nested outer bindings (#86).',
            '*TLA+ migration soundness (#87, #88, #89):* `spock migrate` preserves extra singleton values in `Range \\cup {n}` unions such as `Seats \\cup {Count}` instead of narrowing them away (#87), keeps predicates that serve as both `Init` and `INVARIANT` in the checked invariants list (#88), and retains `TypeOK` whenever inferred Spock field types are wider than the TLA+ domain (#89).',
          ],
        },
      ],
    },
    {
      id: 'upgrading',
      heading: 'Upgrading to 0.20.0',
      blocks: [
        {
          kind: 'p',
          text: 'Upgrade directly from 0.19.0 with `spock upgrade`, or install via the shell installer, Cargo, or npm:',
        },
        {
          kind: 'code',
          lang: 'terminal',
          code: `# Upgrade in place (from 0.19.0+)
$ spock upgrade

# Shell installer
$ curl -fsSL https://spock.leostera.dev/install.sh | sh

# Cargo
$ cargo install --locked spock-cli --version 0.20.0

# npm
$ npm install -D spock-cli@0.20.0`,
        },
        {
          kind: 'links',
          items: [
            { label: 'Compare Spock vs TLA+ & TLC', href: '/compare/tla' },
            { label: 'Explore all Spock logics on /features', href: '/features' },
            { label: 'Read the Lean 4 papers & proofs on /research', href: '/research' },
            { label: 'Browse v0.20.0 on GitHub', href: 'https://github.com/leostera/spock/releases/tag/v0.20.0' },
          ],
        },
      ],
    },
  ],
};
