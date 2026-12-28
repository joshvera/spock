#!/usr/bin/env python3
"""The check cache never changes an answer (RFD0002): a run answered from the cache prints
the same stdout and exits with the same code as the same run with `--no-cache`.

Each seed picks a model of the corpus that checks in about a second, copies the corpus
into two worktrees that share one cache directory, and takes 8 steps. A step is one of:

- EDIT: a semantic edit of the spec or of a file it `use`s, in one worktree: an integer
  literal +1/-1, a comparison or boolean operator swapped, `true`/`false` flipped, a
  comment inserted (every later span moves), text appended at the end of the file (no span
  moves, so the program and the key stay the same), or one of
  `frontend/parser_mutate.py`'s token mutants (mostly specs that don't load).
- REVERT: a file back to an earlier version, so the next runs should hit.
- FLAGS: another `--workers` (1-4), `--max-distinct` (none, 1, 10, 100, 1000, 5000),
  `--json` or text, `SPOCK_PACK=0`, `SPOCK_VM=1`, `SPOCK_LIVE_KEPT_EDGES` (0 or 3), another
  model of the spec, `spock check --filter MODEL` instead of `--model MODEL`, or `--cover
  actions|guards` (which must not use the cache at all).
- WORKTREE: run from the other worktree, by the same relative path, so two copies whose
  files may differ share the cache.
- CORRUPT: truncate, flip a byte of, or replace with garbage a file of the cache.
- PARALLEL: two cached runs of different configurations at once on the same cache.
- RERUN: nothing changes.

After every step the run is made twice with the cache (the first may store, the second must
be able to hit) and once with `--no-cache`. Compared: the exit code and stdout, with the
times taken out (`seconds` and `cached` in JSON, "0.01 s" and the suite's ", cached" in
text). Findings:

  P0 CACHE-VERDICT    a cached run's exit code differs from `--no-cache`'s
  P1 CACHE-OUTPUT     same exit code, different stdout (counts, counterexample, coverage)
  P1 COVER-CACHED     `--cover` said it was answered from the cache
  P1 PANIC            any run panicked, or said the engine failed
  P3 CACHE-MISSED     the second of two identical cached runs of a model that loads, made
                      one after the other, wasn't answered from the cache (`spock check`,
                      with `--model` or `--filter`)

Each seed prints one JSON line to OUT/log.jsonl (spec, model, steps, runs, hits). A failing
seed keeps OUT/seed-<n>/: both worktrees as they were, the cache, and `steps.jsonl` with
each run's command, environment, cwd and output, so the mismatch replays. The corpus screen
(models whose plain check takes under `--screen-cap` seconds at 2 workers) is kept in
OUT/screen.json, keyed by the binary, and reused.

usage: cache_fuzz.py FROM TO [--jobs N] [--steps 8] [--corpus specs] [--spock BIN] [--out DIR]"""
import argparse, concurrent.futures as cf, json, os, random, re, shutil, sys, time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import add_common_args, out_dir, panicked, repo_root, run  # noqa: E402

TIMEOUT = 20
# Where a seed's model has grown past TIMEOUT (an edit of a constant), its runs stop here.
CAP = 50000
HIT = "answered from the cache"
MODEL = re.compile(r"^\s*model\s+(\w+)", re.M)
USE = re.compile(r"^\s*use\s+(\w+)", re.M)
# Mutable tokens outside `//` comments: integer literals and operators.
TOKEN = re.compile(r"==>|\.\.=|<=|>=|==|!=|&&|\|\||\btrue\b|\bfalse\b|\b\d+\b")
SWAP = {"<=": "<", ">=": ">", "==": "!=", "!=": "==", "&&": "||", "||": "&&",
        "true": "false", "false": "true"}
# frontend/parser_mutate.py's tokens.
JUNK = ["{", "}", "(", ")", "[", "]", ",", ";", "::", "..", "..=", "->", "=>", "==>", "|", "&",
        "+", "-", "*", "/", "%", "!", "_", "0", "9223372036854775807", "self", "Self", "any",
        "all", "choose", "let", "require", "match", "if", "else", "fn", "action", "State",
        "Int", "Set<Int>", "x", "None", "Some(", "true", "in", "for", "/*", "*/", "//", "\n"]
