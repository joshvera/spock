#!/usr/bin/env python3
"""Exhaust RFD0006 fairness on three states for selected prefix-independent formulas.

Every infinite run has a reachable set of recurrent states. Its recurrent changing
edges connect every pair of those states in both directions: after the last transient
edge, any two recurrent visits are linked by recurrent edges. Conversely one can walk
all edges of any such set, return to the start and repeat. A singleton can stutter
forever. Thus enumerating these sets is complete here, even for loops that must
revisit a vertex. No bound on the lasso length, SCC search or tableau is involved.

Exercises the gap between TypedTLA/{Temporal,FairCycle}.lean and the CLI: action
lowering (including changes:), acceptance, strong fairness pruning and witness
extraction. Checks model assumptions, fairness as a formula, and reported lassos.
Unlike live_oracle.py, actions can have successors that Next does not admit.

usage: python3 redteam/engine/fairness_oracle.py [--spock BIN] [--vm] [--exact]
"""
import argparse
import itertools
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from common import add_common_args, out_dir, run

STATES = range(3)
EDGES = tuple(itertools.permutations(STATES, 2))

# "serve" also returns 2 at 2 (only a stutter). Its 0 -> 1 step is invisible
# to the projected view. Both enabledness and taken must use that same view.
SERVE = {(0, 1), (1, 2)}
VIEW = {(1, 2)}
SWAP = {(0, 2), (2, 0)}
ASSUMPTIONS = (
    (), ("wf",), ("sf",), ("view_wf",), ("view_sf",),
    ("wf", "swap_sf"), ("sf", "swap_sf"),
    ("view_wf", "progress"), ("view_sf", "progress"),
)
PROPERTIES = {
    "recur": "always(eventually(fn(s: State) { s.x == 2 }))",
    "settle": "eventually(always(fn(s: State) { s.x != 1 }))",
    "enter": "always(eventually(fn(s: State, t: State) { t.x == 1 }))",
    "rest": "eventually(always(fn(s: State, t: State) { false }))",
    "conditional": "view_wf() ==> view_sf()",
    "respond": "sf() ==> recur()",
}

SOURCE = """const NEXT: Set<Int>;
struct State { x: Int }
impl State {
    action init() -> State { Self { x: 0 } }
    action go(self, t: Int) -> State { Self { x: t } }
    action next(self) -> State {
        any t in 0..=2 { require 3 * self.x + t in NEXT; self.go(t) }
    }
    action serve(self) -> State {
        if self.x == 0 { self.go(1) } else { self.go(2) }
    }
    action swap(self) -> State { self.go(2 - self.x) }
}
fn wf() -> Fairness { weakly_fair(State::serve) }
fn sf() -> Fairness { strongly_fair(State::serve) }
fn view_wf() -> Fairness { weakly_fair(State::serve, changes: fn(s: State) { s.x == 2 }) }
fn view_sf() -> Fairness { strongly_fair(State::serve, changes: fn(s: State) { s.x == 2 }) }
fn swap_sf() -> Fairness { strongly_fair(State::swap) }
fn progress() -> Fairness { weakly_fair(State::next) }
"""


def reaches(edges, s, t):
    # A simple path in a three-state graph has at most two edges.
    return s == t or (s, t) in edges or any(
        (s, u) in edges and (u, t) in edges for u in STATES)


def loops(graph):
    for s in STATES:
        if reaches(graph, 0, s):
            yield {s}, set()
    for n in range(1, len(graph) + 1):
        for edges in itertools.combinations(sorted(graph), n):
            states = {s for pair in edges for s in pair}
            if reaches(graph, 0, min(states)) and all(
                    reaches(edges, s, t) for s, t in itertools.permutations(states, 2)):
                yield states, set(edges)


def violates(graph, assumptions, prop, states, edges):
    """Evaluate a loop from its recurrent states and changing edges."""
    def fair(action, strong):
        # Enabled is existential over the action, even outside Next.
        enabled = {s for s, _ in action}
        required = bool(states & enabled) if strong else states <= enabled
        return not required or bool(action & edges)

    clauses = {
        "wf": fair(SERVE, False), "sf": fair(SERVE, True),
        "view_wf": fair(VIEW, False), "view_sf": fair(VIEW, True),
        "swap_sf": fair(SWAP, True), "progress": fair(graph, False),
    }
    if not all(clauses[name] for name in assumptions):
        return False
    return {
        "recur": 2 not in states,
        "settle": 1 in states,
        "enter": not any(t == 1 for _, t in edges),
        "rest": bool(edges),
        "conditional": clauses["view_wf"] and not clauses["view_sf"],
        "respond": clauses["sf"] and 2 not in states,
    }[prop]


