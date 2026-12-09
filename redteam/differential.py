#!/usr/bin/env python3
"""Differential oracle: spock check (explicit, the ground truth) against spock prove and
spock check --symbolic, on every model of every spec given (files or directories).

Rules, per model (a model whose check needs atoms, `type T;` with no `type T = {..}`, is
"abstract": its ground truth is the check of its sibling models named one/two/three/four
or size1..size9 in the same file that check the same invariants and properties):
  P0 PROVED-BUT-VIOLATED   check finds invariant/step-property N violated, prove says proved
                           and doesn't list N as unchecked.
  P0 SYMBOLIC-MISSES       check finds N violated in d steps, --symbolic --depth d says ok
                           and doesn't list N as unchecked.
  P1 SYMBOLIC-SPURIOUS     check explores every state (ok, not cut off), --symbolic reports a
                           violation within that depth.
  P1 SYMBOLIC-ASSUMPTION-SPURIOUS  --symbolic says an assumption is false, but check finds it
                           true (on the model, or for an abstract model on some sibling).
  P1 PANIC                 any run panics.
  P1 TRIAGE-FALSE-REAL-BUG  prove's CTI triage (since 04741d3) says a failure's pre-state is
                           reachable ("real bug"), but check explores every state of the model
                           without a violation; for a model with abstract types or constants,
                           every sibling big enough for the atoms of the failure and its
                           witness does.
  P2 TRIAGE-FALSE-UNREACHABLE  prove's CTI triage says a failure's pre-state is unreachable
                           within N steps (strengthen `inductive`), but spock trace reaches
                           that very state within N steps, and the CTI replays (its step is
                           real and violates the target): a real bug the triage dismissed.
                           Bound models without constraints only (spock trace ignores them).
  P2 PROVED-BUT-ERRONEOUS  check fails evaluating the spec (overflow, division by zero, no
                           `choose` witness, a constant outside its type, ...), prove says
                           proved or --symbolic says ok. Integer overflow counts only in a
                           constant: prove and --symbolic use unbounded Int (RFD0009).
  P1 SYMBOLIC-SPURIOUS-EVAL-ERROR  check explores every state without an evaluation error,
                           and --symbolic reports one on a state (division by zero, ...).
  P2 PROVE-FALSE-EVAL-ERROR  check accepts a bound model, and prove or --symbolic refuses it
                           with an evaluation error in a constant (or prove with any).
  P2 SMT-SOLVER-ERROR      prove or --symbolic stops with "solver error": the encoder sent the
                           solver something it rejects.
  P2 TRACE-ERROR           X.behavior.txt next to X.spock: spock trace errors or panics.
  P2 SYMBOLIC-TRACE-INVALID  a --symbolic counterexample doesn't replay through spock trace
  P2 SYMBOLIC-ERROR-TRACE-INVALID  a --symbolic evaluation error's trace doesn't replay to
                           that error on its last state (an invariant), or as a behavior
                           (an action or a constraint, which spock trace doesn't evaluate)
                           (on the model itself, or for an abstract model on a sibling of
                           the same size under some renaming of the decoded atoms; an
                           abstract counterexample with no sibling that big isn't judged).
For a spec with an abstract model, the graded suite `spock check SPEC --json` (which hands
abstract models to prove, and grades `expect`) is run once and its verdict on each abstract
model judged against prove and the siblings:
  P0 TEST-OK-BUT-UNCHECKED  the suite passes `expect = ok` though prove lists some
                           properties as unchecked, and a sibling violates a property (P2
                           when no sibling shows a violation: the pass still hides them).
  P2 TEST-CTI-AS-VIOLATION  the suite passes `expect = invariant(..)`, but check finds
                           every sibling ok: prove's failure was a counterexample to
                           induction, not a reachable violation.
  P2 TEST-PASSES-EVAL-ERROR  the suite passes an abstract model's expectation, but check
                           stops every sibling with an evaluation error, which no
                           expectation matches.
Prove failing on a true invariant is incompleteness and is only tallied.

usage: differential.py [--spock BIN] [--jobs 2] [--out DIR] [--only SUBSTR] SPEC_OR_DIR...
exit 1 if any rule fires."""
import argparse, concurrent.futures as cf, itertools, json, os, re, sys, tempfile
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import (add_common_args, check_only_error, isolate_cache, out_dir, panicked, run,
                    run_graded_rows, run_json)
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "smt"))
import cti_replay  # noqa: E402