MAX_DISTINCT = [None, None, None, 1, 10, 100, 1000, 5000]


# ---------------------------------------------------------------------------------------
# The corpus screen

def binary_id(spock):
    st = os.stat(spock)
    return f"{os.path.abspath(spock)}:{st.st_size}:{int(st.st_mtime)}"


def screen(a, root):
    """Models of the corpus whose plain check finishes in under a.screen_cap seconds."""
    path = os.path.join(root, "screen.json")
    key = binary_id(a.spock) + ":" + os.path.abspath(a.corpus) + f":{a.screen_cap}"
    try:
        kept = json.load(open(path))
        if kept["key"] == key:
            return kept["models"]
    except (OSError, ValueError, KeyError):
        pass
    specs = sorted(f for f in os.listdir(a.corpus) if f.endswith(".spock"))

    def one(f):
        text = open(os.path.join(a.corpus, f)).read()
        out = []
        for m in MODEL.findall(text):
            t = time.time()
            code, _, err = run([a.spock, "check", os.path.join(a.corpus, f), "--model", m,
                                "--no-cache", "--workers", "2", "--json"], a.screen_cap + 1)
            if code != "timeout" and time.time() - t < a.screen_cap and not panicked(err):
                out.append([f, m])
        return out

    with cf.ThreadPoolExecutor(a.jobs) as pool:
        models = [m for ms in pool.map(one, specs) for m in ms]
    json.dump({"key": key, "models": models}, open(path, "w"))
    return models


# ---------------------------------------------------------------------------------------
# Edits

def code_tokens(text):
    """(start, end, token) of mutable tokens outside `//` comments."""
    out, pos = [], 0
    for line in text.splitlines(keepends=True):
        code = line.split("//", 1)[0]
        for m in TOKEN.finditer(code):
            if m.group(0) not in ("==>", "..="):
                out.append((pos + m.start(), pos + m.end(), m.group(0)))
        pos += len(line)
    return out


def edit(text, rng):
    """A mutated text and what changed."""
    kind = rng.choices(["token", "comment", "append", "junk"], [6, 2, 1, 1])[0]
    if kind == "token":
        toks = code_tokens(text)
        if toks:
            s, e, tok = rng.choice(toks)
            rep = SWAP.get(tok) or (str(int(tok) + 1) if tok == "0" or rng.random() < 0.5
                                    else str(int(tok) - 1))
            return text[:s] + rep + text[e:], f"{tok} -> {rep} at {line_of(text, s)}"
        kind = "comment"
    if kind == "comment":
        spaces = [m.start() for m in re.finditer(r"\s", text)]
        at = rng.choice(spaces) if spaces else 0
        return text[:at] + " /* cache_fuzz */ " + text[at:], f"comment at {line_of(text, at)}"
    if kind == "append":
        return text + rng.choice(["\n", "\n// cache_fuzz\n", "  \n\n"]), "appended at the end"
    toks = re.split(r"(\s+)", text)
    j = rng.randrange(len(toks))
    toks[j] = rng.choice(JUNK) if rng.random() < 0.5 else ""
    return "".join(toks), f"junk at token {j}"


def line_of(text, pos):
    return f"line {text.count(chr(10), 0, pos) + 1}"


def uses(corpus_dir, spec):
    """The files `spec` uses, transitively, as names in its directory."""
    seen, todo = set(), [spec]
    while todo:
        f = todo.pop()
        try:
            text = open(os.path.join(corpus_dir, f)).read()
        except OSError:
            continue
        for u in USE.findall(text):
            name = u + ".spock"
            if name not in seen and name != spec:
                seen.add(name)
                todo.append(name)
    return sorted(seen)


# ---------------------------------------------------------------------------------------
# Runs

def normalize(stdout, as_json, unordered=False):
    """stdout without what differs between equal runs: times, and whether it was cached.
    With `unordered`, its lines as a sorted multiset: `--filter` may select several models,
    and the suite prints each as it finishes (RFD0021), so the order differs between equal
    runs. JSON is JSON lines, one report per model."""
    if as_json:
        try:
            lines = [json.dumps(strip(json.loads(l)), sort_keys=True)
                     for l in stdout.splitlines() if l.strip()]
            return "\n".join(sorted(lines) if unordered else lines)
        except ValueError:
            pass
    stdout = re.sub(r"\b\d+(\.\d+)? ?[mµn]?s\b", "T", stdout)
    stdout = stdout.replace(", cached)", ")")
    return "\n".join(sorted(stdout.split("\n"))) if unordered else stdout


