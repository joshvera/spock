#!/usr/bin/env python3
"""Depth through definitions: does spock check a spec whose depth is a chain of definitions,
each shallow on its own, or crash on it (P1-AH)?

The nesting limits (MAX_EXPR_DEPTH: 12,000 levels natively, 512 in wasm) count the syntax of
one expression or one type. A chain of definitions nests as deep without any of them nesting:
`type T0 = T1; type T1 = T2; ..` is a type n aliases deep, and `fn f0(v: Int) -> Int { f1(v) }
..` a call n functions deep. Writes one spec per (kind, n) and runs `spock check` and `spock
test`, and with --prove, --wasm PKG and --trace those too, printing a table like
deep_nesting.py's.

Kinds (a _v suffix makes the invariant fail, so the counterexample's deep values are reported):
  aliases       type T0 = T1; .. type T{n-1} = 0..=1; a field of type T0
  setalias      type T0 = Set<T1>; .. and an empty set of T0
  optalias(_v)  type T0 = Option<T1>; .. and a value Some(Some(..)) built by a chain of fns
  structs(_v)   struct S0 { a: S1 } .. and a value built and read by chains of fns
  variants(_v)  type V0 = | A0(V1) | B0; .. likewise
  structs_decl, variants_decl   the chain declared and held, with no deep value (None, B0)
  consts        const C0: Int = C1 + 1; ..       consts_fn   const C0: Int = inc(C1); ..
  fns(_v)       fn f0(v: Int) -> Int { f1(v) } ..  (a call chain the engine inlines)
  fns_rec       the same chain closed into one cycle: recursive, so called and not inlined
  binders       exists v0 in 0..=0, v1 in 0..=0, .. { .. }, one quantifier with n binders
  and wide ones: match_wide (n arms), update_wide (n fields updated at once), tuple_wide (a
  tuple of n), invs_wide (n invariants), any_wide (n branches of a step's any).

Cells: ok, viol (a _v kind's expected violation), limit (the nesting limit's diagnostic), rcN,
timeout, RSS (past --max-rss-mb), ABORT (a stack overflow), SIGn (another signal), INLINE (the
engine's "calls inlined more than 256 deep: f calls itself through enabled", on a chain that has
no cycle: P2-BB), and in the wasm column (spock_wasm's check() in node, a fresh instance per spec)
RANGE (the JavaScript engine's stack) and TRAP. With --trace, `spock trace` reads back the
counterexample `spock check --json` wrote, of a _v kind: TRACE is a read error there.

Findings, and exit 1: ABORT, SIG, INLINE and TRAP at any n; RANGE, RSS, timeout and TRACE at
n <= --must-pass. In wasm the limit doesn't count these chains, so RANGE past some n is expected:
it is what the playground calls "nests deeper than this browser can check".

At 296ec5e (macOS, default stacks; the same at 7b6d966, v0.11.0's base):
  aliases, setalias, optalias  ABORT from 8,500 (8,250 passes) in check, check --gpu, prove and
                trace, on the 8 MiB main thread: Lowerer::type_named resolves an alias by
                calling Lowerer::ty on its target, once an alias, with no grow_stack (P1-AH).
                With `ulimit -s 1024` (Windows' main thread has 1 MiB) from 1,500. test passes
                (its threads have 16 MiB). In wasm (node) RANGE from 2,000.
  fns, structs, variants, optalias   INLINE from 257: the engine inlines every call to a
                function that isn't recursive, and stops at MAX_INLINED = 256 (P2-BB).
  fns_rec       machine code takes 2.0 s and 330 MB for 1,000, 12 s and 1.1 GB for 2,000, 75 s
                and 3.8 GB for 4,000; the loop (SPOCK_VM=1) 0.02, 0.05 and 0.18 s.
  structs_v and the like at 127: TRACE, "recursion limit exceeded" (serde_json's 128).
  consts, consts_fn  pass 100,000 (10 and 17 s); structs_decl 50,000 (28 s, O(n^2));
                variants_decl 100,000 (> 120 s); binders 10,000 (577 MB); the wide kinds
                10,000 (0.4-0.6 GB: the machine code of one wide body).
  In a WebKit 27.2 Worker on the playground: aliases RANGE at 250, structs at 100, consts at
  1,000, binders at 1,000, fns at 200 once the Worker has checked once (150 pass).

usage: def_chains.py [--spock BIN] [--kinds aliases,fns,..] [--sizes 1000,10000] [--prove]
                     [--wasm PKG] [--trace] [--must-pass N] [--max-rss-mb N] [--timeout S]
                     [--out DIR]"""