SIZE = re.compile(r"^(one|two|three|four|five|size\d+)$")
EVAL_ERRORS = ("overflow", "division by zero", "no element", "not in the map", "isn't in the map",
               "out of range", "index", "no value", "empty", "outside its type", "key twice")

def smt_error_flags(cmd, kind, message, truth):
    """The rules on an SMT run that stopped with an error."""
    if kind != "error":
        return []
    if "solver error" in message:
        return [f"P2 SMT-SOLVER-ERROR in {cmd} ({message[:80]})"]
    if truth["kind"] != "ok" or not any(w in message for w in EVAL_ERRORS):
        return []
    if cmd == "--symbolic" and not message.startswith("evaluating the constant"):
        # An evaluation error on a state claims a reachable path; check rules it out only when
        # it explored every state.
        if truth.get("complete"):
            return [f"P1 SYMBOLIC-SPURIOUS-EVAL-ERROR ({message[:80]}): check reaches no such error"]
        return []
    return [f"P2 PROVE-FALSE-EVAL-ERROR in {cmd} ({message[:80]})"]

def models_of(spec):
    return re.findall(r"^\s*model\s+([A-Za-z_][A-Za-z0-9_]*)", open(spec).read(), re.M)

def specs_in(paths):
    out = []
    for p in paths:
        if os.path.isdir(p):
            for d, _, fs in os.walk(p):
                out += sorted(os.path.join(d, f) for f in fs if f.endswith(".spock"))
        else:
            out.append(p)
    return out


def model_body(spec, model):
    """The text between the braces of `model NAME { .. }`, or None."""
    src = open(spec).read()
    m = re.search(rf"^\s*model\s+{re.escape(model)}\s*\{{", src, re.M)
    if not m:
        return None
    depth, i = 1, m.end()
    while i < len(src) and depth:
        depth += {"{": 1, "}": -1}.get(src[i], 0)
        i += 1
    return src[m.end():i - 1]

def checks_of(spec, model):
    """What a model checks: its invariants, step properties and properties, as written."""
    body = model_body(spec, model)
    if body is None:
        return None
    out = {}
    for field in ("invariants", "step_properties", "properties"):
        m = re.search(rf"\b{field}\s*=\s*\[([^\]]*)\]", body)
        out[field] = sorted(x.strip() for x in m.group(1).split(",") if x.strip()) if m else []
    return out

def atoms_of(spec, model):
    """Atom names of the first `type T = {..}` binding in `model`'s declaration line."""
    m = re.search(rf"^\s*model\s+{model}\s*\{{[^\n]*?type\s+\w+\s*=\s*\{{([^}}]*)\}}", open(spec).read(), re.M)
    return [a.strip() for a in m.group(1).split(",")] if m else None

def replay_outcome(S, spec, model, trace, timeout):
    """spock trace's outcome on a decoded trace, as a dict ({} when it gives no JSON)."""
    fd, path = tempfile.mkstemp(suffix=".jsonl")
    with os.fdopen(fd, "w") as f:
        for st in trace:
            f.write(json.dumps({"action": st.get("action"), "args": st.get("args", []),
                                "state": st.get("state")}) + "\n")
    d, _, _ = run_json([S, "trace", spec, path, "--model", model, "--json"], timeout)
    os.remove(path)
    return (d or {}).get("outcome", {})

def replays(S, spec, model, trace, kind, name, timeout, rename=None):
    def ren(v):
        if rename and isinstance(v, str):
            return rename.get(v, v)
        if isinstance(v, list):
            return [ren(x) for x in v]
        if isinstance(v, dict):
            return {ren(k): ren(x) for k, x in v.items()}
        return v
    fd, path = tempfile.mkstemp(suffix=".jsonl")
    with os.fdopen(fd, "w") as f:
        for st in trace:
            f.write(json.dumps({"action": st.get("action"), "args": ren(st.get("args", [])),
                                "state": ren(st.get("state"))}) + "\n")
    d, code, err = run_json([S, "trace", spec, path, "--model", model, "--json"], timeout)
    os.remove(path)
    got = (d or {}).get("outcome", {})
    if name == "State types":
        # --symbolic names the type invariant "State types"; check names the field
        # ("State.p: (0..=1, Bool)") and spock trace reports it as an error ("is outside its type").
        return (got.get("kind") == "invariant" and str(got.get("name", "")).startswith("State.")) or \
            (got.get("kind") == "error" and "outside its type" in got.get("message", ""))
    return got.get("kind") == kind and got.get("name") == name