def strip(value):
    if isinstance(value, dict):
        return {k: strip(v) for k, v in value.items() if k not in ("seconds", "cached")}
    if isinstance(value, list):
        return [strip(v) for v in value]
    return value


class Config:
    """How a run is made, apart from the cache."""

    def __init__(self, spec, model):
        self.spec, self.model = spec, model
        self.workers, self.max_distinct, self.json = 2, None, True
        self.env, self.mode = {}, "check"

    def copy(self):
        c = Config(self.spec, self.model)
        c.__dict__.update({k: (dict(v) if isinstance(v, dict) else v) for k, v in self.__dict__.items()})
        return c

    def argv(self, spock, cache, cache_dir):
        if self.mode == "filter":
            cmd = [spock, "check", self.spec, "--filter", self.model]
        else:
            cmd = [spock, "check", self.spec, "--model", self.model]
            if self.mode.startswith("cover:"):
                cmd += ["--cover", self.mode[6:]]
        cmd += ["--workers", str(self.workers)]
        if self.max_distinct is not None:
            cmd += ["--max-distinct", str(self.max_distinct)]
        if self.json:
            cmd.append("--json")
        cmd += ["--cache-dir", cache_dir] if cache else ["--no-cache"]
        return cmd

    def describe(self):
        return {k: v for k, v in self.__dict__.items()}