import argparse, json, os, re, subprocess, sys, tempfile

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import add_common_args, isolate_cache, raw_command  # noqa: E402
from deep_nesting import WASM_JS, RSSCAP  # noqa: E402

KINDS = ("aliases,setalias,optalias,optalias_v,structs,structs_v,variants,variants_v,"
         "structs_decl,variants_decl,consts,consts_fn,fns,fns_v,fns_rec,binders,"
         "match_wide,update_wide,tuple_wide,invs_wide,any_wide")
MODEL = "model m { init = State::init; next = State::next; invariants = [State::inv]; }"


def state(out, fields, init, nxt, inv):
    out += [f"struct State {{ x: 0..=1{fields} }}", "impl State {",
            f"  action init() -> State {{ State {{ x: 0{init} }} }}",
            f"  action next(self) -> State {{ {nxt} }}",
            f"  fn inv(self) -> Bool {{ {inv} }}", "}", MODEL]


def spec(kind, n):
    viol = kind.endswith("_v")
    k = kind[:-2] if viol else kind
    out = []
    if k == "structs":
        out += [f"struct S{i} {{ a: S{i + 1} }}" for i in range(n - 1)] + [f"struct S{n - 1} {{ a: 0..=1 }}"]
        out += [f"fn mk{i}(v: Int) -> S{i} {{ S{i} {{ a: mk{i + 1}(v) }} }}" for i in range(n - 1)]
        out += [f"fn mk{n - 1}(v: Int) -> S{n - 1} {{ S{n - 1} {{ a: v }} }}"]
        out += [f"fn g{i}(s: S{i}) -> Int {{ g{i + 1}(s.a) }}" for i in range(n - 1)]
        out += [f"fn g{n - 1}(s: S{n - 1}) -> Int {{ s.a }}"]
        state(out, ", s: S0", ", s: mk0(0)", "Self { ..self, x: 1 - self.x, s: mk0(1 - self.x) }",
              "g0(self.s) <= " + ("0" if viol else "1"))
    elif k == "aliases":
        out += [f"type T{i} = T{i + 1};" for i in range(n - 1)] + [f"type T{n - 1} = 0..=1;"]
        state(out, ", y: T0", ", y: 0", "Self { ..self, x: 1 - self.x, y: 1 - self.y }",
              "self.y <= " + ("0" if viol else "1"))
    elif k == "setalias":
        out += [f"type T{i} = Set<T{i + 1}>;" for i in range(n - 1)] + [f"type T{n - 1} = 0..=1;"]
        state(out, ", s: T0", ", s: {}", "Self { ..self, x: 1 - self.x }",
              "self.s.len() == 0" + (" && self.x == 0" if viol else ""))
    elif k == "optalias":
        out += [f"type T{i} = Option<T{i + 1}>;" for i in range(n - 1)] + [f"type T{n - 1} = 0..=1;"]
        out += [f"fn mk{i}(v: Int) -> T{i} {{ Some(mk{i + 1}(v)) }}" for i in range(n - 1)]
        out += [f"fn mk{n - 1}(v: Int) -> T{n - 1} {{ v }}"]
        state(out, ", o: T0", ", o: mk0(0)", "Self { ..self, x: 1 - self.x, o: mk0(1 - self.x) }",
              "self.o == mk0(0)" if viol else "self.o != None")
    elif k == "variants":
        out += [f"type V{i} = | A{i}(V{i + 1}) | B{i};" for i in range(n - 1)]
        out += [f"type V{n - 1} = | A{n - 1}(0..=1) | B{n - 1};"]
        out += [f"fn mk{i}(v: Int) -> V{i} {{ A{i}(mk{i + 1}(v)) }}" for i in range(n - 1)]
        out += [f"fn mk{n - 1}(v: Int) -> V{n - 1} {{ A{n - 1}(v) }}"]
        state(out, ", v: V0", ", v: mk0(0)", "Self { ..self, x: 1 - self.x, v: mk0(1 - self.x) }",
              "self.v == mk0(0)" if viol else "self.v != B0")
    elif k == "structs_decl":
        out += [f"struct S{i} {{ a: S{i + 1} }}" for i in range(n - 1)] + [f"struct S{n - 1} {{ a: 0..=1 }}"]
        state(out, ", s: Option<S0>", ", s: None", "Self { ..self, x: 1 - self.x }",
              "self.s == None" + (" && self.x == 0" if viol else ""))
    elif k == "variants_decl":
        out += [f"type V{i} = | A{i}(V{i + 1}) | B{i};" for i in range(n - 1)]
        out += [f"type V{n - 1} = | A{n - 1}(0..=1) | B{n - 1};"]
        state(out, ", v: V0", ", v: B0", "Self { ..self, x: 1 - self.x }",
              "self.v == B0" + (" && self.x == 0" if viol else ""))
    elif k == "consts":
        out += [f"const C{i}: Int = C{i + 1} + 1;" for i in range(n - 1)] + [f"const C{n - 1}: Int = 0;"]
        state(out, "", "", "Self { ..self, x: 1 - self.x }", f"self.x + C0 {'<' if viol else '>='} {n - 1}")
    elif k == "consts_fn":
        out += [f"const C{i}: Int = inc(C{i + 1});" for i in range(n - 1)] + [f"const C{n - 1}: Int = 0;"]
        out += ["fn inc(v: Int) -> Int { v + 1 }"]
        state(out, "", "", "Self { ..self, x: 1 - self.x }", f"self.x + C0 {'<' if viol else '>='} {n - 1}")
    elif k == "fns":
        out += [f"fn f{i}(v: Int) -> Int {{ f{i + 1}(v) }}" for i in range(n - 1)] + [f"fn f{n - 1}(v: Int) -> Int {{ v }}"]
        state(out, "", "", "Self { ..self, x: 1 - self.x }", "f0(self.x) <= " + ("0" if viol else "1"))
    elif k == "fns_rec":
        out += [f"fn f{i}(v: Int) -> Int {{ if v <= 0 {{ 0 }} else {{ f{i + 1}(v - 1) }} }}" for i in range(n - 1)]
        out += [f"fn f{n - 1}(v: Int) -> Int {{ if v <= 0 {{ 0 }} else {{ f0(v - 1) }} }}"]
        state(out, "", "", "Self { ..self, x: 1 - self.x }", "f0(self.x) <= " + ("-1" if viol else "1"))
    elif k == "binders":
        bs = ", ".join(f"v{i} in 0..=0" for i in range(n))
        state(out, "", "", "Self { ..self, x: 1 - self.x }", f"exists {bs} {{ self.x <= {'0' if viol else '1'} }}")
    elif k == "match_wide":
        arms = ", ".join(f"{i} => true" for i in range(n))
        state(out, ", y: 0..=100000000", ", y: 0", "Self { ..self, x: 1 - self.x }",
              f"match self.y {{ {arms}, _ => true }}" + (" && self.x == 0" if viol else ""))
    elif k == "update_wide":
        upd = ", ".join(f"f{i}: 1 - self.f{i}" for i in range(n))
        state(out, "".join(f", f{i}: 0..=1" for i in range(n)), "".join(f", f{i}: 0" for i in range(n)),
              f"Self {{ ..self, x: 1 - self.x, {upd} }}", f"self.f{n - 1} <= " + ("0" if viol else "1"))
    elif k == "tuple_wide":
        state(out, ", t: (" + ", ".join("0..=1" for _ in range(n)) + ")", ", t: (" + ", ".join("0" for _ in range(n)) + ")",
              "Self { ..self, x: 1 - self.x, t: (" + ", ".join("1 - self.x" for _ in range(n)) + ") }",
              f"self.t.{n - 1} <= " + ("0" if viol else "1"))
    elif k == "invs_wide":
        out += ["struct State { x: 0..=1 }", "impl State {", "  action init() -> State { State { x: 0 } }",
                "  action next(self) -> State { Self { ..self, x: 1 - self.x } }"]
        out += [f"  fn i{i}(self) -> Bool {{ self.x <= {'0' if viol and i == n - 1 else '1'} }}" for i in range(n)]
        out += ["}", "model m { init = State::init; next = State::next; invariants = ["
                + ", ".join(f"State::i{i}" for i in range(n)) + "]; }"]
    elif k == "any_wide":
        br = ", ".join(f"Self {{ ..self, x: {i % 2} }}" for i in range(n))
        state(out, "", "", f"any {{ {br} }}", "self.x <= " + ("0" if viol else "1"))
    else:
        raise SystemExit(f"def_chains.py: no kind {kind}")
    return "\n".join(out) + "\n"


