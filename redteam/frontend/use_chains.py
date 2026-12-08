#!/usr/bin/env python3
"""Depth and width through `use` (RFD0005): does spock check a spec spread over many files,
or crash on it (P1-AI)?

Writes one directory of files per (kind, n) and runs `spock check` on its f0.spock, printing
a table like def_chains.py's, with each command's peak RSS and seconds (gpu/rsscap.py).

Kinds:
  chain      f0 uses f1 uses .. f{n-1}: n files, nothing but the `use`s
  chain_c    the same, each file with a const that reads the next file's: C0 = f1::C1 + 1
  diamond    n levels of two files, a_i and b_i, each using both a_{i+1} and b_{i+1}: 2n + 1
             files, and 2^(n+1) - 1 instances when every `use` is its own instance
  diamond_c  the same, each file with a const
  given_c    f0 uses f1 { const N = .. } uses f2 { const N = N } ..: a given passed down n files

Cells: ok, limit (a diagnostic about the nesting or the file count), rcN, timeout, RSS (past
--max-rss-mb), ABORT (a stack overflow), SIGn (another signal). Findings, and exit 1: ABORT and
SIG at any n; RSS and timeout at n <= --must-pass.

At 0baca0c (v0.12.0's code; macOS, default stacks; the same at 7b6d966, v0.11.0's base):
  chain      ABORT from 16,000 files (15,000 pass) on the 8 MiB main thread, and from 2,000
             with `ulimit -s 1024` (Windows' main thread has 1 MiB; 1,500 pass):
             spock_types files.rs `read_uses` recurses once a file, with no grow_stack (P1-AI,
             issue #8). 10,000 files take 463 MB: `units()` (lower.rs) builds each unit's
             prefix from its parent's, f1::f2::..::fk::, so the prefixes are O(n^2).
  chain_c    10,000 files take 2.5 GB and 9.8 s (the prefixed names, O(n^2)).
  given_c    1,000 files passing a given down take 7.8 s (60 MB); ABORT at 16,000 as chain.
  diamond    every `use` is its own instance, even of the same file with the same givens:
             18 levels are 37 files and 524,287 instances, 541 MB and 66 s; diamond_c at 18
             passes 120 s, most of it Cranelift compiling each instance's consts (~250 us each).
             In a diamond with no givens, `types::Msg` and `net::types::Msg` are two types
             (repros/frontend/diamond_use_types/).

usage: use_chains.py [--spock BIN] [--kinds chain,diamond,..] [--sizes 1000,10000]
                     [--must-pass N] [--max-rss-mb N] [--timeout S] [--out DIR]
       (diamond sizes are levels: --kinds diamond --sizes 8,12,16)"""
import argparse, os, re, subprocess, sys, tempfile

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import add_common_args, isolate_cache, raw_command  # noqa: E402
from deep_nesting import RSSCAP  # noqa: E402

KINDS = "chain,chain_c,diamond,diamond_c,given_c"
ROOT = """struct State {{ x: 0..=1 }}
impl State {{
  action init() -> State {{ State {{ x: 0 }} }}
  action next(self) -> State {{ Self {{ x: 1 - self.x }} }}
  fn inv(self) -> Bool {{ {inv} }}
}}
model m {{ init = State::init; next = State::next; invariants = [State::inv]; }}
"""


def write(d, name, text):
    with open(os.path.join(d, name + ".spock"), "w") as f:
        f.write(text)


