#!/usr/bin/env python3
"""RFD0027 temporal quantifiers on every hidden Bool relation over one visible jump.

The visible bit starts false and can only become true. Without fairness there are
two visible behaviors up to stuttering: stay false, or jump and stay true. Either
weak or strong fairness leaves only the latter. The hidden bit may change during
a visible stutter, but cannot discharge fairness for the visible action.

usage: python3 redteam/engine/quantifier_oracle.py [--spock BIN] [--vm] [--exact]
"""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from common import add_common_args, out_dir, run

# a, b, c, d denote (visible, hidden) = 00, 01, 10, 11. Full stutters satisfy
# a boxed step unconditionally. The eight remaining edges are independent.
EDGES = ("ab", "ba", "ac", "ad", "bc", "bd", "cd", "dc")
HEADER = """struct State { done: Bool }
impl State {
    action init() -> State { Self { done: false } }
    action tick(self) -> State { Self { done: true } }
}
"""


def witnesses(edges):
    """Visible behaviors (indexed by final bit) with some satisfying lift."""
    # Starting at a, we can take the visible step directly, or change h first.
    # Any longer preparation revisits a or b and can be shortened.
    jump = "ac" in edges or "ad" in edges or (
        "ab" in edges and ("bc" in edges or "bd" in edges))
    safety = {False}
    recurrence = set()
    if jump:
        safety.add(True)
    # Once the visible state settles, infinitely many changes require both
    # directions on that plateau. Either entrance can then alternate forever.
    if {"ab", "ba"} <= edges:
        recurrence.add(False)
    if jump and {"cd", "dc"} <= edges:
        recurrence.add(True)
    return {"safe": safety, "recur": recurrence}


def clause(edge):
    s, t = edge
    bits = (s in "cd", s in "bd", t in "cd", t in "bd")
    fields = ("s.done", "h", "t.done", "after(h)")
    return "(" + " && ".join(x if b else "!" + x for x, b in zip(fields, bits)) + ")"


def suite(path, masks):
    src = [HEADER]
    expected = {}
    for mask in masks:
        edges = {e for i, e in enumerate(EDGES) if mask & (1 << i)}
        relation = " || ".join(clause(e) for e in sorted(edges)) or "false"
        box = f"always(fn(s: State, t: State) {{ {relation} }})"
        # Every joint edge fits on a fair path. Hidden-only edges can occur
        # before the visible jump as well as after it, even with fairness.
        prop = f"every_{mask}"
        src.append(f"fn {prop}() -> Temporal {{ forall_var h: Bool {{ {box} }} }}")
        src.append(f"model {prop}_wf {{ init=State::init; next=State::tick; "
                   f"fairness=[weakly_fair(State::tick)]; properties=[{prop}]; }}")
        missing = {(s in "cd", t in "cd") for s, t in set(EDGES) - edges}
        expected[f"{prop}_wf"] = (prop, missing, True)

        base = f"fn(s: State) {{ !h }} && {box}"
        for kind, lifted in witnesses(edges).items():
            body = base
            if kind == "recur":
                body += " && always(eventually(fn(s: State, t: State) { h != after(h) }))"
            for quant, expression in [("exists", body), ("forall", f"!({body})")]:
                prop = f"{quant}_{kind}_{mask}"
                src.append(f"fn {prop}() -> Temporal {{ {quant}_var h: Bool {{ {expression} }} }}")
                for fair in ("none", "weakly", "strongly"):
                    key = f"{prop}_{fair}"
                    fairness = "" if fair == "none" else f"fairness=[{fair}_fair(State::tick)];"
                    src.append(f"model {key} {{ init=State::init; next=State::tick; "
                               f"{fairness} properties=[{prop}]; }}")
                    visible = {False, True} if fair == "none" else {True}
                    # Duality is pointwise. With two visible behaviors, both
                    # model checks can fail, each on a different behavior.
                    bad = visible - lifted if quant == "exists" else visible & lifted
                    if kind == "safe" and quant == "exists":
                        # Staying false always has a safety lift. Only the jump can fail.
                        expected[key] = (prop, {(False, True)} if bad else set(), True)
                    else:
                        expected[key] = (prop, bad, False)
    path.write_text("\n".join(src) + "\n")
    return expected


def matches(report, prop, bad, prefix):
    outcome = report["outcome"]
    if report["unchecked"]:
        return False
    if not bad:
        return outcome["kind"] == "ok" and not report["trace"]
    if outcome["kind"] != "property" or outcome["name"] != prop:
        return False
    trace = [step["state"]["done"] for step in report["trace"]]
    if not trace or trace[0] or trace != sorted(trace):
        return False
    back = report.get("back_to")
    if prefix:
        return back is None and tuple(trace[-2:]) in bad
    return (trace[-1] in bad and isinstance(back, int)
            and 0 <= back < len(trace) and trace[back] == trace[-1])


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
        if not matches(report, *expected[key]):
            raise ValueError(f"{key}: expected {expected[key]}, got {line}")
    if code != 13:  # Every batch has expected violations.
        raise ValueError(f"unexpected exit {code}: {err[:500]}")
    if seen != expected.keys():
        raise ValueError(f"missing {len(expected) - len(seen)} reports")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    add_common_args(parser, "quantifier_oracle")
    parser.add_argument("--vm", action="store_true", help="also check the VM backend")
    parser.add_argument("--exact", action="store_true", help="disable automatic reductions")
    args = parser.parse_args()
    counts = Counter()
    with tempfile.TemporaryDirectory() as tmp:
        for start in range(0, 1 << len(EDGES), 16):
            path = Path(tmp) / f"relations_{start}.spock"
            expected = suite(path, range(start, start + 16))
            for vm in ([False, True] if args.vm else [False]):
                try:
                    check(args, path, expected, vm)
                except ValueError as err:
                    dest = shutil.copy(path, out_dir("quantifier_oracle", args.out))
                    sys.exit(f"{dest}, vm={vm}: {err}")
                counts.update(bool(bad) for _, bad, _ in expected.values())
    print(f"QUANTIFIER_ORACLE {sum(counts.values())} checks, {counts[False]} pass, "
          f"{counts[True]} violations")


if __name__ == "__main__":
    main()