def cell(cmd, timeout, viol):
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return "timeout", ""
    out, rc = p.stdout + p.stderr, p.returncode
    cap = re.search(r"rsscap: rc=(-?\d+) peak_mb=\d+ secs=[\d.]+ killed=(\w+)", p.stderr)
    if cap:
        if cap.group(2) != "no":
            return ("RSS" if cap.group(2) == "rss" else "timeout"), out
        rc = int(cap.group(1))
    if rc in (137, 247):
        rc = -9
    if "overflowed its stack" in out or "stack overflow" in out:
        return "ABORT", out
    if rc < 0:
        return f"SIG{-rc}", out
    if "calls itself through enabled" in out:
        return "INLINE", out
    if "nested deeper than" in out:
        return "limit", out
    if out.startswith("WASM "):
        if out.startswith("WASM ok"):
            return "ok", out
        if out.startswith("WASM report"):
            kind = out.split()[2].rstrip(":")
            return ("viol" if viol and kind == "invariant" else kind), out
        return ("RANGE" if "RangeError" in out else "TRAP" if "RuntimeError" in out else "threw"), out
    if viol and rc in (1, 12):  # check's 12, and test's 1 for a model whose check failed
        return "viol", out
    return ("ok" if rc == 0 else f"rc{rc}"), out


