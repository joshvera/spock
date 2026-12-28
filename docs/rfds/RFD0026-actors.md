# RFD 0026: Structural Actors, Lowered Mailboxes, and Fault Injection

- **Status:** Draft / Implementing (v0.19)
- **Author:** Leo + Spock
- **Crates affected:** `spock_syntax`, `spock_types`, `spock_lsp` (pure frontend desugaring into existing `spock_ir::Program`)

## 1. Motivation

Distributed protocols and actor systems in TLA+ or raw Spock require substantial boilerplate:
declaring per-process maps, message-bag or queue fields, nondeterministic message unpacking,
and manual `next` dispatchers — and testing a protocol under a different transport (e.g.
Cloudflare Durable Objects vs. Erlang/BEAM vs. unordered TCP RPC) or under network faults
requires rewriting the specification itself.

This RFD adds first-class **actor** syntax to Spock with:
1. **Structural message interfaces** derived automatically from `receive { .. }` arms.
2. **Lowered mailboxes** parameterized per `model` along three orthogonal transport axes
   (**Ordering**, **Multiplicity**, **Durability**) plus optional bounded capacity (`Cap(N)`).
3. **Declarative fault injection** (`drop`, `duplicate`, `reorder`, `crash`) synthesized right
   into the lowered mailbox/actor transitions and automatically marked `hidden` for trace
   validation.
4. **Zero IR or engine changes**: actors desugar completely in `spock_types` into standard
   `spock_ir::Program` constructs, so Cranelift JIT, VM/WASM, Metal/CUDA GPU, Z3/cvc5
   `spock prove`, `spock trace`, `spock test`, `spock lint`, `spock migrate --to tla/quint`,
   and `spock mcp` REPL all work automatically.

## 2. Syntax

All new words (`actor`, `loop`, `done`, `receive`, `send`, `send_all`) are **contextual** so
every existing `.spock` specification remains 100% valid.

### 2.1 `actor` declaration

```spock
actor TM(TMState) {
    init() { TMState { phase: Collecting, prepared: {} } }
    done(self) { self.phase == Committed || self.phase == Aborted }

    action commit(self) {
        require all rm: RM { rm in self.prepared };
        send_all(RM, Commit);
        TMState { ..self, phase: Committed }
    }

    action abort(self) {
        send_all(RM, Abort);
        TMState { ..self, phase: Aborted }
    }

    loop(self) {
        any {
            receive {
                Prepared(rm: RM) => TMState { ..self, prepared: self.prepared | { rm } },
            },
            self.commit(),
            self.abort(),
        }
    }
}
```

Inside `actor Name(StateType) { ... }`:
- `init() { .. }` — initial state(s) of the actor (implicitly returns `StateType`; may use `one_of`, `any`, `require`).
- `done(self) { .. }` — optional termination predicate (implicitly returns `Bool`). When `done(self)` holds, `loop(self)` is automatically guarded out (`require !self.done()`).
- `loop(self) { .. }` — one atomic step of the actor (implicitly returns `StateType`).
- Helper `action name(self, ..) [-> StateType] { .. }` and pure `fn name(self, ..) -> T { .. }` methods may also be defined inside the actor block and called via `self.name(..)`.
- `self` refers to the actor's local `StateType` (`self.phase`, `RMState { ..self }`).
- `&self` evaluates to the actor's own PID/address (available for indexed actors; in `send(self, msg)` bare `self` is shorthand for the current actor, and `send(&self, msg)` is also accepted).

### 2.2 `receive`, `send`, and `send_all`

- **`receive { Variant(arg1: T1, ..) [if guard] => body, .. }`**:
  - Extracts a matching message from the current actor's mailbox and executes `body`.
  - Every `receive` arm across `loop` and helper `action`s of actor `A` contributes to `A`'s **structural receive interface**. If a variant name appears in more than one `receive` block in `A`, its payload types may be omitted after the first and must agree if repeated.
- **`send(target, Msg(e1, ..));`** (statement inside actor blocks):
  - Targets:
    - `self` or `&self` → current actor's post-state mailbox.
    - `<field>` → singleton actor field `field: Actor` on the enclosing `struct`.
    - `<id_expr>` → actor pool `field: Map<Id, Actor>` uniquely matching `id_expr`'s type (or explicit `field[id_expr]` when multiple pools share an ID type).
  - `Msg(e1, ..)` is structurally type-checked against the resolved target actor's receive interface.
- **`send_all(targets, Msg(e1, ..));`** (statement inside actor blocks):
  - Broadcasts `Msg(e1, ..)` atomically to every actor ID in an ID type (e.g. `RM`) or `Set<Id>` expression (e.g. `self.members`).

### 2.3 Composing actors in a `struct` and `model`

Actors are first-class types in any `struct`:

```spock
struct TwoPhase {
    tm: TM,
    rms: Map<RM, ResourceManager>,
}

impl TwoPhase {
    fn consistent(self) -> Bool {
        all r1: RM, r2: RM {
            !(self.rms[r1].phase == RMCommitted && self.rms[r2].phase == RMAborted)
        }
    }
}

model ideal {
    type RM = { r1, r2, r3 };
    init = TwoPhase::init;
    next = TwoPhase::next;
    invariants = [TwoPhase::consistent];
    symmetry = [RM];
}
```

Any `struct S` containing actor fields (`f: Actor` or `f: Map<Id, Actor>`) automatically gets:
- `S::init()` — initializes every actor via its `init()` and all mailboxes to empty.
- `S::next(self)` — nondeterministically steps one actor instance (`any` over all singletons and pools) plus any configured fault transitions.
- `S::done(self)` — holds iff every actor declaring `done(self)` satisfies `done(self)`. Automatically wired into `terminal = S::done;` unless the model sets `terminal` or `deadlock = false`.

