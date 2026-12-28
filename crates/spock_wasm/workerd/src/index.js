// spock's wasm module (crates/spock_wasm, RFD0011) in a Worker, and in a Durable Object that
// checks each of its own steps against a spec before it keeps it. A Worker can't make code at
// run time, so the module is imported, and compiled as the Worker is deployed.
import { DurableObject } from "cloudflare:workers";
import { TraceSession, check, initSync, trace } from "../../pkg/spock.js";
import wasm from "../../pkg/spock_wasm_bg.wasm";
import ACCOUNT from "./account.spock";

initSync({ module: wasm });

export default {
  /**
   * `POST /check {source, options}` and `POST /trace {source, trace, options}` give the
   * module's report, or what it threw. `POST /account/NAME/ACTION {amount}` takes a step of
   * the account NAME, and `GET /account/NAME` gives its balance and its trace.
   */
  async fetch(request, env) {
    const { pathname } = new URL(request.url);
    const [, what, name, action] = pathname.split("/");
    if (what === "account") {
      if (request.method === "GET") return Response.json(await env.ACCOUNT.getByName(name).read());
      if (!Object.hasOwn(ACTIONS, action)) return new Response("no such action", { status: 404 });
      return withJsonObject(request, async ({ amount }) => {
        const account = env.ACCOUNT.getByName(name);
        return Response.json(await account.take(action, amount));
      });
    }
    if (what === "check") {
      return withJsonObject(request, ({ source, options }) => answer(() => check(source, options)));
    }
    if (what === "trace") {
      return withJsonObject(request, (body) => answer(() => trace(body.source, body.trace, body.options)));
    }
    return new Response("no such route", { status: 404 });
  },
};

/** Read the HTTP envelope without catching exceptions from the route itself. */
async function withJsonObject(request, run) {
  let body;
  try {
    body = await request.json();
  } catch (error) {
    if (!(error instanceof SyntaxError)) throw error;
    return Response.json({ error: "Expected a valid JSON request body" }, { status: 400 });
  }
  if (body === null || typeof body !== "object" || Array.isArray(body)) {
    return Response.json({ error: "Expected a JSON object as the request body" }, { status: 400 });
  }
  return run(body);
}

/** The report `run` gives, or the name and message of what it threw. */
function answer(run) {
  try {
    return Response.json({ report: run() });
  } catch (error) {
    return Response.json({ thrown: { name: error.name, message: error.message } });
  }
}

/** What each of the account's actions does to its balance. */
const ACTIONS = {
  deposit: (balance, amount) => balance + amount,
  // A bug: more than the account holds empties it. The spec's `require` refuses that step.
  withdraw: (balance, amount) => Math.max(0, balance - amount),
};

/**
 * An account, kept by a Durable Object, that checks each step against account.spock before it
 * keeps it: its trace so far, and the step, as `spock trace` reads them, must match a behavior
 * of the spec. A step the spec doesn't take is refused, and the account stays as it was.
 */
export class Account extends DurableObject {
  #session = null;

  /** Opens or reopens the incremental TraceSession from persisted frontier storage (issue #28). */
  async #ensureSession(balance) {
    if (this.#session) return this.#session;
    const saved = await this.ctx.storage.get("frontier");
    if (saved) {
      this.#session = TraceSession.reopen(ACCOUNT, saved, { model: "account" });
    } else {
      const session = TraceSession.open(ACCOUNT, { model: "account" });
      const init = session.push({ state: { balance } });
      if (!init.ok) throw new Error(`account init failed: ${JSON.stringify(init.report)}`);
      this.#session = session;
    }
    return this.#session;
  }

  /** The account's balance, and its trace: the JSON lines of its states. */
  async read() {
    const balance = (await this.ctx.storage.get("balance")) ?? 0;
    const lines = (await this.ctx.storage.get("lines")) ?? [JSON.stringify({ state: { balance } })];
    return { balance, lines };
  }

  /** Takes the step `action(amount)`, if the spec does: `{ok, balance}`, or the report why not. */
  async take(action, amount) {
    const { balance, lines } = await this.read();
    const session = await this.#ensureSession(balance);
    const next = ACTIONS[action](balance, amount);
    const line = JSON.stringify({ action, args: [amount], state: { balance: next } });
    const pushed = session.push(line);
    if (!pushed.ok) return { ok: false, balance, report: pushed.report };
    const frontier = session.frontier();
    await this.ctx.storage.put({ balance: next, lines: [...lines, line], frontier });
    return { ok: true, balance: next };
  }
}