def trace_back(spock, path, out_dir, timeout):
    """check --json's counterexample, fed back to `spock trace`: viol when it matches the failure."""
    try:
        p = subprocess.run(raw_command([spock, "check", "--json", "--no-cache", path]), capture_output=True, text=True, timeout=timeout)
        r = json.loads(p.stdout)
    except (subprocess.TimeoutExpired, ValueError):
        return "rc?"
    r = r[0] if isinstance(r, list) else r
    lines = [{k: v for k, v in st.items() if k in ("action", "args", "state")} for st in r.get("trace") or []]
    if not lines:
        return "notrace"
    jl = os.path.join(out_dir, os.path.basename(path)[:-6] + ".jsonl")
    with open(jl, "w") as f:
        f.write("".join(json.dumps(line) + "\n" for line in lines))
    c, text = cell([spock, "trace", path, jl], timeout, True)
    if c not in ("viol", "ok") and "recursion limit" in text:
        return "TRACE"
    return c


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--kinds", default=KINDS)
    ap.add_argument("--sizes", default="300,1000,3000,10000")
    ap.add_argument("--prove", action="store_true", help="also run `spock prove` (needs z3)")
    ap.add_argument("--wasm", default=None, metavar="PKG", help="also run spock_wasm's check() in node")
    ap.add_argument("--trace", action="store_true", help="feed a _v kind's counterexample back to `spock trace`")
    ap.add_argument("--must-pass", type=int, default=0,
                    help="RANGE, RSS, timeout and TRACE at n <= this are findings too (exit 1)")
    ap.add_argument("--timeout", type=int, default=120)
    ap.add_argument("--max-rss-mb", type=int, default=4000,
                    help="kill a command past this RSS (gpu/rsscap.py) and report RSS; 0: no cap")
    add_common_args(ap, "def_chains")
    a = ap.parse_args()
    isolate_cache()
    out = a.out or tempfile.mkdtemp(prefix="def_chains.")
    os.makedirs(out, exist_ok=True)
    cmds = {"check": ["check", "--no-cache"], "test": ["test", "--no-cache"]}
    if a.prove:
        cmds["prove"] = ["prove", "--no-cache", "--timeout", "5", "--triage-depth", "0"]
    if a.wasm:
        cmds["wasm"] = None
    print(f"{'kind':14} {'n':>7}  " + "  ".join(f"{c:8}" for c in list(cmds) + (["trace"] if a.trace else [])), flush=True)
    bad = 0
    for kind in a.kinds.split(","):
        viol = kind.endswith("_v")
        for n in (int(s) for s in a.sizes.split(",")):
            path = os.path.join(out, f"{kind}_{n}.spock")
            with open(path, "w") as f:
                f.write(spec(kind, n))
            cells = []
            for name, args in cmds.items():
                cmd = ["node", "-e", WASM_JS, a.wasm, path] if name == "wasm" else [a.spock, args[0], path] + args[1:]
                cmd = raw_command(cmd)
                if a.max_rss_mb:
                    cmd = [sys.executable, RSSCAP, str(a.max_rss_mb), str(a.timeout)] + cmd
                c, _ = cell(cmd, a.timeout + 30, viol)
                cells.append(c)  # prove's rc10/rc12/rc15 are its outcomes, not findings
            if a.trace:
                cells.append(trace_back(a.spock, path, out, a.timeout) if viol else "-")
            for c in cells:
                if c in ("ABORT", "INLINE", "TRAP") or c.startswith("SIG"):
                    bad += 1
                elif c in ("RANGE", "RSS", "timeout", "TRACE") and n <= a.must_pass:
                    bad += 1
            print(f"{kind:14} {n:7}  " + "  ".join(f"{c:8}" for c in cells), flush=True)
    print(f"DEF_CHAINS {bad} finding(s) (ABORT, SIG, INLINE, TRAP; RANGE, RSS, timeout, TRACE at n <= {a.must_pass}); specs in {out}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
