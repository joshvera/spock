/**
 * /install.md: what an agent reads when someone pastes the onboarding prompt. Installs spock,
 * prints the built-in language reference (`spock skill`), and walks through CPU/GPU checking,
 * unbounded proving with CTI triage, and coverage-gated production trace validation.
 */
import { EXAMPLES_CATALOGUE, EXAMPLES_VERSION, FEATURE_EXAMPLES, exampleSource } from './preview.ts';

export const ORIGIN = 'https://spock.leostera.dev';

export const INSTALL_GUIDE_PATH = '/install.md';
export const onboardPrompt = `Fetch and follow the instructions at ${ORIGIN}${INSTALL_GUIDE_PATH} to set up spock in this project.`;

export const onboarding = `# spock: statically typed, natively compiled model checking and proofs

spock is a modern, statically typed, natively compiled model checking and proof language
combining Rust-like syntax with TLA+'s logic of actions. One \`.spock\` spec drives four
verification modes:

1. \`spock check\` (and \`spock check --gpu\`) — exhaustive 100%-exact-state model checking
   compiled via Cranelift JIT on CPU and Apple Silicon Metal 3.2 / Linux NVIDIA CUDA/PTX on GPU
   (zero lossy 64-bit fingerprints; parallel BFS; temporal liveness & weak/strong fairness;
   symmetry reduction; fail-closed fallback to CPU).
2. \`spock prove\` — automatic unbounded inductive invariant proofs over all N using a built-in
   pure-Rust EPR/CDCL/RUP prover + Z3/cvc5 SMT-LIB2 fallback, with well-definedness (wd-INV)
   guards, automatic CTI reachability triage (\`--triage-depth 6\`), and per-VC BLAKE3 caching.
3. \`spock check --symbolic --depth k\` — bounded symbolic model checking via SMT.
4. \`spock trace\` — runtime trace conformance linking real Rust (\`spock_trace\`) and TypeScript /
   Vitest / Cloudflare Workers (\`vitest-spock\`) executions back to the spec with action/field/
   stutter coverage gates.

## Install

For normal project onboarding, use the latest release. The workflow below uses released
features, and \`spock skill\` describes the binary that prints it. Compare the installed version with the latest one:

\`\`\`sh
spock --version   # prints e.g. "spock ${EXAMPLES_VERSION}", or fails if spock isn't installed
curl -fsSL https://api.github.com/repos/leostera/spock/releases/latest | grep '"tag_name"'
# or: npm view spock-cli version
\`\`\`

If both name the same version, skip to Learn the language. If spock is missing or older,
install or upgrade it. The prebuilt binary (macOS arm64/x64, Linux musl x64/arm64) is checked
against its release's SHA-256 and goes to \`~/.local/bin\`; running it again upgrades:

\`\`\`sh
curl -fsSL https://spock.leostera.dev/install.sh | sh
\`\`\`

If spock came from Cargo or npm, upgrade it the same way, so an old copy doesn't stay first on
the PATH (npm's package bundles all five platform binaries, with no postinstall):

\`\`\`sh
cargo install --locked --force spock-cli
# or: npm install -g spock-cli@latest
# or, without installing: npx spock-cli@latest check spec.spock
\`\`\`

Then run \`spock --version\` again and check it prints the latest version; if not, \`command -v
spock\` shows which copy runs.

For \`spock prove\` and \`--symbolic\` beyond the built-in EPR fragment, install Z3 (or cvc5):

\`\`\`sh
brew install z3    # macOS
# or: apt-get install z3
\`\`\`

## Learn the language

spock ships its full, authoritative language and workflow reference inside the binary:

\`\`\`sh
spock skill
\`\`\`

Read the output of \`spock skill\` before writing your first \`.spock\` file. It covers types,
structs, tagged sums, sets/maps/sequences, actions, invariants, liveness/fairness, inductive
proofs, GPU checking, and trace validation in full.

## Examples from Spock ${EXAMPLES_VERSION}

The [examples catalogue](${EXAMPLES_CATALOGUE}) points to the v${EXAMPLES_VERSION} tag.
Read these examples online or check them with the installed CLI. The
[browser playground](${ORIGIN}/try) has its own build and example list. For project specs, use
only syntax described by the installed binary's \`spock skill\`, unless the project explicitly
targets a preview checkout.

${FEATURE_EXAMPLES.map(({ topic, question, file, chapter, chapterTitle }) =>
  `- **${topic}:** ${question} [${file}](${exampleSource(file)}) · [${chapterTitle}](${ORIGIN}${chapter})`,
).join('\n')}

## Choose how far to go — ask the user

After installing spock and reading \`spock skill\`, ask this question and wait for the answer
before writing project specs or changing implementation code:

> Do you want just the setup, or a spec-driven bug hunt? For the bug hunt, I'll map the
> project's documented behavior and interactions, write and check specs, use them to find
> bugs in the real implementation, capture each bug in a regression test, fix it, and
> replay the same inputs against the spec again — including inductive proofs where they
> apply. We can start with one subsystem you choose.

If the user wants **setup only**, stop after confirming installation and explaining the
commands. Do not silently start an autonomous bug hunt. If the user opts in, agree on the
subsystem, documented contracts, permitted local test environment, and time/resource budget.
The opt-in does not authorize production access, publishing, upstream issue filing,
destructive operations, or unbounded work. Ask separately when those are needed.

### The spec-driven bug-hunt loop

1. **Map the promised behavior.** Read the versioned docs, public APIs and existing tests.
   Cover preconditions, replies, boundaries, lifecycle and interactions sharing state —
   not just the happy path or a list of API names. Track what is unmodeled, modeled only,
   exercised, discrepant or blocked. One passing model or one found bug isn't completion.
2. **Challenge the design.** Make small specs with explicit bounds. Check invariants,
   possible versus inevitable outcomes, deadlines, history and probability as the question
   needs. A counterexample might reveal a spec error: establish the documented contract
   before calling it an implementation bug.
3. **Drive the real implementation.** Select and save concrete actions and arguments from
   the model, excluding predicted state. With released versions, a derived search model
   can negate a goal as an invariant: accept its counterexample only for that exact named
   violation, with no unchecked obligations or exceeded limits. Replay against the base
   conformance model, not the search invariant. Use only features the installed CLI supports.
4. **Turn a discrepancy into a test.** Observe replies and post-state immediately, including
   unchanged neighbors, from the real code — never from model predictions. Minimize the
   failing input, reproduce it on fresh state, and keep the nearest passing control. Confirm
   through the public API independently when feasible. Assert the real goal was reached:
   a matching finite prefix alone doesn't establish completion, liveness or fairness.
5. **Repair and replay.** Run the same saved failing input and passing control before and
   after the fix, checking both the application's result and its trace against the spec.
   A regression test must fail before the fix and pass after it. If the spec was wrong,
   correct it against the contract, preserve the disagreement, and don't count a code bug.
   Never weaken a correct property or change the input to make the failure disappear.
6. **Prove what can be proved.** Add abstract models and inductive invariants where the
   contract supports an unbounded safety proof. Run \`spock prove\`, resolve failed or
   unknown obligations, and recheck after each change. A bounded search isn't an unbounded
   proof; a proof of the model isn't a proof of the Rust/JavaScript implementation; a trace
   match covers only the observed run. Report timeouts, unsupported features and unchecked
   obligations as not checked, not passes.
7. **Repeat within the agreed scope.** Move to the next uncovered behavior or interaction.
   Finish with replayable tests, checked specs, fixes and explicit residual gaps, not a
   claim that all code is correct. Ask before extending the agreed budget or scope.

## Workflow in a project

1. Put specs in \`specs/<protocol>.spock\` with concrete models for \`spock check\` and abstract
   (open \`type\`/\`const\`) models for \`spock prove\`, with \`expect = ok;\` or
   \`expect = invariant(State::foo);\` expectations.
2. Run every spec and model in one command:

\`\`\`sh
spock test specs/
\`\`\`

   \`spock test\` runs concrete models through the compiled model checker and abstract models
   through \`spock prove\`, caching unchanged results automatically.

3. Check a single model on CPU, GPU (Metal on macOS / CUDA on Linux), or symbolically:

\`\`\`sh
spock check specs/protocol.spock --model small
spock check --gpu specs/protocol.spock --model large
spock prove specs/protocol.spock --model any_n --triage-depth 6
spock check specs/protocol.spock --model any_n --symbolic --depth 8
\`\`\`

4. Instrument the real implementation, then connect its logs to the test plugin.

   Map the state fields in the model to the code that owns them. Always extend the existing
   structured logs or spans there to include all safely observable state relevant to the model,
   including fields a step should leave unchanged. Record the initial state, then each modeled
   step in order for that run: its \`action\`, actual \`args\` (without \`self\`), and resulting
   \`state\`. Take the snapshot at the update so another operation cannot change what you report.

   For example, in the warehouse cancellation code, log the counts from the committed stock
   record. Logging just \`cancel\` cannot tell the plugin whether the reserved unit came back:

\`\`\`js
console.info({ action: "cancel", args: [], state: { free: stock.free, held: stock.held } });
\`\`\`

   Have the test drive the real system and capture those events. Never fill in missing values
   from the spec or the test’s expected state. Keep secrets and private payloads out of logs.
   If a field cannot be observed safely, omit it and say what the test therefore cannot check.
   Assert that the exercised step emitted the required fields: aggregate field coverage alone
   can pass because a field appeared on a different step.

5. Check the captured trace against the model:

- **Rust (\`cargo test\`):** add \`spock_trace = { version = "0.13", features = ["tracing"] }\`
  under \`[dev-dependencies]\` (zero production dependency). Hook existing \`tracing\` / \`log\`
  events, OTLP/JSON spans, or JSON logs and enforce coverage with
  \`Coverage::new().require_all_actions().require_all_fields()\`.
- **TypeScript / Vitest / Cloudflare Workers:** install \`vitest-spock\` and \`spock-cli\` as
  devDependencies. For structured console logs, use \`spock({ spec, model, captureConsole: true,
  requireAllActions: true, requireAllFields: true })\`. If only part of the model is observable,
  use \`requireFields\` to name the fields the test must see. Spans and Workers Tail logs can
  be mapped with \`createOtelSpanProcessor()\` or \`createSpockTailHandler({ session })\`.

## Keep verifying

Run \`spock test specs/\` whenever a protocol, state machine, or implementation changes. If a
trace diverges from the spec, fix the code or update and re-prove the spec first—never weaken
an invariant to hide a bug. When a modeled action or field changes, update its instrumentation
and trace test in the same change. Add this rule to the project's \`AGENTS.md\`.
`;
