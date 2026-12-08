#!/usr/bin/env python3
"""Deep nesting: does each spock command check a spec whose one expression is nested N deep,
or abort with a stack overflow (P1-X, P1-Y)?

Writes one spec per (shape, N) and runs `spock check`, `spock test`, and with --gpu also
`spock check --gpu`, printing a table of ok / ABORT / exit codes. An ABORT at N <= --must-pass
is a finding, and makes the exit code 1.

Shapes, in an invariant's fn: `or` (a || b || ...), `and`, `plus` (a + b + ...), `minus` (a - b - ...), `union`, `inter` and `setminus` (sets' |, & and -), `concat` (++; these four chains lowered in a loop since 258dd3f), `methods`
([x].push(0).push(0)...) and `umethods` (self.same().same()..., a user method: method chains
are charged only by the lowerer, one a link, P2-BA), `elif` (an
`else if` chain), `paren` (((x))), `not` (!!...!x, N pairs), `neg` (0 - (0 - (...))), `call`
(self.id(self.id(...))), `tuple` (((x, 0).0, 0).0), `lets` (let a1 = a0 + 0; ... N lets),
`pattern` (let ((a, _), _) = ((x, 0), 0)), `ptype` (an unused fn's ((0..=1, 0..=1), 0..=1)
parameter), `elifnest` (else-if chains nested in each other's last else), `chainnest` (an ||
chain over an else-if chain), `nestlet` ({ let v = { let v = ..; v }; v }) and `setlit`
({ { x } }.len()). In the next action: `steplets` (N lets), `ifstep` (N nested if steps),
`elifstep` (an `else if` chain of steps), `anystep` (N nested any { }), `elifnest_step`,
`requires` (N requires), `letsreq` (N/2 lets, each with a require), and in a loop, whose body
the compiler hoists from (071d47d): `anylets` (N lets in an any) and `anyelif` (an else-if chain
in an any). In an invariant's quantifier: `alllets` and `allelif`.

Columns: check and test, then --gpu (check --gpu), --prove (prove --timeout 5), --symbolic
(check --symbolic --depth 2) and --wasm PKG (spock_wasm's check() in node, a fresh instance per
spec; PKG holds wasm-bindgen's nodejs bindings, see redteam/wasm) when asked. A cell is ok, rcN
for another exit code (prove's 12 is a failed induction, not a crash), limit for a clean "nested
deeper than" diagnostic (exit 150, since f5d9673), ABORT for a stack overflow, SIGn for another
signal (the slot's with-timeout reports SIGKILL as rc 247), RSS past --max-rss-mb (rsscap.py),
or timeout; in the wasm column, RANGE for a RangeError (V8's stack: it poisons the instance,
P1-Z) and TRAP for a RuntimeError. ABORT, SIG, RSS, RANGE and TRAP at N <= --must-pass are
findings, and so is OVER: an ok at N past the front end's limit (--over, 12001 native; the wasm
column uses 513), where IR deeper than MAX_EXPR_DEPTH got through to the stages sized for it.

elifnest and elifnest_step nest N/4 else-if chains, or more of at most 5,000, and chainnest's
two chains are N/2 each: each chain is under the limit on its own. 52db0cf counted each chain
from its root, so 77,000 levels aborted test, prove and --symbolic (P1-AE, fixed in 2414e02).
nestlet and setlit crash every command from 2,500-4,000 levels at 9ab35b0 and in v0.11.0, in
spock_types' lowering: `with_lets` clones each let's value and `same_type` drops the first item
it lowered only for its type, both recursing outside grow_stack (P1-AF, fixed in ae6e8a9).
At 5bf5b93 (946b992's iterative IR drop and walks) 21 shapes x 5,990-80,000, check and test:
no finding; in wasm (node) flat ||, && and + chains pass to 500 terms again.
At b051e19 (258dd3f) minus, union, inter, setminus and concat pass 11,000 natively, check and
test, and stop at the limit from 12,001; in wasm (node) they pass 450 (minus 500), where at
5bf5b93 `|`, `&`, set `-` and `++` chains of 400 ran out of a cold WebKit Worker's stack.
At 77cdc5b methods and umethods pass 11,000 natively and 500 in node, where a used WebKit
Worker runs out of stack from 180 (P2-BA; wasm/browser/try_used.mjs). Since b3befe3 each
postfix link costs COST_EXPR (5 in wasm), so wasm refuses chains of about 100 links, and
`call` (each level an argument and a link) is refused natively from about 6,000 (it passed
11,000). Depth through definitions (aliases, functions, consts) is frontend/def_chains.py's.

At 2ba44b0 a `pattern` of 300 levels takes `check --gpu` past 4 GB in a second (spock_gpu's
lowering copies its whole environment of symbolic values at each `let`, lower.rs:2938, so a
chain of n lets over values n deep costs n^3; 1,000 levels was SIGKILLed at 6.2 GB): run --gpu
with --max-rss-mb.

At 08419fc (macOS, default stacks) the first sizes that abort are:
  check  or/and 2,500-3,000, plus 2,600, neg 3,000, not 2,000 pairs; elif and paren pass 3,000
  test   or 600, plus 700, elif 1,000, neg 1,000, paren 2,000, not 600 pairs
`spock test` runs each model on a thread with Rust's default 2 MiB stack (test_cmd.rs:137),
the others on the 8 MiB main thread; spock_types' lowering recurses once per level
(lower.rs: expr -> expr_inner -> binary -> expr). With the main stack raised
(`ulimit -s unlimited` on Linux), check passes 100,000 `||` terms, but `check --gpu` aborts at
3,000 in the 16 MiB `spock-gpu-lower` thread (P1-Y); on default stacks, an `else if` chain that `check`
passes aborts `check --gpu` at 2,750 branches on Metal and 3,000 on CUDA.

Since dec9423 and f5d9673 (stacker in the front end and spock_ir, 16 MiB `spock test` threads,
and MAX_EXPR_DEPTH: 12,000 levels on native targets, 512 in wasm), the front end no longer
aborts: past the limit it says "expression is nested deeper than 12000 levels", exit 150.

usage: deep_nesting.py [--spock BIN] [--sizes 300,600,1000,2000,3000] [--shapes or,and,...]
                       [--gpu] [--prove] [--symbolic] [--wasm PKG] [--must-pass N] [--over N]
                       [--max-rss-mb N] [--timeout S] [--out DIR]"""