class Seed:
    def __init__(self, a, root, seed, models):
        self.a, self.seed = a, seed
        self.rng = random.Random(seed)
        self.dir = os.path.join(root, f"seed-{seed}")
        shutil.rmtree(self.dir, ignore_errors=True)
        self.trees = [os.path.join(self.dir, "w1"), os.path.join(self.dir, "w2")]
        for t in self.trees:
            shutil.copytree(a.corpus, t, ignore=shutil.ignore_patterns("*.md", "*.json*", "__pycache__"))
        self.cache = os.path.join(self.dir, "cache")
        # A third of the seeds take a spec that `use`s another file, so edits reach used files.
        with_uses = [m for m in models if uses(a.corpus, m[0])]
        pool = with_uses if with_uses and self.rng.random() < 0.35 else models
        spec, model = self.rng.choice(pool)
        self.files = [spec] + uses(a.corpus, spec)
        self.models = MODEL.findall(open(os.path.join(a.corpus, spec)).read()) or [model]
        self.config = Config(spec, model)
        self.cwd = 0
        self.history = {f: [open(os.path.join(a.corpus, f)).read()] for f in self.files}
        self.findings, self.steps = [], open(os.path.join(self.dir, "steps.jsonl"), "w")
        self.log = {"seed": seed, "spec": spec, "model": model, "uses": len(self.files) - 1,
                    "steps": 0, "runs": 0, "hits": 0, "misses": 0, "edits": 0, "loads": 0, "timeouts": 0}

    # --- runs ---------------------------------------------------------------------------

    def run(self, config, cache, step):
        cmd = config.argv(self.a.spock, cache, self.cache)
        env = dict(os.environ, **config.env)
        env.pop("SPOCK_CACHE_DIR", None)
        cwd = self.trees[self.cwd]
        code, out, err = run_in(cmd, TIMEOUT, env, cwd)
        self.log["runs"] += 1
        # `spock check` says so on stderr, and the suite marks the model's result.
        hit = HIT in err or '"cached": true' in out or ", cached)" in out
        # Abstract/unbounded models auto-proved by `spock_smt` use the per-VC proof cache
        # (`<cache_dir>/smt`), which caches only proved VCs and does not emit `spock_check`'s
        # whole-model `"answered from the cache"` / `"cached": true` marker. We still compare
        # exit codes and outputs against `--no-cache` (P0/P1), but skip P3 CACHE-MISSED.
        proved_only = (
            ('"obligations":' in out and '"distinct":' not in out)
            if config.json
            else (
                "distinct state" not in out
                and bool(re.search(r"(?:proved \d+/\d+ obligations|\(\d+/\d+ proved|0 obligations)", out))
            )
        )
        if cache and not config.mode.startswith("cover:") and not proved_only:
            self.log["hits" if hit else "misses"] += 1
        self.steps.write(json.dumps({"step": step, "cmd": cmd, "env": config.env, "cwd": cwd,
                                     "code": code, "stdout": out[-4000:], "stderr": err[-2000:]}) + "\n")
        if panicked(err) or "the engine failed" in err or "the engine failed" in out:
            self.finding("P1 PANIC", step, cmd, err.strip()[-300:])
        if config.mode.startswith("cover:") and hit:
            self.finding("P1 COVER-CACHED", step, cmd, err.strip()[-200:])
        return code, normalize(out, config.json, unordered=config.mode == "filter"), hit, proved_only

    def compare(self, step, config=None):
        # The three runs take one copy: in a PARALLEL step the other compare's timeout caps
        # self.config while this one runs, and a cap taken between them compared an uncapped
        # deadlock (exit 11) with a capped budget stop (20) as a P0 (seed 1172563).
        config = (config or self.config).copy()
        first = self.run(config, True, step)
        if first[0] == "timeout":
            # An edit made the model too big: cap it from here on, and skip this step.
            self.config.max_distinct = min(self.config.max_distinct or CAP, CAP)
            self.log["timeouts"] += 1
            return
        second = self.run(config, True, step)
        plain = self.run(config, False, step)
        loaded = plain[0] not in ("timeout", 150)
        self.log["loads"] += loaded
        # Every plain explicit check reports a hit on stderr, `--model` or `--filter` alike.
        tells = not config.mode.startswith("cover:") and not plain[3]
        if loaded and tells and not second[2] and step >= 0:
            self.finding("P3 CACHE-MISSED", step, config.describe(), "the second cached run explored again")
        for tag, got in (("first", first), ("second", second)):
            if "timeout" in (got[0], plain[0]):
                continue
            if got[0] != plain[0]:
                self.finding("P0 CACHE-VERDICT", step, config.describe(),
                             f"{tag} cached run exits {got[0]}, --no-cache {plain[0]} (hit: {got[2]})")
            elif got[1] != plain[1]:
                self.finding("P1 CACHE-OUTPUT", step, config.describe(),
                             f"{tag} cached run (hit: {got[2]}): {diff(got[1], plain[1])}")

    def finding(self, name, step, what, detail):
        self.findings.append((name, f"step {step}", json.dumps(what)[:400], detail))

    # --- steps --------------------------------------------------------------------------

    def step(self, i):
        kind = self.rng.choices(
            ["edit", "revert", "flags", "worktree", "corrupt", "parallel", "rerun"],
            [5, 2, 5, 1, 1, 1, 1])[0]
        what = getattr(self, "do_" + kind)()
        self.steps.write(json.dumps({"step": i, "kind": kind, "what": what,
                                     "config": self.config.describe(), "cwd": self.cwd}) + "\n")
        if kind != "parallel":
            self.compare(i)
        self.log["steps"] += 1

    def do_edit(self):
        f = self.files[0] if len(self.files) == 1 or self.rng.random() < 0.5 else self.rng.choice(self.files[1:])
        path = os.path.join(self.trees[self.cwd], f)
        text, what = edit(open(path).read(), self.rng)
        open(path, "w").write(text)
        self.history[f].append(text)
        self.log["edits"] += 1
        return f"w{self.cwd + 1}/{f}: {what}"

    def do_revert(self):
        f = self.rng.choice(self.files)
        version = self.rng.randrange(len(self.history[f]))
        open(os.path.join(self.trees[self.cwd], f), "w").write(self.history[f][version])
        return f"w{self.cwd + 1}/{f} back to version {version}"

    def do_flags(self):
        c, r = self.config, self.rng
        knob = r.choice(["workers", "max_distinct", "json", "pack", "vm", "kept", "model", "mode"])
        if knob == "workers":
            c.workers = r.randint(1, 4)
        elif knob == "max_distinct":
            c.max_distinct = r.choice(MAX_DISTINCT) if not self.log["timeouts"] else r.choice(MAX_DISTINCT[3:])
        elif knob == "json":
            c.json = not c.json
        elif knob == "pack":
            toggle(c.env, "SPOCK_PACK", "0")
        elif knob == "vm":
            toggle(c.env, "SPOCK_VM", "1")
        elif knob == "kept":
            c.env["SPOCK_LIVE_KEPT_EDGES"] = r.choice(["0", "3"])
        elif knob == "model":
            c.model = r.choice(self.models)
        else:
            c.mode = r.choice(["check", "check", "filter", "cover:writes", "cover:guards"])
        return knob

    def do_worktree(self):
        self.cwd = 1 - self.cwd
        return f"w{self.cwd + 1}"

    def do_corrupt(self):
        files = [os.path.join(d, f) for d, _, fs in os.walk(self.cache) for f in fs]
        if not files:
            return "no cache files yet"
        f = self.rng.choice(sorted(files))
        data = open(f, "rb").read()
        how = self.rng.choice(["truncate", "flip", "garbage"])
        if how == "truncate":
            data = data[: self.rng.randrange(len(data) + 1)]
        elif how == "flip" and data:
            i = self.rng.randrange(len(data))
            data = data[:i] + bytes([data[i] ^ (1 << self.rng.randrange(8))]) + data[i + 1:]
        else:
            data = bytes(self.rng.randrange(256) for _ in range(self.rng.randint(0, 64)))
        open(f, "wb").write(data)
        return f"{how} {os.path.relpath(f, self.cache)}"

    def do_parallel(self):
        other = self.config.copy()
        other.model = self.rng.choice(self.models)
        other.workers = self.rng.randint(1, 4)
        with cf.ThreadPoolExecutor(2) as pool:
            list(pool.map(lambda c: self.compare(-1, c), [self.config, other]))
        return f"with model {other.model}"

    def do_rerun(self):
        return "nothing"


