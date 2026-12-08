#!/usr/bin/env python3
"""Rewrite fuzzer: check each corpus model before and after a meaning-preserving rewrite,
and require the observables the rewrite preserves to be equal.

    redteam/engine/rewrite_fuzz.py FROM TO [--rules R1,R2,..] [--model FILE:MODEL]
        [--corpus DIR ..] [--jobs N] [--offset K] [--codegen [--tsc TSC]]

Seed s rewrites model s mod N of the corpus (sorted), with rules chosen by s; FROM..TO is a
half-open range of seeds. The rewrites are `redteam/rewrite.py`'s; what each keeps, and why
each is sound, is in `docs/design/rewrite-fuzz.md`. Models listed in
`redteam/engine/rewrite_slow.txt` run with `--max-distinct` (counts then compare only for
rewrites that keep successor order).

A difference is confirmed by running both sides again; each finding keeps OUT/seeds/<seed>/
(base/ and rewritten/ closures, rewrite.json, each side's JSON under run/, base2/, run2/)
and a line of OUT/log.jsonl. Classes: DIFF (an observable differs), REFUSED (the rewritten
spec doesn't load; under R7/R8, REFUSED-SCOPE: most likely the tool's scope analysis),
CRASH, TIMEOUT, FLAKY (the same spec gave two answers), BASE-* (the corpus model itself
fails), TOOL (a rewrite raised), CODEGEN (with --codegen, generated code doesn't compile).
Exits 1 if any finding."""
import argparse
import glob
import json
import os
import random
import re
import shutil
import sys
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))
from common import (add_common_args, isolate_cache, out_dir, panicked, repo_root, run,  # noqa: E402
                    run_json)
import rewrite as R  # noqa: E402

TIMEOUT = 120
CAP = 20000
REPLAY_INITS = 5000
ALL_RULES = list(R.RULES)
SLOW_FILE = os.path.join(HERE, "rewrite_slow.txt")
SCOPE_RULES = {"R7", "R8"}  # their refusals most likely mean a gap in the tool's scope analysis


def corpus(dirs):
    out = []
    for d in dirs:
        for f in sorted(glob.glob(os.path.join(d, "*.spock"))):
            for m in re.findall(r"^model\s+([A-Za-z_][A-Za-z0-9_]*)", R.read(f), re.M):
                out.append((f, m))
    return out


def slow_models():
    """{"file.spock:model": "cap" | "skip"} from rewrite_slow.txt."""
    out = {}
    if os.path.exists(SLOW_FILE):
        for line in open(SLOW_FILE):
            parts = line.split("#")[0].split()
            if parts:
                out[parts[0]] = parts[1] if len(parts) > 1 else "cap"
    return out


class Side:
    """Everything one spec gives for one model."""

    def __init__(self, spock, spec, model, work, capped, want):
        self.spock, self.spec, self.model, self.work = spock, spec, model, work
        self.capped, self.want = capped, want
        self.problem = None
        os.makedirs(work, exist_ok=True)
        cap = ["--max-distinct", str(CAP)] if capped else []
        base = ["check", spec, "--model", model, "--json", "--workers", "1", "--no-cache"] + cap
        self.check = self.json_run(base, "check")
        if self.check and self.check["outcome"]["kind"] == "error" and not self.check["generated"]:
            # A spec error, not an error while checking: nothing to compare.
            self.note("REFUSED", "check", self.check["outcome"].get("message", "")[:400])
        self.cover = None
        self.cases = os.path.join(work, "cases")
        if (self.check and self.check["outcome"]["kind"] == "ok" and not capped
                and want & {"actions", "guards", "cases", "replay", "weak"}):
            shutil.rmtree(self.cases, ignore_errors=True)
            self.cover = self.json_run(base + ["--cover", "guards", "--cases", self.cases], "cover")
        self.ir = self.text_run(["check", spec, "--model", model, "--ir", "--no-cache"],
                                "ir") if "ir" in want else None
        # `spock types`: equal output under layout; the same refusal (150 or not) for Rust
        # under a rename, since a target-language keyword must not make codegen refuse.
        self.types = self.text_run(["types", spec, "--model", model], "types",
                                   ok=(0, 150)) if "types" in want else None
        self.rust = self.text_run(["types", spec, "--model", model, "--lang", "rust"],
                                  "types --lang rust", ok=(0, 150)) if "codegen" in want else None

    def note(self, cls, what, detail=""):
        if self.problem is None:
            self.problem = (cls, what, detail)

    def bad_run(self, code, err, what, args):
        if code == "timeout":
            self.note("TIMEOUT", what, " ".join(args))
        elif panicked(err or "") or code not in (0, 10, 11, 12, 13, 20, 21, 150):
            self.note("CRASH", what, f"exit {code}: {(err or '').strip()[-300:]}")
        return code == "timeout"

    def json_run(self, args, what):
        d, code, err = run_json([self.spock] + args, TIMEOUT)
        if self.bad_run(code, err, what, args):
            return None
        if d is None:
            self.note("REFUSED", what, (err or "").strip()[-400:])
            return None
        d["exit"] = code
        with open(os.path.join(self.work, what + ".json"), "w") as h:
            json.dump(d, h)
        return d

    def text_run(self, args, what, ok=(0,)):
        code, out, err = run([self.spock] + args, TIMEOUT)
        if self.bad_run(code, err, what, args):
            return None
        if code not in ok:
            self.note("REFUSED", what, err.strip()[-400:])
        return out, code


