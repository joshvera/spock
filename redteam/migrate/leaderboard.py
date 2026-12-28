#!/usr/bin/env python3
"""Benchmark `spock migrate --verify` against all 158 real-world TLA+ specs
from https://tlaplus-leaderboard.julin.ai/real-specs/index.html.

Usage:
  redteam/migrate/leaderboard.py [--spock BIN] [--examples DIR] [--timeout 15] [--filter SUBSTR]
"""
from __future__ import annotations

import argparse
import glob
import json
import os
import re
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path


def find_java() -> str:
    if jh := os.environ.get("JAVA_HOME"):
        cand = Path(jh) / "bin" / "java"
        if cand.is_file():
            return str(cand)
    for cand in (
        Path("/opt/homebrew/opt/openjdk/bin/java"),
        Path("/usr/local/opt/openjdk/bin/java"),
    ):
        if cand.is_file():
            return str(cand)
    return "java"


def run_tlc(tla: Path, cfg: Path, timeout: float) -> tuple[bool, int | None, int | None, str]:
    """Run live TLC (from ~/.cache/spock/tlc-deps) and return (ok, distinct, depth, summary)."""
    deps = Path.home() / ".cache/spock/tlc-deps"
    jar = deps / "tools" / "tla2tools.jar"
    if not jar.is_file():
        jar = deps / "tla2tools.jar"
    if not jar.is_file():
        return False, None, None, f"missing {deps / 'tools' / 'tla2tools.jar'}"
    cp = [str(jar)]
    for extra in (
        deps / "community" / "modules.jar",
        deps / "CommunityModules-deps.jar",
        deps / "tlapm" / "library",
        Path.home() / "Developer/github.com/tlaplus/tlapm/main/library",
        Path.home() / "Developer/github.com/tlaplus/CommunityModules/main/modules",
    ):
        if extra.exists():
            cp.append(str(extra))
    with tempfile.TemporaryDirectory(prefix="spock_tlc_meta_") as meta:
        cmd = [
            find_java(),
            "-XX:+UseParallelGC",
            "-cp",
            os.pathsep.join(cp),
            "tlc2.TLC",
            "-workers",
            "auto",
            "-metadir",
            meta,
            "-config",
            str(cfg),
            str(tla),
        ]
        try:
            p = subprocess.run(cmd, cwd=str(tla.parent), capture_output=True, text=True, timeout=timeout)
        except subprocess.TimeoutExpired:
            return False, None, None, "tlc timeout"
    out = p.stdout + "\n" + p.stderr
    ok = p.returncode == 0 and "Model checking completed. No error has been found." in out
    m_st = re.findall(r"(\d+)\s+distinct states found", out)
    distinct = int(m_st[-1]) if m_st else None
    m_dp = re.search(r"The depth of the complete state graph search is (\d+)\.", out)
    depth = int(m_dp.group(1)) if m_dp else None
    return ok, distinct, depth, f"rc={p.returncode}"