def files(kind, n, d):
    """Writes kind's files for n into d; f0.spock is the one checked."""
    if kind in ("chain", "chain_c"):
        c = kind == "chain_c"
        for i in range(1, n):
            last = i + 1 == n
            if c:
                body = f"const C{i}: Int = 0;\n" if last else f"use f{i + 1};\nconst C{i}: Int = f{i + 1}::C{i + 1} + 1;\n"
            else:
                body = "const Z: Int = 0;\n" if last else f"use f{i + 1};\n"
            write(d, f"f{i}", body)
        head = ("use f1;\nconst C0: Int = f1::C1 + 1;\n" if c else "use f1;\n") if n > 1 else "const C0: Int = 0;\n"
        write(d, "f0", head + ROOT.format(inv="C0 >= 0" if c or n <= 1 else "true"))
    elif kind in ("diamond", "diamond_c"):
        for i in range(1, n + 1):
            for x in "ab":
                body = f"use a{i + 1};\nuse b{i + 1};\n" if i < n else ""
                if kind == "diamond_c" or i == n:
                    body += "const K: Int = 1;\n"
                write(d, f"{x}{i}", body)
        write(d, "f0", "use a1;\nuse b1;\n" + ROOT.format(inv="a1::K >= 0" if kind == "diamond_c" else "true"))
    elif kind == "given_c":
        for i in range(1, n):
            use = f"use f{i + 1} {{ const N = N; }}\n" if i + 1 < n else ""
            write(d, f"f{i}", f"const N: Int;\n{use}const K: Int = N + 1;\n")
        write(d, "f0", "use f1 { const N = 1; }\n" + ROOT.format(inv="f1::K == 2"))
    else:
        raise SystemExit(f"use_chains.py: no kind {kind}; kinds are {KINDS}")


def cell(cmd, timeout):
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return "timeout", "", ""
    out, rc = p.stdout + p.stderr, p.returncode
    stats = ""
    cap = re.search(r"rsscap: rc=(-?\d+) peak_mb=(\d+) secs=([\d.]+) killed=(\w+)", p.stderr)
    if cap:
        stats = f"{cap.group(2)}MB {cap.group(3)}s"
        if cap.group(4) != "no":
            return ("RSS" if cap.group(4) == "rss" else "timeout"), stats, out
        rc = int(cap.group(1))
    if rc in (137, 247):
        rc = -9
    if "overflowed its stack" in out or "stack overflow" in out:
        return "ABORT", stats, out
    if rc < 0:
        return f"SIG{-rc}", stats, out
    if "nested deeper than" in out or "too many files" in out:
        return "limit", stats, out
    return ("ok" if rc == 0 else f"rc{rc}"), stats, out


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--kinds", default=KINDS)
    ap.add_argument("--sizes", default="100,1000,3000,10000,16000",
                    help="files in a chain; levels in a diamond (16 levels: 131,071 instances)")
    ap.add_argument("--must-pass", type=int, default=0,
                    help="RSS and timeout at n <= this are findings too (exit 1)")
    ap.add_argument("--timeout", type=int, default=120)
    ap.add_argument("--max-rss-mb", type=int, default=4000,
                    help="kill a command past this RSS (gpu/rsscap.py) and report RSS; 0: no cap")
    add_common_args(ap, "use_chains")
    a = ap.parse_args()
    isolate_cache()
    out = a.out or tempfile.mkdtemp(prefix="use_chains.")
    os.makedirs(out, exist_ok=True)
    print(f"{'kind':10} {'n':>7}  {'check':8} {'peak, time':>16}", flush=True)
    bad = 0
    for kind in a.kinds.split(","):
        for n in (int(s) for s in a.sizes.split(",")):
            if kind.startswith("diamond") and n > 24:
                print(f"{kind:10} {n:7}  skipped: {n} levels are 2^{n + 1} instances", flush=True)
                continue
            d = os.path.join(out, f"{kind}_{n}")
            os.makedirs(d, exist_ok=True)
            files(kind, n, d)
            cmd = raw_command([a.spock, "check", "--no-cache", os.path.join(d, "f0.spock")])
            if a.max_rss_mb:
                cmd = [sys.executable, RSSCAP, str(a.max_rss_mb), str(a.timeout)] + cmd
            c, stats, text = cell(cmd, a.timeout + 30)
            if c == "ABORT" or c.startswith("SIG") or (c in ("RSS", "timeout") and n <= a.must_pass):
                bad += 1
            note = "" if c in ("ok", "ABORT") or c.startswith("SIG") else "  " + text.strip().split("\n")[0][:90]
            print(f"{kind:10} {n:7}  {c:8} {stats:>16}{note}", flush=True)
    print(f"USE_CHAINS {bad} finding(s) (ABORT, SIG; RSS, timeout at n <= {a.must_pass}); specs in {out}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