# --- comparison --------------------------------------------------------------------------

def mapped(v, names):
    if isinstance(v, str):
        return R.map_text(v, names)
    if isinstance(v, list):
        return [mapped(x, names) for x in v]
    if isinstance(v, dict):
        return {mapped(k, names): mapped(x, names) for k, x in v.items()}
    return v


def verdict(d, names):
    o = d["outcome"]
    return {"kind": o["kind"], "name": R.map_text(o.get("name") or "", names),
            "cause": o.get("cause"), "trace": len(d.get("trace") or []), "exit": d.get("exit")}


COUNTS = ("distinct", "generated", "depth", "distinct_by_depth")


def diff_check(a, b, rw, capped):
    names, keeps = rw.names, rw.keeps
    out = []
    if "weak" in keeps:
        ka, kb = a["outcome"]["kind"], b["outcome"]["kind"]
        if (ka == "ok") != (kb == "ok"):
            out.append(f"outcome {ka} -> {kb}")
        elif ka == kb == "error" and a["outcome"].get("cause") != b["outcome"].get("cause"):
            out.append(f"error cause {a['outcome'].get('cause')} -> {b['outcome'].get('cause')}")
        elif "error" in (ka, kb) and ka != kb and a["outcome"].get("cause") != "limit":
            out.append(f"outcome {ka} -> {kb}")
        elif ka == "ok" and not capped:
            out += [f"{k} {a.get(k)} -> {b.get(k)}" for k in COUNTS if a.get(k) != b.get(k)]
        elif ka != "ok" and "error" not in (ka, kb):
            if len(a.get("trace") or []) != len(b.get("trace") or []):
                out.append(f"violation depth {len(a['trace'])} -> {len(b['trace'])}")
        return out
    va, vb = verdict(a, names), verdict(b, {})
    if va != vb:
        out.append(f"verdict {va} -> {vb}")
    if "counts" in keeps:
        out += [f"{k} {a.get(k)} -> {b.get(k)}" for k in COUNTS if a.get(k) != b.get(k)]
    return out


SUMMARY = ("complete", "truncated", "budget_exhausted", "unreachable",
           "unreachable_within_constraints", "hidden", "constrained")


def goals(cov, names, by_id):
    """Action goals by action; guard goals by id, or under a rename (ids digest the renamed
    text) by action, the condition's tokens and their occurrence in the action."""
    acts, guards, seen = {}, {}, {}
    for g in cov.get("actions", []):
        acts[R.map_text(g["action"], names)] = (g.get("status", "reached"), len(g.get("trace") or []))
    for g in cov.get("guards", []):
        act = R.map_text(g["action"], names)
        if by_id:
            key = (act, g.get("id"))
        else:
            # The condition's tokens without layout: R10 puts comments inside conditions.
            cond = R.map_text(" ".join(t.text for t in R.Code(g.get("condition") or "").sig), names)
            n = seen[(act, cond)] = seen.get((act, cond), 0) + 1
            key = (act, cond, n)
        guards[key] = (g.get("status"), g.get("form"), len(g.get("trace") or []))
    return acts, guards


