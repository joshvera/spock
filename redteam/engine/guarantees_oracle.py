#!/usr/bin/env python3
"""Check RFD0027 prefix extensibility without automata, partitions or reachable-only witnesses.

Each formula bounds x to three values, boxes a step relation and demands a recurring
step. Run it with both a finite x type (truth tables) and Int (interval classes).
The bound is part of the formula, so it applies to off-graph continuations too.
Try every start and destination, with a spare field that either can or cannot
change. Check the shortest bad prefix as well as the verdict.

usage: python3 redteam/engine/guarantees_oracle.py [--spock BIN] [--vm] [--exact]
"""
import argparse
from collections import Counter, namedtuple
from itertools import product
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from common import add_common_args, out_dir, run

State = namedtuple("State", "x pad")


def formulas(mid):
    # Each predicate pairs Spock source with an independent test on concrete values.
    any_step = ("true", lambda s, t: True)
    same = ("s.x == t.x", lambda s, t: s.x == t.x)
    move = ("t.x != s.x", lambda s, t: s.x != t.x)
    lock = ("s.pad == t.pad", lambda s, t: s.pad == t.pad)
    flip = ("s.pad != t.pad", lambda s, t: s.pad != t.pad)
    forward = (f"s.x < {mid} && t.x >= {mid}", lambda s, t: s.x < mid <= t.x)
    turn = (f"s.x == {mid} || t.x == {mid}", lambda s, t: mid in (s.x, t.x))
    sink = (f"s.x != {mid}", lambda s, t: s.x != mid)
    lower = (f"t.x <= {mid}", lambda s, t: t.x <= mid)
    middle = (f"t.x == {mid}", lambda s, t: t.x == mid)

    def boxed(*guards):
        return [(f"always(fn(s: State, t: State) {{ {text} }})", test) for text, test in guards]

    yield "free", [], any_step
    yield "spare", boxed(same), any_step
    yield "frozen", boxed(same, lock), any_step
    yield "conflict", boxed(same), move
    yield "within", boxed(lock), move
    yield "different", boxed(move), flip
    yield "one_way", boxed(forward), any_step
    yield "cycle", boxed(turn, lock), forward
    yield "trap", boxed(sink), middle
    yield "escape", boxed(sink), move
    yield "cut", boxed(lower, lock), move
    yield "point", boxed(middle), any_step
    yield "signed", [("!eventually(fn(s: State, t: State) { s.x != t.x })", same[1])], flip


def live_states(domain, guards, goal):
    # A recurring goal exists iff some reachable goal edge can be traversed
    # and then followed back to its source. Stutters meet every box but can
    # never witness a goal (RFD0001). They affect neither reachability nor cycles here.
    edges = {(s, t) for s, t in product(domain, repeat=2)
             if s != t and all(test(s, t) for _, test in guards)}
    reach = edges | {(s, s) for s in domain}
    for via in domain:
        reach |= {(s, t) for s, t in product(domain, repeat=2)
                  if (s, via) in reach and (via, t) in reach}
    marked = {s for s, t in edges if goal[1](s, t) and (t, s) in reach}
    return edges, {s for s, t in reach if t in marked}