def index_manifests(repo: Path) -> dict[str, tuple[Path, Path]]:
    ex = repo / "specifications"
    out: dict[str, tuple[Path, Path]] = {}
    for mf in glob.glob(str(ex / "**" / "manifest.json"), recursive=True):
        try:
            data = json.loads(Path(mf).read_text())
        except Exception:
            continue
        for mod in data.get("modules", []):
            tla_full = repo / mod.get("path", "")
            for mdl in mod.get("models", []):
                cfg_rel = mdl.get("path", "")
                if cfg_rel:
                    cfg_full = repo / cfg_rel
                    key = os.path.relpath(cfg_full, ex)[:-4]
                    out[key] = (tla_full, cfg_full)
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--spock",
        default=os.environ.get("SPOCK", "target/release/spock"),
        help="Path to spock binary",
    )
    ap.add_argument(
        "--examples",
        default=os.path.expanduser("~/Developer/github.com/tlaplus/Examples/main"),
        help="Path to tlaplus/Examples checkout root",
    )
    ap.add_argument("--timeout", type=float, default=15.0, help="Per-model timeout (s)")
    ap.add_argument("--filter", default="", help="Only run models containing SUBSTR")
    ap.add_argument("--clusters", type=int, default=20, help="Show top N error clusters")
    ap.add_argument("--list-agree", action="store_true", help="Print every agreeing model")
    ap.add_argument(
        "--vs-tlc",
        action="store_true",
        help="Migrate to .spock, run `spock check --exact --json`, and compare live against TLC (verdict, distinct states, depth)",
    )
    args = ap.parse_args()

    here = Path(__file__).resolve().parent
    manifest = json.loads((here / "leaderboard.json").read_text())
    repo = Path(args.examples).expanduser()
    ex = repo / "specifications"
    if not ex.is_dir():
        print(f"error: examples dir not found: {ex}", file=sys.stderr)
        return 2

    idx = index_manifests(repo)
    models = manifest["models"]
    if args.filter:
        models = [m for m in models if args.filter.lower() in m["model"].lower()]

    agree: list[tuple[str, str, int]] = []
    mismatch: list[tuple[str, str]] = []
    timeouts: list[tuple[str, str, int | None]] = []
    tc_fail: list[tuple[str, int, str]] = []
    parse_err: list[tuple[str, str]] = []
    clusters: Counter[str] = Counter()
    cluster_ex: dict[str, list[str]] = {}

    for m in models:
        name = m["model"]
        recorded = m["recorded"]
        exp_states = m["states"]
        if name in idx:
            tla, cfg = idx[name]
        else:
            tla, cfg = ex / f"{name}.tla", ex / f"{name}.cfg"
        if not (tla.is_file() and cfg.is_file()):
            parse_err.append((name, "missing files"))
            continue

        with tempfile.TemporaryDirectory(prefix="spock_lb_") as tmpd:
            out_spock = Path(tmpd) / "migrated.spock"
            try:
                pm = subprocess.run(
                    [args.spock, "migrate", str(tla), str(cfg), "-o", str(out_spock), "--json"],
                    capture_output=True,
                    text=True,
                    timeout=args.timeout,
                )
            except subprocess.TimeoutExpired:
                timeouts.append((name, recorded, exp_states))
                continue

            try:
                d = json.loads(pm.stdout)
            except Exception:
                raw = (pm.stderr or pm.stdout).strip()
                msg = raw.splitlines()[0] if raw else f"exit {pm.returncode}"
                parse_err.append((name, msg))
                key = msg[:90]
                clusters[key] += 1
                cluster_ex.setdefault(key, []).append(name)
                continue

            te = d.get("typecheck_errors", [])
            if te:
                tc_fail.append((name, len(te), te[0]))
                key = te[0].splitlines()[0][:90]
                clusters[key] += 1
                cluster_ex.setdefault(key, []).append(name)
                continue

            try:
                pc = subprocess.run(
                    [args.spock, "check", "--exact", "--json", str(out_spock)],
                    capture_output=True,
                    text=True,
                    timeout=args.timeout,
                )
            except subprocess.TimeoutExpired:
                timeouts.append((name, recorded, exp_states))
                continue

            line = next((ln for ln in pc.stdout.splitlines() if ln.strip().startswith("{")), "")
            if not line:
                raw = (pc.stderr or pc.stdout).strip()
                msg = raw.splitlines()[0] if raw else f"spock check exit {pc.returncode}"
                parse_err.append((name, msg))
                key = msg[:90]
                clusters[key] += 1
                cluster_ex.setdefault(key, []).append(name)
                continue

            rep = json.loads(line)
            out_obj = rep.get("outcome")
            outcome = out_obj.get("kind") if isinstance(out_obj, dict) else str(out_obj)
            got_ok = outcome == "ok"
            got_states = rep.get("distinct", 0)
            got_depth = rep.get("depth", 0)

            if args.vs_tlc:
                tlc_ok, tlc_states, tlc_depth, tlc_info = run_tlc(tla, cfg, args.timeout)
                if tlc_info == "tlc timeout":
                    timeouts.append((name, recorded, exp_states))
                    continue
                if tlc_info.startswith("missing "):
                    parse_err.append((name, tlc_info))
                    continue
                states_match = (tlc_states is None) or (not tlc_ok) or (got_states == tlc_states)
                depth_match = (tlc_depth is None) or (not tlc_ok) or (got_depth == tlc_depth)
                if got_ok == tlc_ok and states_match and depth_match:
                    agree.append((name, f"tlc_ok={tlc_ok},depth={got_depth}", got_states))
                else:
                    mismatch.append(
                        (
                            name,
                            f"tlc=(ok={tlc_ok},states={tlc_states},depth={tlc_depth}) "
                            f"spock --exact=(ok={got_ok},states={got_states},depth={got_depth})",
                        )
                    )
                continue

            exp_ok = recorded == "pass"
            if got_ok == exp_ok and (exp_states is None or not exp_ok or got_states == exp_states):
                agree.append((name, recorded, got_states))
            else:
                mismatch.append(
                    (name, f"exp=({recorded},{exp_states}) got=({outcome},{got_states})")
                )

    print(f"=== TLA+ Leaderboard Real-Specs ({len(models)} models, timeout={args.timeout}s) ===")
    print(f"AGREE:          {len(agree)} / {len(models)}")
    print(f"MISMATCH:       {len(mismatch)}")
    print(f"TIMEOUT:        {len(timeouts)}")
    print(f"TYPECHECK FAIL: {len(tc_fail)}")
    print(f"PARSE/OTHER:    {len(parse_err)}")

    if args.list_agree:
        print("\n--- AGREE ---")
        for name, rec, st in agree:
            print(f"  {name} ({rec}, {st} states)")

    if mismatch:
        print("\n--- MISMATCHES ---")
        for name, detail in mismatch:
            print(f"  {name}: {detail}")

    if timeouts:
        print("\n--- TIMEOUTS ---")
        for name, rec, st in timeouts:
            print(f"  {name} (exp={rec}, states={st})")

    if clusters:
        print(f"\n--- TOP {args.clusters} FAILURE CLUSTERS ---")
        for msg, cnt in clusters.most_common(args.clusters):
            print(f"{cnt:3d}x  {msg}")
            print(f"      e.g. {', '.join(cluster_ex[msg][:4])}")

    return 1 if mismatch else 0


if __name__ == "__main__":
    raise SystemExit(main())