def replay(graph, assumptions, prop, report):
    path = [item["state"]["x"] for item in report["trace"]]
    back = report.get("back_to")
    if not path or path[0] != 0 or type(back) is not int or not 0 <= back < len(path):
        return "invalid lasso root or back index"
    walk = list(zip(path, path[1:] + [path[back]]))
    if any(s != t and (s, t) not in graph for s, t in walk):
        return "lasso uses an edge outside Next"
    labels = report["trace"][1:] + [report.get("back_step", {})]
    for (s, t), label in zip(walk, labels):
        if s != t and (label.get("action") != "State::go" or label.get("args") != [t]):
            return "wrong action or arguments in lasso"
    edges = {(s, t) for s, t in walk[back:] if s != t}
    if not violates(graph, assumptions, prop, set(path[back:]), edges):
        return "lasso is unfair or satisfies the property"


def model(graph, assumptions, prop):
    # Give state 1 an explicit stutter. All three states may stutter implicitly.
    moves = ", ".join(str(3 * s + t) for s, t in sorted(graph | {(1, 1)}))
    name = "_".join(("check", *assumptions, prop))
    return name, f"""model {name} {{
    const NEXT = {{{moves}}};
    init = State::init; next = State::next; deadlock = false;
    fairness = [{', '.join(assumptions)}]; properties = [{prop}];
}}
"""


def check_graph(args, directory, mask, vm):
    graph = {edge for i, edge in enumerate(EDGES) if mask & (1 << i)}
    candidates = list(loops(graph))
    prelude = SOURCE + "".join(
        f"fn {name}() -> Temporal {{ {body} }}\n" for name, body in PROPERTIES.items())
    cases = {}
    for assumptions, prop in itertools.product(ASSUMPTIONS, PROPERTIES):
        name, source = model(graph, assumptions, prop)
        cases[name] = (assumptions, prop, source)
    path = directory / f"graph_{mask}.spock"
    path.write_text(prelude + "".join(src for _, _, src in cases.values()))
    env = os.environ.copy()
    env.setdefault("SPOCK_CACHE_DIR", str(directory / "cache"))
    env.pop("SPOCK_VM", None)
    if vm:
        env["SPOCK_VM"] = "1"
    cmd = [args.spock, "check", str(path), "--ignore-expect", "--json", "--no-cache",
           "--no-config", "--workers", "4"]
    if args.exact:
        cmd.append("--exact")
    code, stdout, stderr = run(cmd, timeout=60, env=env)
    # Each graph admits a stutter at 0 without fairness, which violates recur.
    if code != 13:
        repro = shutil.copy(path, out_dir("fairness_oracle", args.out))
        sys.exit(f"{repro} vm={vm}: exit {code} {stderr} {stdout[:500]}")
    violations = 0
    for line in stdout.splitlines():
        report = json.loads(line)
        name = report["model"]
        assumptions, prop, source = cases.pop(name)
        expected = any(violates(graph, assumptions, prop, *loop) for loop in candidates)
        outcome = report.get("outcome", {})
        want = {"kind": "property", "name": prop} if expected else {"kind": "ok"}
        problem = None
        if outcome != want or report.get("unchecked"):
            problem = f"expected {want} with all properties checked"
        elif expected:
            violations += 1
            problem = replay(graph, assumptions, prop, report)
        if problem:
            repro = Path(out_dir("fairness_oracle", args.out)) / f"graph_{mask}_{name}.spock"
            repro.write_text(prelude + source)
            sys.exit(f"{repro} vm={vm}: {problem}\n{line}")
    if cases:
        repro = shutil.copy(path, out_dir("fairness_oracle", args.out))
        sys.exit(f"{repro} vm={vm}: missing reports for {list(cases)}")
    return violations


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    add_common_args(parser, "fairness_oracle")
    parser.add_argument("--vm", action="store_true", help="also check the VM")
    parser.add_argument("--exact", action="store_true", help="disable automatic reductions")
    args = parser.parse_args()
    graphs = range(1 << len(EDGES))
    count = len(graphs) * len(ASSUMPTIONS) * len(PROPERTIES)
    with tempfile.TemporaryDirectory() as tmp:
        for vm in ([False, True] if args.vm else [False]):
            violations = sum(check_graph(args, Path(tmp), mask, vm) for mask in graphs)
            print(f"{'VM' if vm else 'native'}: {len(graphs)} graphs, {count} verdicts, "
                  f"{violations} violating lassos replayed", flush=True)


if __name__ == "__main__":
    main()