def diff_cover(a, b, rw):
    """Goal statuses and witness lengths. Goals of `touched` actions are compared only
    when the rewrite says they keep (`grow`: base goals must stay, new ones may appear);
    a name `b` has that `a` lacks is allowed only in `touched` (R4's dead action)."""
    names, keeps, touched = rw.names, rw.keeps, rw.touched
    if a is None or b is None:
        return [] if a is None and b is None else ["cover ran on one side only"]
    ca, cb = a["coverage"], b["coverage"]
    out = []
    for k in SUMMARY:
        va, vb = mapped(ca.get(k), names), cb.get(k)
        if isinstance(va, list) and isinstance(vb, list):
            va = sorted(map(str, va))
            vb = sorted(x for x in map(str, vb) if x in va or x not in touched)
        if va != vb:
            out.append(f"coverage.{k} {va} -> {vb}")
    by_id = not names
    aa, ga = goals(ca, names, by_id)
    ab, gb = goals(cb, {}, by_id)
    ab = {k: v for k, v in ab.items() if k in aa or k not in touched}
    if "actions" in keeps and aa != ab:
        out.append(f"actions {sorted(set(aa.items()) ^ set(ab.items()))[:4]}")
    if "guards" in keeps:
        for k, v in ga.items():
            if k[0] in touched and "grow" not in keeps:
                continue
            if gb.get(k) != v:
                out.append(f"guard {k}: {v} -> {gb.get(k)}")
        for k, v in gb.items():
            if k not in ga and k[0] not in touched:
                out.append(f"new guard {k}: {v}")
    return out[:12]


def read_cases(d):
    out = {}
    if os.path.isdir(d):
        for f in sorted(os.listdir(d)):
            if f.endswith(".json") and f != "goals.json":
                out[f] = json.loads(R.read(os.path.join(d, f)))
    return out


def diff_cases(a, b, rw):
    """Case inputs, for rewrites that keep successor order: by goal id, or under a rename
    as the multiset of every case's mapped inputs."""
    if "cases" not in rw.keeps:
        return []
    ca, cb = read_cases(a.cases), read_cases(b.cases)
    keep = lambda c, names: R.map_text(c.get("action") or "", names) not in rw.touched  # noqa: E731
    if rw.names:
        xs = sorted(json.dumps(map_inputs(c.get("inputs") or [], rw.names), sort_keys=True)
                    for c in ca.values() if keep(c, rw.names))
        ys = sorted(json.dumps(c.get("inputs"), sort_keys=True) for c in cb.values() if keep(c, {}))
        return [] if xs == ys else [f"case inputs differ ({len(xs)} cases -> {len(ys)})"]
    out = []
    for f, c in ca.items():
        if not keep(c, {}):
            continue
        if f not in cb:
            out.append(f"case {f} gone")
        elif cb[f].get("inputs") != c.get("inputs"):
            out.append(f"case {f} inputs changed")
    return out[:6]


def map_inputs(inputs, names):
    """A case's inputs under a rename: the action and the arguments' values (`expect` is
    the case file's own word)."""
    return [dict(i, action=R.map_text(i["action"], names), args=mapped(i.get("args", []), names))
            for i in inputs]


def replay(spock, base, rw, spec, work):
    """Replays the base's cases on the rewritten spec (names mapped)."""
    cases = read_cases(base.cases)
    if not cases:
        return []
    d = os.path.join(work, "replay")
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    for f, c in cases.items():
        c = dict(c)
        c["model"] = rw.names.get(c.get("model"), c.get("model"))
        c["action"] = R.map_text(c.get("action") or "", rw.names) or c.get("action")
        c["inputs"] = map_inputs(c.get("inputs", []), rw.names)
        c["spec"] = spec
        json.dump(c, open(os.path.join(d, f), "w"))
    man = os.path.join(base.cases, "goals.json")
    if os.path.exists(man):
        m = json.loads(R.read(man))
        m["model"] = rw.names.get(m.get("model"), m.get("model"))
        m["spec"] = spec
        json.dump(m, open(os.path.join(d, "goals.json"), "w"))
    code, out, err = run([spock, "cases", "check", d, "--spec", spec, "--workers", "1"], TIMEOUT)
    if code != 0:
        return [f"cases check exit {code}: {(err or out).strip()[-300:]}"]
    return []