def toggle(env, k, v):
    if k in env:
        del env[k]
    else:
        env[k] = v


def run_in(cmd, timeout, env, cwd):
    """common.run in `cwd`: the spec is named relative to its worktree, as a person would."""
    return run(["/bin/sh", "-c", 'cd "$0" && exec "$@"', cwd] + cmd, timeout, env)


def diff(a, b):
    i = next((k for k in range(min(len(a), len(b))) if a[k] != b[k]), min(len(a), len(b)))
    return f"at {i}: cached ...{a[max(0, i - 60):i + 80]!r} vs plain ...{b[max(0, i - 60):i + 80]!r}"


def one_seed(a, root, seed, models):
    S = Seed(a, root, seed, models)
    try:
        for i in range(a.steps):
            S.step(i)
    except Exception as e:  # a bug in this tool, not in spock
        S.finding("TOOL ERROR", "-", "", repr(e))
    S.steps.close()
    return S


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("lo", type=int)
    ap.add_argument("hi", type=int)
    ap.add_argument("--jobs", type=int, default=1)
    ap.add_argument("--steps", type=int, default=8)
    ap.add_argument("--corpus", default=os.path.join(repo_root() or ".", "specs"))
    ap.add_argument("--screen-cap", type=float, default=1.0,
                    help="keep models whose plain check takes under this many seconds (default 1)")
    ap.add_argument("--summary", action="store_true", help="print the totals at the end")
    ap.add_argument("--keep", action="store_true", help="keep every seed's files, not only failing ones")
    add_common_args(ap, "cache_fuzz")
    a = ap.parse_args()
    a.corpus = os.path.abspath(a.corpus)
    root = out_dir("cache_fuzz", a.out)
    models = screen(a, root)
    if not models:
        sys.exit("cache_fuzz: no model of the corpus checks in time")
    logf = open(os.path.join(root, "log.jsonl"), "w")
    totals, bad = {}, 0
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        for S in pool.map(lambda s: one_seed(a, root, s, models), range(a.lo, a.hi)):
            S.log["findings"] = len(S.findings)
            logf.write(json.dumps(S.log) + "\n")
            logf.flush()
            for k, v in S.log.items():
                if isinstance(v, int) and k != "seed":
                    totals[k] = totals.get(k, 0) + v
            for f in S.findings:
                print(S.seed, *f, flush=True)
            bad += bool(S.findings)
            if not S.findings and not a.keep:
                shutil.rmtree(S.dir, ignore_errors=True)
    if a.summary:
        print(json.dumps({"seeds": a.hi - a.lo, "failing_seeds": bad, "models": len(models), **totals}),
              flush=True)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
