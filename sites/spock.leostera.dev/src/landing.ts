/**
 * The spock.leostera.dev landing page, one centered column in the family of datafox.leostera.dev:
 * the mark, the name and what spock is, the agent button and the playground, then a walkthrough of verbatim output
 * on a real spec, measured numbers, the trace hooks, and the tables behind the numbers.
 */
import { esc } from './html.ts';
import { INSTALL_GUIDE_PATH, onboardPrompt } from './onboarding.ts';
import { EXAMPLES_CATALOGUE, EXAMPLES_VERSION, FEATURE_EXAMPLES, exampleSource } from './preview.ts';
import { compareCard, gpuTable, gpuVsCpuTable, proveTable } from './results.ts';
import { GPU_RUN, paintCode, paintTerminal, STEPS } from './sessions.ts';

const WALKTHROUGH_VERSION = '0.12.0';
const AGENTS = ['claude', 'codex', 'opencode', 'pi'];

/** Trace hooks, one per language. Add a language by adding an entry. */
const HOOKS = [
  {
    id: 'rust',
    name: 'Rust',
    file: 'tests/coordinator.rs',
    lib: 'spock_trace',
    summary: 'reads tracing, log and OpenTelemetry events in cargo test.',
    code: `// Cargo.toml
// [dev-dependencies]
// spock_trace = { version = "0.14", features = ["tracing"] }

// The coordinator logs each step with plain tracing events:
tracing::info!(target: "spock", action = "prepare", arg = rm.name());

// cargo test checks the run against the spec when the guard drops:
const TCOMMIT: spock_trace::Spec<'static> =
    spock_trace::Spec::new("specs/tcommit.spock", Some("three_rms"));

#[test]
fn coordinator_follows_spec() {
    let _guard = TCOMMIT.expect_tracing();
    Coordinator::new(["r1", "r2", "r3"]).run();
}`,
  },
  {
    id: 'ts',
    name: 'TypeScript',
    file: 'coordinator.test.ts',
    lib: 'vitest-spock',
    summary: 'records runs in Vitest, on Node and in Cloudflare Workers.',
    code: `// npm install -D vitest-spock
import { expect, test } from "vitest";
import { createTrace } from "vitest-spock";

test("coordinator follows the spec", async () => {
  const trace = createTrace({
    rm_state: { r1: "Working", r2: "Working", r3: "Working" },
  });

  // The coordinator records each step it takes:
  const tx = new Coordinator(["r1", "r2", "r3"], {
    onStep: (action, args) => trace.step(action, args),
  });
  await tx.run();

  await expect(trace).toConformTo("specs/tcommit.spock", { model: "three_rms" });
});`,
  },
];


interface Tab {
  id: string;
  name: string;
  summary: string;
}

/** A vertical tablist of numbered steps; `prefix` keeps the ids of two lists apart. */
function steps(prefix: string, label: string, items: Tab[], numbered: boolean): string {
  const buttons = items
    .map(
      (t, i) =>
        `<button type="button" role="tab" id="${prefix}-tab-${t.id}" aria-controls="${prefix}-${t.id}" aria-selected="${i === 0}" tabindex="${i === 0 ? 0 : -1}">${numbered ? `<span class="n">${i + 1}</span>` : ''}<span><b>${esc(t.name)}</b> ${esc(t.summary)}</span></button>`,
    )
    .join('\n        ');
  return `<div class="steps" role="tablist" aria-orientation="vertical" aria-label="${esc(label)}">
        ${buttons}
      </div>`;
}

function panel(prefix: string, id: string, look: 'terminal' | 'editor', title: string, html: string, first: boolean): string {
  return `<figure class="panel ${look}" role="tabpanel" id="${prefix}-${id}" aria-labelledby="${prefix}-tab-${id}"${first ? '' : ' hidden'}>
          <div class="chrome" aria-hidden="true"><i></i><i></i><i></i><span>${esc(title)}</span></div>
          <pre tabindex="0">${html}</pre>
        </figure>`;
}

function walkthrough(): string {
  const panels = STEPS.map((s, i) => panel('loop', s.id, 'terminal', 'specs/tcommit.spock', paintTerminal(s.text), i === 0)).join('\n        ');
  return `<div class="turn">
      ${steps('loop', 'Walkthrough steps', STEPS, true)}
      <div class="screen">
        ${panels}
      </div>
    </div>`;
}

function hooks(): string {
  const tabs = HOOKS.map((h) => ({ id: h.id, name: h.name, summary: `${h.lib} ${h.summary}` }));
  const panels = HOOKS.map((h, i) => panel('hook', h.id, 'editor', h.file, paintCode(h.code), i === 0)).join('\n        ');
  return `<div class="turn">
      ${steps('hook', 'Language', tabs, false)}
      <div class="screen">
        ${panels}
      </div>
    </div>`;
}

function featureExamples(): string {
  const examples = FEATURE_EXAMPLES.map(({ topic, question, file, chapter, chapterTitle }) => `
      <li>
        <p><strong>${esc(topic)}.</strong> ${esc(question)}</p>
        <p class="example-links"><a href="${exampleSource(file)}"><code>${esc(file)}</code></a>
          <span aria-hidden="true"> · </span><a href="${chapter}">Read ${esc(chapterTitle)}</a></p>
      </li>`).join('');
  return `
  <section class="results" aria-labelledby="examples">
    <h2 id="examples">Five questions to ask of a model</h2>
    <p>Read the examples online or run them with the Spock ${EXAMPLES_VERSION} CLI. The <a href="/try">browser playground</a> has its own build and example list.</p>
    <ul class="preview-examples">${examples}
    </ul>
    <p><a href="${EXAMPLES_CATALOGUE}">Browse the examples catalogue on GitHub</a></p>
  </section>`;
}