SPAN = re.compile(r"\b(lo|hi): \d+,")
FILES = re.compile(r"files: \[.*?\],", re.S)
QUOTED = re.compile(r'"((?:[^"\\]|\\.)*)"')


# What the front end writes into IR names besides the spec's names (lower.rs, make.rs,
# refine.rs): English, its own placeholders, and setting keys (`next (no states)`,
# `refines m via State::f: fairness`). None of it is renamed.
LABELS = [r"\(to a state\)", r"\(a change\)", r"\(initial states\)", r"\(no change\)",
          r"\((?:step|tuple|tup|elem|key|map|opt)\)", r", disabled\)", r", taken\)",
          r"\b[a-z_]+ \(no states\)", r": [a-z_]+(?: \d+)?$", r"^[a-z_]+ (?=\(\w+_fair )"]


def map_name(s, names):
    """Maps the words of a quoted IR string (`State::init`, `N - 1`, `Option<(P, P)>`),
    except the front end's English labels."""
    held = []

    def hold(m):
        held.append(m.group())
        return f"\x00{len(held) - 1}\x00"
    s = re.sub("|".join(LABELS), hold, s)
    s = R.map_text(s, names)
    return re.sub(r"\x00(\d+)\x00", lambda m: held[int(m.group(1))], s)


INTERNAL = set()  # set by main(): the front end's own local names (rewrite.internal_names)


def norm_ir(text, names, renamed=()):
    """IR text with paths and spans masked and names mapped. A string spelled like one of
    the front end's own locals (or, on the rewritten side, like a renamed one's image) is
    masked on both sides: the IR doesn't say whose it is."""
    text = FILES.sub("files: [..],", SPAN.sub(r"\1: _,", text))
    hidden = INTERNAL | set(renamed)

    def one(m):
        v = m.group(1)
        return '"<local>"' if v in hidden else '"' + map_name(v, names) + '"'
    return QUOTED.sub(one, text)


def diff_ir(a, b, rw):
    if "ir" not in rw.keeps or a.ir is None or b.ir is None:
        return []
    images = {rw.names[n] for n in INTERNAL if n in rw.names}
    x, y = norm_ir(a.ir[0], rw.names, images), norm_ir(b.ir[0], {}, images)
    if x == y:
        return []
    xl, yl = x.splitlines(), y.splitlines()
    for i, (p, q) in enumerate(zip(xl, yl)):
        if p != q:
            k = next((j for j, (u, v) in enumerate(zip(p, q)) if u != v), min(len(p), len(q)))
            return [f"IR differs at line {i + 1}: ..{p[max(0, k - 60):k + 60]!r} | "
                    f"..{q[max(0, k - 60):k + 60]!r}"]
    return [f"IR length {len(xl)} -> {len(yl)}"]


def diff_types(a, b, rw):
    out = []
    if "types" in rw.keeps and a.types and b.types and a.types != b.types:
        out.append("spock types output differs")
    if "codegen" in rw.keeps and a.rust and b.rust and a.rust[1] != b.rust[1]:
        out.append(f"spock types --lang rust exit {a.rust[1]} -> {b.rust[1]}: {b.rust[0][-200:]}")
    return out


def compare(spock, base, new, rw, spec, capped):
    out = []
    if base.check and new.check:
        out += diff_check(base.check, new.check, rw, capped)
    out += diff_ir(base, new, rw)
    out += diff_types(base, new, rw)
    if base.check and base.check["outcome"]["kind"] == "ok" and not capped:
        out += diff_cover(base.cover, new.cover, rw)
        out += diff_cases(base, new, rw)
        # `spock cases check` tries every initial state: bakery's 655,200 take minutes.
        if "replay" in rw.keeps and (base.check.get("distinct_by_depth") or [0])[0] <= REPLAY_INITS:
            out += replay(spock, base, rw, spec, new.work)
    return out