import argparse, os, re, subprocess, sys, tempfile

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "gpu"))
from common import add_common_args, isolate_cache, raw_command  # noqa: E402
import slot  # noqa: E402  (the GPU runs hold the shared slot)

HEAD = """struct State { x: 0..=1, k: 0..=1 }
impl State {
    action init() -> State { State { x: 0, k: 0 } }
"""
TAIL = """}
model m { init = State::init; next = State::b; invariants = [State::inv]; deadlock = false; expect = ok; }
"""


ACTION_B = "    action b(self) -> State { require self.k < 1; Self { ..self, k: 1 } }\n"
DONE = "Self { ..self, k: 1 }"


def body(shape, n):
    """The fns and the next action of a spec that nests `shape` n deep; every invariant holds."""
    if shape in STEP_SHAPES:
        return "    fn inv(self) -> Bool { self.x >= 0 }\n" + step_action(shape, n)
    return expr_fns(shape, n) + ACTION_B


def step_action(shape, n):
    if shape == "steplets":
        s = "let a0 = self.x; " + "".join(f"let a{i + 1} = a{i} + 0; " for i in range(n)) + DONE
    elif shape == "ifstep":
        s = DONE
        for _ in range(n):
            s = f"if self.x == 0 {{ {s} }} else {{ {DONE} }}"
    elif shape == "elifstep":
        s = f"if self.x == 5 {{ {DONE} }}" + "".join(
            f" else if self.x == {i + 6} {{ {DONE} }}" for i in range(n)) + f" else {{ {DONE} }}"
    elif shape == "requires":
        s = "".join(f"require self.x >= {-(i % 2)}; " for i in range(n)) + DONE
    elif shape == "letsreq":
        s = "let a0 = self.x; " + "".join(
            f"let a{i + 1} = a{i} + 0; require a{i + 1} >= 0; " for i in range(n // 2)) + DONE
    elif shape == "anylets":
        s = "any v in 0..=1 { let a0 = self.x; " + "".join(
            f"let a{i + 1} = a{i} + 0; " for i in range(n)) + f"require a{n} + v >= 0; " + DONE + " }"
    elif shape == "anyelif":
        s = "any v in 0..=1 { if self.x == 5 { " + DONE + " }" + "".join(
            f" else if self.x == {i + 6} {{ {DONE} }}" for i in range(n)) + f" else {{ {DONE} }} }}"
    elif shape == "anystep":
        s = DONE
        for _ in range(n):
            s = f"any {{ {s}, {DONE} }}"
    elif shape == "elifnest_step":
        s = f"{{ {DONE} }}"
        for c in reversed(chain_lengths(n)):
            s = f"if self.x == 5 {{ {DONE} }}" + "".join(
                f" else if self.x == {i + 6} {{ {DONE} }}" for i in range(c - 1)) + f" else {s}"
            s = f"{{ {s} }}"
        s = s[2:-2]
    return f"    action b(self) -> State {{ require self.k < 1; {s} }}\n"


def chain_lengths(n):
    """n split into NEST chains, each well under any per-chain limit, that nest n deep in all
    (P1-AE: 52db0cf's iterative chains counted only their own length, so chains stacked)."""
    k = max(NEST, -(-n // CHAIN))
    return [n // k + (1 if i < n % k else 0) for i in range(k) if n // k + (1 if i < n % k else 0)]


NEST, CHAIN = 4, 5000  # at least 4 chains, none longer than 5,000


STEP_SHAPES = ("steplets", "ifstep", "elifstep", "anystep", "elifnest_step", "requires", "letsreq",
               "anylets", "anyelif")


def expr_fns(shape, n):
    if shape == "call":
        e = "self.id(" * n + "self.x" + ")" * n + " >= 0"
        return f"    fn id(self, v: Int) -> Int {{ v }}\n    fn inv(self) -> Bool {{ {e} }}\n"
    if shape == "ptype":
        t = "0..=1"
        for _ in range(n):
            t = f"({t}, 0..=1)"
        return f"    fn deep(self, v: {t}) -> Bool {{ true }}\n    fn inv(self) -> Bool {{ self.x >= 0 }}\n"
    if shape == "pattern":
        pat, val = "a", "self.x"
        for _ in range(n):
            pat, val = f"({pat}, _)", f"({val}, 0)"
        e = f"let {pat} = {val}; a >= 0"
    elif shape == "tuple":
        e = "(" * n + "self.x" + ", 0).0" * n + " >= 0"
    elif shape == "lets":
        e = "let a0 = self.x; " + "".join(f"let a{i + 1} = a{i} + 0; " for i in range(n)) + f"a{n} >= 0"
    elif shape == "or":
        e = " || ".join(f"self.x == {i % 2}" for i in range(n))
    elif shape == "and":
        e = " && ".join(f"self.x <= {1 + i % 2}" for i in range(n))
    elif shape == "plus":
        e = "(self.x" + " + self.x" * n + ") >= 0"
    elif shape == "minus":
        e = "(self.x" + " - self.x" * n + ") <= 1"
    elif shape == "union":
        e = "({0}" + " | {1}" * n + ").len() >= 0"
    elif shape == "inter":
        e = "({0, 1}" + " & {0, 1}" * n + ").len() >= 0"
    elif shape == "setminus":
        e = "({0, 1}" + " - {5}" * n + ").len() >= 0"
    elif shape == "concat":
        e = "([0]" + " ++ [1]" * n + ").len() > 0"
    elif shape == "methods":
        e = "([self.x]" + ".push(0)" * n + ").len() > 0"
    elif shape == "umethods":
        e = "self" + ".same()" * n + ".x >= 0"
        return f"    fn same(self) -> State {{ self }}\n    fn inv(self) -> Bool {{ {e} }}\n"
    elif shape == "elif":
        chain = "if self.x == 5 { 0 }" + "".join(
            f" else if self.x == {i + 6} {{ {i % 2} }}" for i in range(n)) + " else { 1 }"
        return f"    fn f(self) -> Int {{ {chain} }}\n    fn inv(self) -> Bool {{ self.f() >= 0 }}\n"
    elif shape == "elifnest":
        e = "1"
        for c in reversed(chain_lengths(n)):
            e = "if self.x == 5 { 0 }" + "".join(
                f" else if self.x == {i + 6} {{ {i % 2} }}" for i in range(c - 1)) + f" else {{ {e} }}"
        return f"    fn f(self) -> Int {{ {e} }}\n    fn inv(self) -> Bool {{ self.f() >= 0 }}\n"
    elif shape == "chainnest":
        # An || chain over an else-if chain (each half of n): the chain's bottom operand sat at
        # the chain's root depth in 52db0cf (P1-AE).
        h = max(1, n // 2)
        ifc = "(if self.x == 5 { false }" + "".join(f" else if self.x == {i + 6} {{ false }}" for i in range(h - 1)) + " else { true })"
        e = ifc + "".join(f" || self.x == {i % 2}" for i in range(n - h))
    elif shape == "alllets":
        e = "all v in 0..=1 { let a0 = self.x + v; " + "".join(
            f"let a{i + 1} = a{i} + 0; " for i in range(n)) + f"a{n} >= 0 }}"
    elif shape == "allelif":
        e = "all v in 0..=1 { (if self.x == 5 { false }" + "".join(
            f" else if self.x == {i + 6} {{ false }}" for i in range(n)) + " else { true }) }"
    elif shape == "nestlet":
        e = "self.x"
        for _ in range(n):
            e = "{ let v = " + e + "; v }"
        e += " >= 0"
    elif shape == "setlit":
        e = "self.x"
        for _ in range(n):
            e = "{ " + e + " }"
        e += ".len() >= 0"
    elif shape == "paren":
        e = "(" * n + "self.x" + ")" * n + " >= 0"
    elif shape == "not":
        e = "!" * (2 * n) + "(self.x >= 0)"
    elif shape == "neg":
        e = "(" + "0 - (" * n + "self.x" + ")" * n + ") <= 1"
    else:
        raise SystemExit(f"unknown shape {shape}")
    return f"    fn inv(self) -> Bool {{ {e} }}\n"


WASM_JS = r"""
const fs = require("fs"), path = require("path");
const { check } = require(path.resolve(process.argv[1], "spock_wasm.js"));
try {
  const o = JSON.parse(check(fs.readFileSync(process.argv[2], "utf8"), "{}")).outcome || {};
  console.log(`WASM ${o.kind === "ok" ? "ok" : "report " + o.kind}: ${String(o.message || "").slice(0, 200)}`);
}
catch (e) { console.log("WASM THREW " + e.constructor.name + ": " + String(e.message).slice(0, 200)); }
"""


RSSCAP = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "gpu", "rsscap.py")


def run(cmd, timeout):
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return "timeout"
    out = p.stdout + p.stderr
    rc = p.returncode
    cap = re.search(r"rsscap: rc=(-?\d+) peak_mb=\d+ secs=[\d.]+ killed=(\w+)", p.stderr)
    if cap:
        if cap.group(2) == "rss":
            return "RSS"
        if cap.group(2) == "time":
            return "timeout"
        rc = int(cap.group(1))
    if rc in (137, 247):
        rc = -9
    if "overflowed its stack" in out or "stack overflow" in out:
        return "ABORT"
    if rc < 0:
        return f"SIG{-rc}"
    if out.startswith("WASM "):
        if "nested deeper than" in out:
            return "limit"
        if out.startswith("WASM ok"):
            return "ok"
        if out.startswith("WASM report"):
            return out.split()[2].rstrip(":")  # another outcome: the cell names it
        return "RANGE" if "RangeError" in out else "TRAP" if "RuntimeError" in out else "threw"
    if rc != 0 and "nested deeper than" in out:
        return "limit"  # check and prove exit 150; test exits 1, a model that failed to load
    return "ok" if rc == 0 else f"rc{rc}"


BAD = ("ABORT", "SIG", "RSS", "RANGE", "TRAP")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--sizes", default="300,600,1000,2000,3000")
    ap.add_argument("--shapes", default="or,and,plus,elif,paren,not,neg,call,tuple,lets,pattern,"
                                        "ptype,steplets,ifstep,elifstep,anystep,elifnest,"
                                        "elifnest_step,chainnest,nestlet,setlit,requires,letsreq,"
                                        "anylets,anyelif,alllets,allelif,minus,union,inter,"
                                        "setminus,concat,methods,umethods")
    ap.add_argument("--over", type=int, default=None,
                    help="an ok at N > this is OVER, a finding: the front end let IR through "
                         "deeper than its limit (default 12001; the wasm column always uses 513; 0: off)")
    ap.add_argument("--gpu", action="store_true", help="also run `spock check --gpu`")
    ap.add_argument("--prove", action="store_true", help="also run `spock prove` (needs z3)")
    ap.add_argument("--symbolic", action="store_true", help="also run `spock check --symbolic`")
    ap.add_argument("--wasm", default=None, metavar="PKG", help="also run spock_wasm's check() in node")
    ap.add_argument("--must-pass", type=int, default=0,
                    help="an ABORT at N <= this is a finding (exit 1); 0 reports only")
    ap.add_argument("--timeout", type=int, default=120)
    ap.add_argument("--max-rss-mb", type=int, default=0,
                    help="kill a command past this RSS (gpu/rsscap.py) and report RSS; 0: no cap")
    add_common_args(ap, "deep_nesting")
    a = ap.parse_args()
    isolate_cache()
    out = a.out or tempfile.mkdtemp(prefix="deep_nesting.")
    os.makedirs(out, exist_ok=True)
    cmds = {"check": ["check", "--no-cache"], "test": ["test", "--no-cache"]}
    if a.gpu:
        cmds["gpu"] = ["check", "--no-cache", "--gpu"]
    if a.prove:
        cmds["prove"] = ["prove", "--no-cache", "--timeout", "5", "--triage-depth", "0"]
    if a.symbolic:
        cmds["symbolic"] = ["check", "--no-cache", "--symbolic", "--depth", "2"]
    if a.wasm:
        cmds["wasm"] = None
    over = a.over if a.over is not None else 12001
    wasm_over = 0 if a.over == 0 else 513
    print(f"{'shape':8} {'n':>6}  " + "  ".join(f"{c:8}" for c in cmds), flush=True)
    bad = 0
    for shape in a.shapes.split(","):
        for n in (int(s) for s in a.sizes.split(",")):
            path = os.path.join(out, f"{shape}_{n}.spock")
            with open(path, "w") as f:
                f.write(HEAD + body(shape, n) + TAIL)
            cells = []
            for name, args in cmds.items():
                cmd = ["node", "-e", WASM_JS, a.wasm, path] if name == "wasm" else [a.spock, args[0], path] + args[1:]
                cmd = raw_command(cmd)
                if a.max_rss_mb:
                    cmd = [sys.executable, RSSCAP, str(a.max_rss_mb), str(a.timeout)] + cmd
                if name == "gpu":
                    cmd = slot.wrap(f"deep_nesting {shape} {n}", a.timeout, cmd)
                r = run(cmd, a.timeout + 30)
                # A wasm run may check fewer levels than native (512), so OVER is per command.
                limit = wasm_over if name == "wasm" else over
                if limit and r == "ok" and n > limit:
                    r = "OVER"
                    bad += 1
                elif r.startswith(BAD) and n <= a.must_pass:
                    bad += 1
                cells.append(r)
            print(f"{shape:8} {n:6}  " + "  ".join(f"{c:8}" for c in cells), flush=True)
    if a.must_pass or over:
        print(f"DEEP_NESTING {bad} finding(s): aborts at N <= {a.must_pass}, ok past N = {over}"
              + (f" (wasm {wasm_over})" if a.wasm else ""))
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