def suite(path, ty, mid, pad_max):
    domain = [State(x, p) for x in range(mid - 1, mid + 2) for p in range(pad_max + 1)]
    src = [f"struct State {{ x: {ty}, pad: 0..={pad_max} }}", "impl State {"]
    for i, s in enumerate(domain):
        value = f"Self {{ x: {s.x}, pad: {s.pad} }}"
        src.append(f"action init{i}() -> State {{ {value} }}")
        src.append(f"action to{i}(self) -> State {{ {value} }}")
    src.append("}")
    expected = {}
    for name, guards, goal in formulas(mid):
        edges, live = live_states(domain, guards, goal)
        parts = [f"always(fn(s: State) {{ {mid - 1} <= s.x && s.x <= {mid + 1} }})"]
        parts.extend(text for text, _ in guards)
        parts.append(f"always(eventually(fn(s: State, t: State) {{ {goal[0]} }}))")
        src.append(f"fn {name}() -> Temporal {{ {' && '.join(parts)} }}")
        src.append(f"fn rhs_{name}() -> Temporal {{ guarantees(fn(s: State) {{ true }}, {name}()) }}")
        src.append(f"fn lhs_{name}() -> Temporal {{ guarantees({name}(), fn(s: State) {{ false }}) }}")
        src.append(f"fn edge_{name}() -> Temporal {{ guarantees({name}(), "
                   "always(fn(s: State, t: State) { false })) }")

        def model(side, i, j, bad_prefix):
            prop = f"{side}_{name}"
            key = f"{prop}_{i}_{j}"
            src.append(f"model {key} {{ init=State::init{i}; next=State::to{j}; properties=[{prop}]; }}")
            expected[key] = [s._asdict() for s in bad_prefix]

        for i, s in enumerate(domain):
            # A satisfiable environment anywhere triggers the initial requirement,
            # even if the observed initial value cannot start the environment.
            model("lhs", i, i, [s] if live else [])
            # A non-stutter violates a frozen guarantee exactly when the environment
            # can extend the source, regardless of its ability to extend that edge.
            j = (i + 1) % len(domain)
            model("edge", i, j, [s, domain[j]] if s in live else [])
            for j, t in enumerate(domain):
                # The only observed prefixes, modulo stutters, are s and s,t.
                # Completing an observed step requires a continuation from its target.
                if s not in live:
                    bad = [s]
                elif s != t and ((s, t) not in edges or t not in live):
                    bad = [s, t]
                else:
                    bad = []
                model("rhs", i, j, bad)
    path.write_text("\n".join(src) + "\n")
    return expected


def check(args, path, expected, vm):
    cmd = [args.spock, "check", str(path), "--ignore-expect", "--json",
           "--no-config", "--no-cache", "--workers", "4"]
    if args.exact:
        cmd.append("--exact")
    env = os.environ.copy()
    env.pop("SPOCK_VM", None)
    if vm:
        env["SPOCK_VM"] = "1"
    code, output, err = run(cmd, 90, env=env)
    seen = set()
    for line in output.splitlines():
        report = json.loads(line)
        key = report["model"]
        if key not in expected or key in seen:
            raise ValueError(f"unexpected report {line}")
        seen.add(key)
        prefix = expected[key]
        kind = "property" if prefix else "ok"
        if (report["outcome"]["kind"] != kind or report["unchecked"]
                or (prefix and report["outcome"]["name"] != key.rsplit("_", 2)[0])
                or [step["state"] for step in report["trace"]] != prefix):
            raise ValueError(f"{key}: expected {kind} with prefix {prefix}, got {line}")
    if code != 13:  # All suites contain expected property violations.
        raise ValueError(f"unexpected exit {code}: {err[:500]}")
    if seen != expected.keys():
        raise ValueError(f"missing {len(expected) - len(seen)} reports")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    add_common_args(parser, "guarantees_oracle")
    parser.add_argument("--vm", action="store_true", help="also check the VM backend")
    parser.add_argument("--exact", action="store_true", help="disable automatic reductions")
    args = parser.parse_args()
    counts = Counter()
    with tempfile.TemporaryDirectory() as tmp:
        for ty, mid in [("-1..=1", 0), ("Int", 0), ("Int", 1 - 2**63), ("Int", 2**63 - 2)]:
            for pad in (0, 1):
                path = Path(tmp) / f"guards_{'int' if ty == 'Int' else 'finite'}_{mid}_{pad}.spock"
                expected = suite(path, ty, mid, pad)
                for vm in ([False, True] if args.vm else [False]):
                    try:
                        check(args, path, expected, vm)
                    except ValueError as err:
                        dest = shutil.copy(path, out_dir("guarantees_oracle", args.out))
                        sys.exit(f"{dest}, vm={vm}: {err}")
                    counts.update(map(len, expected.values()))
    print(f"GUARANTEES_ORACLE {sum(counts.values())} checks, {counts[0]} pass, "
          f"{counts[1]} initial violations, {counts[2]} two-state violations")


if __name__ == "__main__":
    main()