# --- driving -----------------------------------------------------------------------------

class Fuzzer:
    def __init__(self, a, models, ctx):
        self.a, self.models, self.ctx = a, models, ctx
        self.slow = slow_models()
        self.out = out_dir("rewrite_fuzz", a.out)
        self.bases = {}
        self.base_reported = set()
        self.log = open(os.path.join(self.out, "log.jsonl"), "a")
        self.findings = 0
        self.stats = {}

    def count(self, key):
        self.stats[key] = self.stats.get(key, 0) + 1

    def base(self, f, m, want):
        key = (f, m)
        if key not in self.bases or not want <= self.bases[key][1]:
            capped = self.slow.get(f"{os.path.basename(f)}:{m}") == "cap"
            work = os.path.join(self.out, "base", f"{os.path.basename(f)}-{m}")
            want = want | (self.bases[key][1] if key in self.bases else set())
            self.bases[key] = (Side(self.a.spock, os.path.abspath(f), m, work, capped, want), want)
        return self.bases[key][0]

    def record(self, seed, cls, f, m, rw, detail):
        self.findings += 1
        rec = {"seed": seed, "offset": self.a.offset, "class": cls, "spec": f, "model": m,
               "rule": rw.rule if rw else None, "note": rw.note if rw else None,
               "detail": detail}
        print(json.dumps(rec), flush=True)
        self.log.write(json.dumps(rec) + "\n")
        self.log.flush()

    def refused(self, rw):
        return "REFUSED-SCOPE" if set(rw.rule.split("+")) & SCOPE_RULES else "REFUSED"

    def one(self, seed):
        f, m = self.models[(seed + self.a.offset) % len(self.models)]
        if self.slow.get(f"{os.path.basename(f)}:{m}") == "skip":
            return
        rng = random.Random(seed * 1_000_003 + self.a.offset)
        k = 1 if rng.random() < 0.6 else rng.randint(2, 3)
        closure = R.Closure.load(f)
        try:
            rw = R.compose(closure, rng, dict(self.ctx, model=m), self.a.rules, k)
        except (R.LexError, ValueError, KeyError, IndexError, RecursionError) as e:
            # A rewriter bug is this seed's TOOL finding; the run goes on with the next seed.
            self.record(seed, "TOOL", f, m, None, f"{type(e).__name__}: {e}")
            return
        if rw is None:
            self.count("no-site")
            return
        for r in rw.rule.split("+"):
            self.count(r)
        want = set(rw.keeps)
        base = self.base(f, m, want)
        if base.problem:
            # The corpus model itself fails: a finding once, then skipped.
            if (f, m) not in self.base_reported:
                self.base_reported.add((f, m))
                self.record(seed, "BASE-" + base.problem[0], f, m, None, base.problem[1:])
            return
        work = os.path.join(self.out, "seeds", str(seed))
        shutil.rmtree(work, ignore_errors=True)
        spec = rw.closure.write(os.path.join(work, "rewritten"))
        nm = rw.names.get(m, m)
        new = Side(self.a.spock, spec, nm, os.path.join(work, "run"), base.capped, want)
        if self.a.codegen and "codegen" in rw.keeps:
            rw.closure.write(os.path.join(self.out, "codegen", f"s{seed}"))
        if new.problem:
            cls, what, detail = new.problem
            self.keep(f, closure, work, rw)
            self.record(seed, self.refused(rw) if cls == "REFUSED" else cls, f, m, rw, f"{what}: {detail}")
            return
        if (new.check and base.check and new.check["outcome"]["kind"] == "error"
                and base.check["outcome"]["kind"] != "error"):
            self.keep(f, closure, work, rw)
            self.record(seed, self.refused(rw), f, m, rw, new.check["outcome"].get("message", "")[:400])
            return
        diffs = compare(self.a.spock, base, new, rw, spec, base.capped)
        if not diffs:
            shutil.rmtree(work, ignore_errors=True)
            return
        # Confirm: both sides again, each must agree with itself.
        again = Side(self.a.spock, spec, nm, os.path.join(work, "run2"), base.capped, want)
        base2 = Side(self.a.spock, base.spec, m, os.path.join(work, "base2"), base.capped, want)
        same = R.Rewrite("id", closure, rw.keeps, "")
        self.keep(f, closure, work, rw)
        if compare(self.a.spock, base, base2, same, base.spec, base.capped) or \
                compare(self.a.spock, new, again, same, spec, base.capped):
            self.record(seed, "FLAKY", f, m, rw, diffs)
        else:
            self.record(seed, "DIFF", f, m, rw, diffs)

    def keep(self, f, closure, work, rw):
        """Writes the base closure next to the rewritten one, and the rewrite itself."""
        closure.write(os.path.join(work, "base"))
        with open(os.path.join(work, "rewrite.json"), "w") as h:
            json.dump({"rule": rw.rule, "note": rw.note, "names": rw.names,
                       "touched": sorted(rw.touched), "keeps": sorted(rw.keeps)}, h, indent=1)

    def compile_codegen(self):
        """Compiles `spock types` (Rust, and TypeScript with --tsc) of every renamed closure
        written under --codegen, with redteam/codegen/compile_corpus.py."""
        d = os.path.join(self.out, "codegen")
        if not os.path.isdir(d):
            return
        tool = os.path.join(os.path.dirname(HERE), "codegen", "compile_corpus.py")
        cmd = [sys.executable, tool, "--spock", self.a.spock, "--out", os.path.join(self.out, "codegen-build")]
        if self.a.tsc:
            cmd += ["--tsc", self.a.tsc]
        roots = sorted(os.path.join(d, x) for x in os.listdir(d))
        code, out, err = run(cmd + roots, 3600)
        if code != 0:
            self.findings += 1
            rec = {"class": "CODEGEN", "detail": (out + err)[-3000:]}
            print(json.dumps(rec), flush=True)
            self.log.write(json.dumps(rec) + "\n")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("start", type=int)
    ap.add_argument("stop", type=int)
    ap.add_argument("--rules", default=",".join(ALL_RULES))
    ap.add_argument("--corpus", nargs="*", default=None)
    ap.add_argument("--model", action="append", default=[], help="FILE:MODEL, repeatable")
    ap.add_argument("--jobs", type=int, default=os.cpu_count() or 2)
    ap.add_argument("--offset", type=int, default=0, help="shifts every seed's model and rules")
    ap.add_argument("--codegen", action="store_true",
                    help="compile `spock types` of every renamed spec at the end (needs cargo)")
    ap.add_argument("--tsc", help="with --codegen, also compile the TypeScript with this tsc")
    add_common_args(ap, "rewrite_fuzz")
    a = ap.parse_args()
    a.rules = [r.strip() for r in a.rules.split(",") if r.strip()]
    for r in a.rules:
        if r not in R.RULES:
            ap.error(f"unknown rule {r}; rules are {', '.join(R.RULES)}")
    isolate_cache()
    root = repo_root()
    if a.model:
        models = [tuple(x.rsplit(":", 1)) for x in a.model]
    else:
        dirs = a.corpus or [os.path.join(root, "specs"), os.path.join(root, "examples")]
        models = corpus(dirs)
    INTERNAL.update(R.internal_names(root))
    fz = Fuzzer(a, models, {"reserved": R.reserved(root), "keys": R.settings(root)})
    seeds = list(range(a.start, a.stop))
    # Seeds of one model run in one thread, so its base runs once.
    groups = {}
    for s in seeds:
        groups.setdefault((s + a.offset) % len(models), []).append(s)
    with ThreadPoolExecutor(a.jobs) as ex:
        list(ex.map(lambda ss: [fz.one(s) for s in ss], groups.values()))
    if a.codegen:
        fz.compile_codegen()
    print(json.dumps({"seeds": len(seeds), "findings": fz.findings, "applied": fz.stats}),
          flush=True)
    sys.exit(1 if fz.findings else 0)


if __name__ == "__main__":
    main()