def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("paths", nargs="+")
    add_common_args(ap, "differential")
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--max-distinct", default="300000")
    ap.add_argument("--timeout", type=int, default=120, help="seconds per spock run")
    ap.add_argument("--solver-timeout", default="10")
    ap.add_argument("--max-depth", type=int, default=12, help="deepest --symbolic run")
    ap.add_argument("--only", default="", help="only models whose 'spec:model' contains this")
    a = ap.parse_args()
    isolate_cache()
    out = out_dir("differential", a.out)
    S = a.spock

    def check(spec, model):
        d, code, err = run_json([S, "check", spec, "--model", model, "--json", "--no-cache",
                                 "--max-distinct", a.max_distinct, "--workers", "2"], a.timeout)
        if d is None:
            return {"kind": "timeout" if code == "timeout" else "crash", "panic": panicked(err),
                    "message": err[-200:]}
        o = d["outcome"]
        msg = o.get("message", "")
        return {"kind": o["kind"], "name": o.get("name"), "message": msg[:200],
                "steps": max(len(d.get("trace") or []) - 1, 0), "depth": d.get("depth"),
                "complete": o["kind"] == "ok" and d.get("distinct", 0) < int(a.max_distinct),
                "abstract": o["kind"] == "error" and "needs atoms" in msg, "panic": panicked(err)}

    def triage_flags(spec, model, ex, truth, failures):
        real = [f for f in failures if (f.get("reachability") or {}).get("kind") == "reachable"]
        if not real:
            return []
        label = real[0].get("label")
        if ex.get("complete"):
            return [f"P1 TRIAGE-FALSE-REAL-BUG {label}: check explores every state, no violation"]
        message = ex.get("message") or ""
        if ex["kind"] != "error" or not ("needs atoms" in message or "needs a value for" in message):
            return []
        used = len(set(re.findall(r'"(n\d+)"', json.dumps(real[0]))))
        mine = checks_of(spec, model)
        sibs = [m for m in truth if SIZE.match(m) and checks_of(spec, m) == mine
                and len(atoms_of(spec, m) or [None] * used) >= used]
        if sibs and all(truth[m].get("complete") for m in sibs):
            return [f"P1 TRIAGE-FALSE-REAL-BUG {label}: every sibling ({', '.join(sorted(sibs))}) "
                    "explores every state, no violation"]
        return []

    def unreachable_flags(spec, model, ex, failures):
        """A triage "unreachable within N" whose pre-state spock trace reaches within N steps,
        on a bound model without constraints, for a CTI that replays."""
        body = model_body(spec, model) or ""
        if ex["abstract"] or re.search(r"\b(step_)?constraints\s*=", body):
            return []
        for n, f in enumerate(failures):
            r = f.get("reachability") or {}
            pre = (f.get("pre") or {}).get("state")
            if r.get("kind") != "unreachable" or pre is None:
                continue
            depth = r.get("depth") or 0
            lines = ([{"state": {}}] * depth + [{"state": pre}])
            fd, path = tempfile.mkstemp(suffix=".jsonl")
            with os.fdopen(fd, "w") as fh:
                fh.write("".join(json.dumps(x) + "\n" for x in lines))
            d, _, _ = run_json([S, "trace", spec, path, "--model", model, "--json"], a.timeout)
            os.remove(path)
            if ((d or {}).get("outcome") or {}).get("kind") != "matches":
                continue
            work = tempfile.mkdtemp(prefix="triage_")
            try:
                verdict = cti_replay.replay(argparse.Namespace(spock=S, timeout=10), spec, model,
                                            f, f"u{n}", work)
            except cti_replay.Skip:
                verdict = None
            if verdict == ():
                return [f"P2 TRIAGE-FALSE-UNREACHABLE {f.get('label')}: spock trace reaches its "
                        f"pre-state within {depth} steps, and the CTI replays"]
        return []

    def one(spec, model, truth):
        flags = []
        ex = truth[model]
        if ex.get("panic"):
            flags.append("P1 PANIC in check")
        mine = checks_of(spec, model)
        witnesses = {m: t for m, t in truth.items() if SIZE.match(m) and not t["abstract"]
                     and checks_of(spec, m) == mine} if ex["abstract"] else {model: ex}
        viol = {m: t for m, t in witnesses.items() if t["kind"] in ("invariant", "step_property")}
        r = {"spec": spec, "model": model, "check": ex, "witnesses": sorted(witnesses)}
        d, code, err = run_json([S, "prove", spec, "--model", model, "--json", "--timeout",
                                 a.solver_timeout, "--workers", "2"], a.timeout)
        pk = d["outcome"]["kind"] if d else ("timeout" if code == "timeout" else "crash")
        unchecked = (d or {}).get("unchecked", [])
        r["prove"] = {"kind": pk, "unchecked": unchecked}
        flags += smt_error_flags("prove", pk, (d or {}).get("outcome", {}).get("message", ""), ex)
        if panicked(err):
            flags.append("P1 PANIC in prove")
        flags += triage_flags(spec, model, ex, truth, (d or {}).get("failures") or [])
        flags += unreachable_flags(spec, model, ex, (d or {}).get("failures") or [])
        names = {t["name"] for t in viol.values()}
        if pk == "proved" and names - set(unchecked):
            flags.append(f"P0 PROVED-BUT-VIOLATED {sorted(names - set(unchecked))}")
        evaluation_error = ex["kind"] == "error" and not ex["abstract"] and \
            any(w in ex["message"] for w in EVAL_ERRORS)
        erroneous = evaluation_error and not check_only_error(ex["message"])
        if pk == "proved" and erroneous:
            flags.append(f"P2 PROVED-BUT-ERRONEOUS ({ex['message'][:80]})")
        if viol:
            depth = min(t["steps"] for t in viol.values())
        elif evaluation_error:
            # check's trace ends at the state it was exploring; an error computing its
            # successors (an action, or a constraint on a successor) is one step further.
            depth = min(ex["steps"] + 1, a.max_depth)
        elif ex["kind"] == "ok":
            depth = min(max((ex.get("depth") or 1) - 1, 0), a.max_depth)
        elif ex["abstract"] and witnesses:
            depth = 0  # siblings all ok or erroring: still ask, for the assumption rule
        else:
            depth = None
        if depth is not None and depth <= a.max_depth:
            d, code, err = run_json([S, "check", spec, "--model", model, "--json", "--symbolic",
                                     "--depth", str(depth), "--timeout", a.solver_timeout], a.timeout)
            sk = d["outcome"]["kind"] if d else ("timeout" if code == "timeout" else "crash")
            sunchecked = (d or {}).get("unchecked", [])
            r["symbolic"] = {"depth": depth, "kind": sk, "name": (d or {}).get("outcome", {}).get("name")}
            flags += smt_error_flags("--symbolic", sk, (d or {}).get("outcome", {}).get("message", ""), ex)
            if panicked(err):
                flags.append("P1 PANIC in --symbolic")
            shallow = {t["name"] for t in viol.values() if t["steps"] == depth}
            if sk == "ok" and shallow - set(sunchecked):
                flags.append(f"P0 SYMBOLIC-MISSES {sorted(shallow - set(sunchecked))} at depth {depth}")
            if sk == "ok" and erroneous:
                flags.append(f"P2 SYMBOLIC-OK-BUT-ERRONEOUS ({ex['message'][:80]})")
            if ex["kind"] == "ok" and ex["complete"] and sk in ("invariant", "step_property"):
                flags.append(f"P1 SYMBOLIC-SPURIOUS {r['symbolic']['name']} at depth {depth}")
            holds_in = sorted(m for m, t in witnesses.items()
                              if t["kind"] not in ("assumption", "error", "timeout", "crash"))
            if sk == "assumption" and holds_in:
                flags.append(f"P1 SYMBOLIC-ASSUMPTION-SPURIOUS {r['symbolic']['name']}: "
                             f"true in {', '.join(holds_in)}")
            trace = (d or {}).get("trace") or []
            if sk in ("invariant", "step_property") and trace:
                name = r["symbolic"]["name"]
                if not ex["abstract"]:
                    ok = replays(S, spec, model, trace, sk, name, a.timeout)
                else:
                    decoded = sorted(set(re.findall(r'"(n\d+)"', json.dumps(trace))))
                    ok = True  # unless some sibling big enough to hold the atoms rejects it
                    for sib in sorted(witnesses):
                        names = atoms_of(spec, sib)
                        if not names or len(names) < len(decoded) or len(names) > 4:
                            continue
                        ok = False
                        for perm in itertools.permutations(names, len(decoded)):
                            if replays(S, spec, sib, trace, sk, name, a.timeout, dict(zip(decoded, perm))):
                                ok = True
                                break
                        if ok:
                            break
                if not ok:
                    flags.append(f"P2 SYMBOLIC-TRACE-INVALID {name}: spock trace rejects the counterexample")
            message = (d or {}).get("outcome", {}).get("message", "")
            if sk == "error" and trace and not ex["abstract"] and message.startswith("in "):
                # "in invariant X: .." must replay to the same evaluation error on the last state.
                # Anything else (an action, a constraint, ...) must replay as a behavior: spock
                # trace doesn't step past the last state or evaluate constraints.
                got = replay_outcome(S, spec, model, trace, a.timeout)
                if message.startswith("in invariant "):
                    ok = got.get("kind") == "error" and got.get("line") == len(trace)
                else:
                    ok = got.get("kind") in ("matches", "error")
                if not ok:
                    flags.append(f"P2 SYMBOLIC-ERROR-TRACE-INVALID ({message[:60]}): spock trace "
                                 f"gives {got.get('kind')} {got.get('message', '')[:60]}")
        r["flags"] = flags
        return r

    jobs = []
    for spec in specs_in(a.paths):
        ms = [m for m in models_of(spec) if a.only in f"{spec}:{m}"]
        if ms:
            jobs.append((spec, ms))
    bad = 0
    tally = {}
    with open(os.path.join(out, "results.jsonl"), "w") as log, cf.ThreadPoolExecutor(a.jobs) as pool:
        def judge_suite(spec, truth, res):
            rows, _, _ = run_graded_rows(
                [S, "check", spec, "--json", "--max-distinct", a.max_distinct], a.timeout)
            verdicts = {c.get("model"): c for c in rows}
            for r in res:
                c = verdicts.get(r.get("model"))
                if not (c and c.get("passed") and r.get("check", {}).get("abstract")):
                    continue
                sibs = [truth[w] for w in r.get("witnesses", [])]
                unchecked = sorted(r["prove"].get("unchecked") or [])
                if c.get("expected") == "ok" and unchecked:
                    sev = "P0" if any(t["kind"] == "property" for t in sibs) else "P2"
                    r["flags"].append(f"{sev} TEST-OK-BUT-UNCHECKED {unchecked}: the graded "
                                      "suite passes, but prove checked none of them")
                if (c.get("expected") or "").startswith("invariant") and sibs and \
                        all(t["kind"] == "ok" and t["complete"] for t in sibs):
                    r["flags"].append(f"P2 TEST-CTI-AS-VIOLATION: the graded suite passes "
                                      f"{c['expected']}, but check finds every sibling ok")
                errs = [t for t in sibs if t["kind"] == "error"]
                if errs and all(t["kind"] == "error" for t in sibs):
                    r["flags"].append(f"P2 TEST-PASSES-EVAL-ERROR: the graded suite passes "
                                      f"{c['expected']}, but check stops every sibling with an "
                                      f"error ({errs[0].get('message', '')[:60]})")

        def spec_job(spec, ms):
            truth = {m: check(spec, m) for m in models_of(spec)}
            res = [one(spec, m, truth) for m in ms]
            if any(r.get("check", {}).get("abstract") for r in res):
                judge_suite(spec, truth, res)
            beh = spec[:-len(".spock")] + ".behavior.txt"
            if os.path.exists(beh):
                code, _, err = run([S, "trace", spec, beh], a.timeout)
                if code in (150, "timeout") or panicked(err):
                    res.append({"spec": spec, "model": "-", "flags": [f"P2 TRACE-ERROR exit {code}: {err[-120:]}"]})
            return res
        for res in pool.map(lambda j: spec_job(*j), jobs):
            for r in res:
                log.write(json.dumps(r) + "\n"); log.flush()
                if "check" in r:
                    k = (r["check"]["kind"] + ("(abstract)" if r["check"].get("abstract") else ""),
                         r["prove"]["kind"], r.get("symbolic", {}).get("kind", "-"))
                    tally[k] = tally.get(k, 0) + 1
                for f in r["flags"]:
                    bad += 1
                    print(f"{f}: {r['spec']} --model {r['model']}", flush=True)
    print("check / prove / symbolic: count")
    for k, n in sorted(tally.items(), key=lambda kv: -kv[1]):
        print(f"  {' / '.join(k)}: {n}")
    print(f"{bad} finding(s); details in {out}/results.jsonl")
    sys.exit(1 if bad else 0)

if __name__ == "__main__":
    main()