function onboardButton(): string {
  const marks = AGENTS.map((a) => `<img src="/logos/${a}.svg" width="22" height="22" alt="">`).join('');
  return `<div class="onboard-action">
      <button class="onboard" type="button" data-copy="${esc(onboardPrompt)}" data-toast="Prompt copied: paste it into your agent">
        <span>Onboard your agent</span><span class="marks" aria-hidden="true">${marks}</span>
      </button>
      <p class="copy-toast" role="status" hidden></p>
    </div>`;
}

export function landing(): string {
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="theme-color" content="#f6f9fa" media="(prefers-color-scheme: light)">
<meta name="theme-color" content="#0a171b" media="(prefers-color-scheme: dark)">
<meta name="description" content="Spock is a modern formal specification language for humans and agents. Its typed temporal logic improves on TLA+, and one spec is model checked, proved, and used to check your implementation.">
<meta property="og:title" content="spock: modern formal specification for humans &amp; agents">
<meta property="og:description" content="A typed temporal logic that improves on TLA+: exact-state model checking on CPU and GPU, proofs for any N, and trace checking for Rust and TypeScript code.">
<meta property="og:type" content="website">
<meta property="og:url" content="https://spock.leostera.dev/">
<link rel="icon" type="image/svg+xml" href="/spock.svg">
<link rel="preload" href="/fonts/bricolage.woff2" as="font" type="font/woff2" crossorigin>
<link rel="stylesheet" href="/site.css">
<script src="/site.js" defer></script>
<title>spock: modern formal specification for humans &amp; agents</title>
</head>
<body>
<a class="github-link" href="https://github.com/leostera/spock" aria-label="spock on GitHub" title="spock on GitHub"><img src="/github.svg" width="24" height="24" alt=""></a>
<div class="page">
<header class="hero">
  <img class="mark" src="/spock.svg" width="84" height="84" alt="">
  <h1 id="title">spock</h1>
  <p class="tagline">modern formal specification for humans &amp; agents</p>
  <div class="actions">
    ${onboardButton()}
    <span class="actions-or">or <a class="try-link" href="/try">try it in browser</a></span>
  </div>
</header>
<main>
  <section class="results" aria-labelledby="walkthrough">
    <h2 id="walkthrough">From a draft spec to a proof</h2>
    <p>TLA+’s two-phase commit, ported to spock with one guard missing. Every panel is a historical transcript from spock ${WALKTHROUGH_VERSION}, not a fresh 0.14.0 run. Version 0.14.0 also grades model expectations and adds summaries; <a href="https://github.com/leostera/spock/blob/main/docs/migration.md">see the migration guide</a> for raw exits and new syntax. New to formal specs? <a href="/book">The Little Checker</a> teaches spock from zero.</p>
    ${walkthrough()}
  </section>

  ${featureExamples()}

  <section class="results" aria-labelledby="speed">
    <h2 id="speed">Every state, exactly, fast</h2>
    <p>Models compile to native code with Cranelift, and states are stored whole rather than as hashes, so two states never collide. <code>--gpu</code> runs the same search on Apple Silicon through Metal or on NVIDIA GPUs through CUDA, and falls back to the CPU for anything it cannot take.</p>
    ${compareCard()}
    <p>Recorded corpus runs include 176/176 TLC comparisons and 179/179 comparisons against an earlier Spock baseline. These historical figures do not validate the 0.14.0 release or replace its release checks.</p>
  </section>

  <section class="results" aria-labelledby="traces">
    <h2 id="traces">Hold your code to the spec</h2>
    <p>Your tests record each step the implementation takes, and spock checks the run against the spec, with optional action and field coverage. The recording libraries are dev dependencies.</p>
    ${hooks()}
  </section>

  <section class="results" aria-labelledby="gpu">
    <h2 id="gpu">On the GPU</h2>
    <p>Starting the GPU costs 30–70 ms, so <code>--gpu</code> pays off once a check takes more than about 70 ms on the CPU. End to end, warm, on one M4 Pro, in alternating runs:</p>
    ${gpuVsCpuTable()}
    <p>Breadth-first search time, with the same run’s end-to-end time in parentheses. The RTX 2080 Ti is a separate Linux machine.</p>
    <pre class="run">${paintTerminal(GPU_RUN)}</pre>
    ${gpuTable()}
    <p class="note">warpspec stores 64-bit fingerprints, and spock stores exact states. spock’s M4 Pro times are the best of several runs on an idle machine, and warpspec’s come from separate runs on the same M4 Pro, so the two columns are not a head-to-head result. *TLC’s configuration also checks two temporal properties; the GPU runs check safety only.</p>
  </section>

  <section class="results" aria-labelledby="proofs">
    <h2 id="proofs">Proofs</h2>
    <p>A built-in EPR prover first, then Z3 or cvc5, with every obligation cached by content.</p>
    ${proveTable()}
  </section>
</main>

<footer>
  <p>made with &lt;3 by <a href="https://github.com/leostera">@leostera</a> at <a href="https://cloudflare.com">@cloudflare</a> · v${EXAMPLES_VERSION}</p>
  <p class="links"><a href="https://github.com/leostera/spock">GitHub</a> · <a href="https://crates.io/crates/spock-cli">crates.io</a> · <a href="https://www.npmjs.com/package/spock-cli">npm</a> · <a href="/book">The Little Checker</a> · <a href="/paper.pdf">Paper</a> · <a href="/typed-tla.pdf">Typed TLA</a> · <a href="${INSTALL_GUIDE_PATH}">install.md</a></p>
</footer>
</div>
</body>
</html>
`;
}