### 2.4 Composable Mailbox Configuration & Fault Injection

Each `model` may configure mailbox properties and fault injection:

```spock
model beam_process {
    ..ideal;
    mailbox = [Ordered, Ephemeral, RepeatsAllowed];      // defaults
}

model durable_object {
    ..ideal;
    mailbox = [Ordered, Durable, RepeatsAllowed];
    faults = [crash];
}

model tcp_lossy {
    ..ideal;
    mailbox = [Unordered, Ephemeral, RepeatsAllowed, Cap(4)];
    faults = [drop, duplicate];
}

model idempotent_fast {
    ..ideal;
    mailbox = [Unordered, Ephemeral, Deduplicated];
}
```

#### Orthogonal Mailbox Axes
| Axis | Values | Default |
| --- | --- | --- |
| **Ordering** | `Ordered` (FIFO) \| `Selective` (BEAM selective FIFO) \| `Unordered` | `Ordered` |
| **Multiplicity** | `RepeatsAllowed` (preserves duplicates like `[1,1,1]`) \| `Deduplicated` (idempotent) | `RepeatsAllowed` |
| **Durability** | `Ephemeral` (wiped on crash and actor `done`) \| `Durable` (survives crash and `done`) | `Ephemeral` |
| **Capacity** *(optional)* | `Cap(N)` (guards `send` with `inbox.len() < N`) | unbounded |

Any omitted axis takes its default (`Ordered`, `Ephemeral`, `RepeatsAllowed`).

#### Fault Injection (`faults = [...]`)
Every injected fault step is automatically added to `hidden`:
- `drop` — non-deterministically drops one message from any non-empty mailbox.
- `duplicate` — non-consuming delivery option on `receive` (retains the delivered message for redelivery without unbounded queue growth).
- `reorder` — on `Ordered`/`Selective` queues, swaps two distinct adjacent queued messages (or delivers out of order).
- `crash` — non-deterministically resets an actor back to its `init()` state; wipes its mailbox under `Ephemeral` and preserves its mailbox intact under `Durable`.

## 3. Small-Step Operational Semantics

Let a global configuration be $\Sigma = \langle \sigma, \mu \rangle$ where $\sigma : \text{Pid} \to \text{State}$ and $\mu : \text{Pid} \to \text{Box}$.
Local evaluation $\langle e, \rho, \iota \rangle \Downarrow_a \langle v, \iota', \Delta \rangle$ evaluates step expression $e$ for actor $a$ with input mailbox $\iota = \mu(a)$, producing next state $v$, post-receive mailbox $\iota'$, and emitted sends $\Delta \in (\text{Pid} \times \text{Msg})^*$.

- **(E-Require)** If $\llbracket c \rrbracket_\rho = \text{false}$, no derivation exists (no sends escape).
- **(E-Send / E-SendAll)** Prepends $(b, \hat{m})$ (or $[(b_1,\hat{m}), \dots, (b_k,\hat{m})]$) to $\Delta$.
- **(R-Ordered)** Peeks $\iota = m :: q$; if $\text{match}(m, R) = (j, \rho_p)$, continues with $\iota_{\text{rem}} = q$.
- **(R-Selective)** Finds $i = \min \{ r \mid \text{match}(\iota[r], R) \text{ defined} \}$, removes only index $i$ while preserving all other messages in order.
- **(R-Unordered)** Picks any $m \in \iota$ (or index $i \in [0, |\iota|)$ for `RepeatsAllowed`) matching an arm and removes that one occurrence.
- **(S-Actor)** When $\llbracket e_{\text{done}} \rrbracket_{\sigma(a)} = \text{false}$ and $\langle e_{\text{loop}}, [\text{self} \mapsto \sigma(a), \text{self}() \mapsto a], \mu(a) \rangle \Downarrow_a \langle s', \iota', \Delta \rangle$:
  - Under `Ephemeral`, if $\llbracket e_{\text{done}} \rrbracket_{s'} = \text{true}$, $\iota'' = \emptyset$; otherwise $\iota'' = \iota'$.
  - Under `Durable`, $\iota'' = \iota'$.
  - $\mu' = \text{apply}(\mu[a \mapsto \iota''], \Delta)$ (so `send(self, m)` always lands in the post-state mailbox after `receive` removal).
  - $\langle \sigma, \mu \rangle \xrightarrow{a} \langle \sigma[a \mapsto s'], \mu' \rangle$.
- **(F-Crash)** For $s_0 \in \text{Init}_a$:
  - `Ephemeral`: $\langle \sigma, \mu \rangle \xrightarrow{\tau_{\text{crash}}} \langle \sigma[a \mapsto s_0], \mu[a \mapsto \emptyset] \rangle$ (when $\sigma(a) \neq s_0 \lor \mu(a) \neq \emptyset$).
  - `Durable`: $\langle \sigma, \mu \rangle \xrightarrow{\tau_{\text{crash}}} \langle \sigma[a \mapsto s_0], \mu \rangle$ (when $\sigma(a) \neq s_0$).

## 4. Lowering Strategy

Desugaring runs as a pure AST-to-AST pass in `spock_types` right before normal lowering:
1. Synthesizes `type __ActorMsg_<A> = | ...` for each actor with `receive` arms.
2. Rewrites `struct S` actor fields to their concrete state types and adds `__inbox_<field>` fields (`Set<Msg>` for `Unordered + Deduplicated`, `Seq<Msg>` otherwise).
3. Generates `impl S` with `init`, `done`, per-actor step actions, fault actions, and `next`, plus updates `model` entries (`terminal`, `hidden`) and removes `mailbox`/`faults` keys after lowering.
4. All source spans inside user `actor` expressions are preserved so type diagnostics point directly to the author's code.
