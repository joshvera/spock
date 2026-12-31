#!/usr/bin/env python3
"""Run `spock migrate` + `spock diff` across the TLA+ corpus in `~/stla-diff-corpus/corpus.tsv`.

For each row:
  1. Shallow-fetch and checkout the repository at its recorded commit (cached in `--repos-dir`).
  2. Run `<binary> migrate <module> <cfg> -o <tmp>/migrated.spock`.
  3. Run `<binary> diff <module> <cfg> <tmp>/migrated.spock --json [--max-states N]`.
  4. Append one JSONL record to `--out` (default `~/stla-diff-corpus/diff-results.jsonl`).
  5. Print a verdict breakdown and top failure clusters.

If `<binary>` does not implement the `diff` subcommand, migrated rows record
`verdict: "unsupported"` cleanly without crashing.

Python 3 standard library only.
"""

from __future__ import annotations

import argparse
import collections
import csv
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
from typing import Any

DEFAULT_DATA_DIR = Path.home() / "stla-diff-corpus"
DEFAULT_CORPUS = DEFAULT_DATA_DIR / "corpus.tsv"
DEFAULT_REPOS_DIR = DEFAULT_DATA_DIR / "repos"
DEFAULT_OUT = DEFAULT_DATA_DIR / "diff-results.jsonl"

VERDICT_SEVERITY: dict[str, int] = {
    "identical": 0,
    "bisimilar": 1,
    "refines_a_b": 2,
    "refines_b_a": 2,
    "differs": 3,
    "unknown": 4,
    "error": 5,
}

_REPO_LOCKS_GUARD = threading.Lock()
_REPO_LOCKS: dict[str, threading.Lock] = {}


def get_repo_lock(repo: str) -> threading.Lock:
    with _REPO_LOCKS_GUARD:
        lock = _REPO_LOCKS.get(repo)
        if lock is None:
            lock = threading.Lock()
            _REPO_LOCKS[repo] = lock
        return lock


def run_cmd(
    cmd: list[str],
    *,
    timeout: float,
    cwd: Path | str | None = None,
) -> tuple[int, str, str, bool]:
    """Run subprocess; return (rc, stdout, stderr, timed_out)."""
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(cwd) if cwd is not None else None,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        return proc.returncode, proc.stdout, proc.stderr, False
    except subprocess.TimeoutExpired as exc:
        out = exc.stdout.decode("utf-8", errors="replace") if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        err = exc.stderr.decode("utf-8", errors="replace") if isinstance(exc.stderr, bytes) else (exc.stderr or "")
        return 124, out, (err + "\nTIMEOUT").strip(), True
    except OSError as exc:
        return 127, "", str(exc), False


def first_meaningful_line(text: str, limit: int = 300) -> str:
    lines = [raw.strip() for raw in text.splitlines() if raw.strip()]
    # Prefer the first concrete bullet after a `typecheck errors` / `errors` header
    for idx, line in enumerate(lines):
        low = line.lower()
        if low.startswith(("typecheck error", "parse error", "migrate error", "error:")):
            if low.endswith(":") and idx + 1 < len(lines):
                nxt = lines[idx + 1].lstrip("- ").strip()
                if nxt:
                    return nxt[:limit]
            return line[:limit]
    for line in lines:
        low = line.lower()
        if low.startswith("warning") or low in ("diagnostics:", "errors:"):
            continue
        return line.lstrip("- ").strip()[:limit]
    return ""


def stderr_tail(text: str, max_lines: int = 8, max_chars: int = 800) -> str:
    lines = [ln.rstrip() for ln in text.splitlines() if ln.strip()]
    tail = "\n".join(lines[-max_lines:])
    if len(tail) > max_chars:
        tail = tail[-max_chars:]
    return tail


def normalize_cluster_msg(msg: str) -> str:
    s = first_meaningful_line(msg, limit=180)
    if not s:
        return "(empty)"
    # Strip absolute file paths and line/col numbers to cluster cleanly
    s = re.sub(r"/[^\s:]+", "<path>", s)
    s = re.sub(r":\d+:\d+", ":<line>:<col>", s)
    s = re.sub(r"\s+", " ", s).strip()
    return s


def probe_diff_support(binary: str) -> tuple[bool, str]:
    """Return (supported, reason) by inspecting `<binary> diff --help`."""
    rc, out, err, timed_out = run_cmd([binary, "diff", "--help"], timeout=15)
    combined = (out + "\n" + err).strip()
    if timed_out:
        return False, "timed out probing `diff --help`"

    # Older `spock` treats unknown `diff` as a path to `spock check` and prints top-level help
    # without `diff` in the Usage line or Commands list.
    has_diff_usage = bool(re.search(r"Usage:\s+\S+\s+diff\b", combined))
    has_diff_flags = "--max-states" in combined or "--structural" in combined
    if rc == 0 and (has_diff_usage or has_diff_flags):
        return True, "ok"

    # Secondary check: `<binary> --help` lists `diff` subcommand
    rc2, out2, err2, _ = run_cmd([binary, "--help"], timeout=15)
    if rc2 == 0 and re.search(r"^\s+diff\s+", out2 + "\n" + err2, flags=re.MULTILINE):
        return True, "ok"

    return False, first_meaningful_line(combined) or "binary has no `diff` subcommand"


def is_unsupported_diff_output(rc: int, out: str, err: str) -> bool:
    combined = (out + "\n" + err).lower()
    patterns = (
        "diff: no such file or directory",
        "unrecognized subcommand 'diff'",
        "unknown subcommand 'diff'",
        "no such subcommand",
        "unknown command: diff",
    )
    return any(p in combined for p in patterns)


def discover_community_modules(data_dir: Path) -> list[Path]:
    candidates = [
        data_dir / "CommunityModules",
        Path.home() / ".cache" / "spock" / "tlc-deps" / "CommunityModules",
    ]
    found: list[Path] = []
    for root in candidates:
        if root.is_dir():
            for p in root.rglob("*.tla"):
                found.append(p)
    return found


def ensure_repo(repo: str, commit: str, repos_dir: Path, git_timeout: float) -> tuple[Path | None, str]:
    """Shallow-fetch `repo` at `commit` (reusing `run_corpus.py` strategy) under a per-repo lock."""
    lock = get_repo_lock(repo)
    with lock:
        dest = repos_dir / repo.replace("/", "__")
        marker = dest / ".commit"
        if marker.is_file() and marker.read_text(encoding="utf-8").strip() == commit:
            return dest, ""

        shutil.rmtree(dest, ignore_errors=True)
        dest.mkdir(parents=True, exist_ok=True)

        env_cmd_prefix = ["git", "-c", "advice.detachedHead=false"]
        rc, _, err, _ = run_cmd([*env_cmd_prefix, "init", "-q"], timeout=30, cwd=dest)
        if rc != 0:
            return None, f"git init failed: {err.strip()}"

        url = f"https://github.com/{repo}.git"
        rc, _, err, _ = run_cmd([*env_cmd_prefix, "remote", "add", "origin", url], timeout=30, cwd=dest)
        if rc != 0:
            return None, f"git remote add failed: {err.strip()}"

        rc, _, err, _ = run_cmd(
            [*env_cmd_prefix, "fetch", "-q", "--depth", "1", "origin", commit],
            timeout=git_timeout,
            cwd=dest,
        )
        if rc != 0:
            rc, _, err, _ = run_cmd(
                [*env_cmd_prefix, "fetch", "-q", "origin", commit],
                timeout=max(git_timeout, 600),
                cwd=dest,
            )
        if rc != 0:
            rc, _, err, _ = run_cmd(
                [*env_cmd_prefix, "fetch", "-q", "origin"],
                timeout=max(git_timeout, 600),
                cwd=dest,
            )
        if rc != 0:
            return None, f"git fetch failed: {first_meaningful_line(err)}"

        rc, _, err, _ = run_cmd(
            [*env_cmd_prefix, "checkout", "-q", "FETCH_HEAD"],
            timeout=120,
            cwd=dest,
        )
        if rc != 0:
            return None, f"git checkout failed: {first_meaningful_line(err)}"

        marker.write_text(commit + "\n", encoding="utf-8")
        return dest, ""


def row_key(row: dict[str, str]) -> str:
    return f"{row['repository']}|{row['module']}|{row['configuration']}"


def process_row(
    row: dict[str, str],
    *,
    binary: str,
    diff_supported: bool,
    repos_dir: Path,
    community_modules: list[Path],
    max_states: int | None,
    depth: int | None,
    git_timeout: float,
    migrate_timeout: float,
    diff_timeout: float,
) -> dict[str, Any]:
    t_total = time.monotonic()
    repo = row["repository"]
    commit = row["commit"]
    module = row["module"]
    cfg = row["configuration"]
    key = row_key(row)

    rec: dict[str, Any] = {
        "key": key,
        "repository": repo,
        "commit": commit,
        "module": module,
        "configuration": cfg,
        "tlc_exit": row.get("TLC exit code", ""),
        "tlc_distinct_states": row.get("TLC distinct states", ""),
        "migrate_ok": False,
        "migrate_rc": None,
        "migrate_err": None,
        "migrate_secs": 0.0,
        "diff_rc": None,
        "verdict": None,
        "witness": None,
        "states_a": None,
        "states_b": None,
        "diff_secs": 0.0,
        "secs": 0.0,
        "stderr_tail": "",
    }

    repo_dir, clone_err = ensure_repo(repo, commit, repos_dir, git_timeout)
    if repo_dir is None:
        rec["verdict"] = "clone_error"
        rec["stderr_tail"] = clone_err
        rec["secs"] = round(time.monotonic() - t_total, 3)
        return rec

    mod_path = repo_dir / module
    cfg_path = repo_dir / cfg
    if not mod_path.is_file():
        rec["verdict"] = "missing_module"
        rec["stderr_tail"] = f"missing module: {module}"
        rec["secs"] = round(time.monotonic() - t_total, 3)
        return rec

    # Copy any available CommunityModules next to the module if missing
    if community_modules:
        mod_dir = mod_path.parent
        for cm in community_modules:
            dst = mod_dir / cm.name
            if not dst.exists():
                try:
                    shutil.copyfile(cm, dst)
                except OSError:
                    pass

    digest = hashlib.sha256(key.encode("utf-8")).hexdigest()[:16]
    tmp_dir = Path(tempfile.mkdtemp(prefix=f"spock-diff-{digest}-"))
    migrated_path = tmp_dir / "migrated.spock"

    try:
        # Step 1: migrate <module> <cfg> -o <tmp>/migrated.spock
        t_mig = time.monotonic()
        mig_cmd = [binary, "migrate", str(mod_path)]
        if cfg and cfg_path.is_file():
            mig_cmd.append(str(cfg_path))
        mig_cmd.extend(["-o", str(migrated_path)])

        mig_rc, mig_out, mig_err, mig_to = run_cmd(mig_cmd, timeout=migrate_timeout, cwd=repo_dir)
        rec["migrate_secs"] = round(time.monotonic() - t_mig, 3)
        rec["migrate_rc"] = mig_rc

        if mig_to:
            rec["migrate_ok"] = False
            rec["migrate_err"] = "migrate timeout"
            rec["verdict"] = "migrate_timeout"
            rec["stderr_tail"] = stderr_tail(mig_err or mig_out)
            rec["secs"] = round(time.monotonic() - t_total, 3)
            return rec

        if mig_rc != 0 or not migrated_path.is_file():
            combined_mig = (mig_err + "\n" + mig_out).strip()
            rec["migrate_ok"] = False
            rec["migrate_err"] = first_meaningful_line(combined_mig) or f"migrate exited {mig_rc}"
            rec["verdict"] = "migrate_error"
            rec["stderr_tail"] = stderr_tail(combined_mig)
            rec["secs"] = round(time.monotonic() - t_total, 3)
            return rec

        rec["migrate_ok"] = True

        # Step 2: diff <module> <cfg> <tmp>/migrated.spock --json
        if not diff_supported:
            rec["diff_rc"] = None
            rec["verdict"] = "unsupported"
            rec["stderr_tail"] = "binary does not support `diff` subcommand"
            rec["secs"] = round(time.monotonic() - t_total, 3)
            return rec

        t_diff = time.monotonic()
        diff_cmd = [binary, "diff", str(mod_path)]
        if cfg and cfg_path.is_file():
            diff_cmd.append(str(cfg_path))
        diff_cmd.extend([str(migrated_path), "--json"])
        if max_states is not None:
            diff_cmd.extend(["--max-states", str(max_states)])
        if depth is not None:
            diff_cmd.extend(["--depth", str(depth)])

        diff_rc, diff_out, diff_err, diff_to = run_cmd(diff_cmd, timeout=diff_timeout, cwd=repo_dir)
        rec["diff_secs"] = round(time.monotonic() - t_diff, 3)
        rec["diff_rc"] = diff_rc

        if diff_to:
            rec["verdict"] = "diff_timeout"
            rec["stderr_tail"] = stderr_tail(diff_err or diff_out)
            rec["secs"] = round(time.monotonic() - t_total, 3)
            return rec

        if is_unsupported_diff_output(diff_rc, diff_out, diff_err):
            rec["verdict"] = "unsupported"
            rec["stderr_tail"] = stderr_tail(diff_err or diff_out)
            rec["secs"] = round(time.monotonic() - t_total, 3)
            return rec

        # Parse JSON lines emitted by `spock diff --json`
        parsed_objs: list[dict[str, Any]] = []
        for ln in diff_out.splitlines():
            ln = ln.strip()
            if not ln:
                continue
            try:
                obj = json.loads(ln)
                if isinstance(obj, dict) and "verdict" in obj:
                    parsed_objs.append(obj)
            except json.JSONDecodeError:
                pass

        if not parsed_objs:
            rec["verdict"] = "error"
            rec["stderr_tail"] = stderr_tail((diff_err + "\n" + diff_out).strip())
            rec["secs"] = round(time.monotonic() - t_total, 3)
            return rec

        worst = max(
            parsed_objs,
            key=lambda o: VERDICT_SEVERITY.get(str(o.get("verdict")), 5),
        )
        rec["verdict"] = worst.get("verdict", "error")
        rec["witness"] = worst.get("witness")
        beh = worst.get("behaviour") or {}
        if isinstance(beh, dict):
            ba = beh.get("a") or {}
            bb = beh.get("b") or {}
            if isinstance(ba, dict):
                rec["states_a"] = ba.get("states")
            if isinstance(bb, dict):
                rec["states_b"] = bb.get("states")
        if len(parsed_objs) > 1:
            rec["model_count"] = len(parsed_objs)
        if diff_err.strip():
            rec["stderr_tail"] = stderr_tail(diff_err)
        elif rec["verdict"] == "error" and worst.get("notes"):
            rec["stderr_tail"] = "; ".join(str(n) for n in worst["notes"])[:800]

        rec["secs"] = round(time.monotonic() - t_total, 3)
        return rec
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)


def print_summary(records: list[dict[str, Any]], elapsed: float, out_path: Path) -> None:
    by_verdict = collections.Counter(r.get("verdict") or "none" for r in records)
    mig_ok = sum(1 for r in records if r.get("migrate_ok"))
    mig_fail = len(records) - mig_ok

    print("\n=== Corpus Diff Summary ===")
    print(f"Rows recorded: {len(records)}  (migrate ok: {mig_ok}, migrate err: {mig_fail})  wall: {elapsed:.1f}s")
    print(f"Output file:   {out_path}")
    print("\nVerdicts:")
    for verdict, count in by_verdict.most_common():
        print(f"  {verdict:<18} {count:>5}")

    # Top failure clusters (anything other than identical / bisimilar)
    clusters: dict[str, list[dict[str, Any]]] = collections.defaultdict(list)
    for r in records:
        v = r.get("verdict")
        if v in ("identical", "bisimilar"):
            continue
        raw_msg = r.get("migrate_err") or r.get("stderr_tail") or str(v)
        cluster_key = f"[{v}] {normalize_cluster_msg(raw_msg)}"
        clusters[cluster_key].append(r)

    if clusters:
        print("\nTop failure / non-identical clusters:")
        ranked = sorted(clusters.items(), key=lambda kv: len(kv[1]), reverse=True)
        for msg, items in ranked[:15]:
            ex = items[0]
            print(f"  {len(items):>4}x  {msg}")
            print(f"        e.g. {ex['repository']} :: {ex['module']} ({ex['configuration']})")


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(
        description="Run `spock migrate` + `spock diff` on the TLA+ corpus and record JSONL results."
    )
    ap.add_argument("--binary", required=True, help="Path to `spock` binary")
    ap.add_argument("--corpus", default=str(DEFAULT_CORPUS), help=f"Path to corpus.tsv (default: {DEFAULT_CORPUS})")
    ap.add_argument("--repos-dir", default=str(DEFAULT_REPOS_DIR), help=f"Cache dir for git checkouts (default: {DEFAULT_REPOS_DIR})")
    ap.add_argument("--out", default=str(DEFAULT_OUT), help=f"Output JSONL path (default: {DEFAULT_OUT})")
    ap.add_argument("--limit", type=int, default=None, help="Process at most N rows")
    ap.add_argument("--filter", default=None, help="Filter rows where repo/module/cfg contains SUBSTR (case-insensitive)")
    ap.add_argument("--workers", type=int, default=4, help="Parallel worker threads (default: 4)")
    ap.add_argument("--max-states", type=int, default=None, help="Pass `--max-states N` to `spock diff`")
    ap.add_argument("--depth", type=int, default=None, help="Pass `--depth K` to `spock diff`")
    ap.add_argument("--resume", action="store_true", help="Skip rows already present in `--out` and append")
    ap.add_argument("--git-timeout", type=float, default=300.0, help="Git fetch timeout seconds (default: 300)")
    ap.add_argument("--migrate-timeout", type=float, default=120.0, help="Per-row migrate timeout seconds (default: 120)")
    ap.add_argument("--diff-timeout", type=float, default=120.0, help="Per-row diff timeout seconds (default: 120)")
    args = ap.parse_args(argv)

    corpus_path = Path(args.corpus).expanduser().resolve()
    repos_dir = Path(args.repos_dir).expanduser().resolve()
    out_path = Path(args.out).expanduser().resolve()

    if not corpus_path.is_file():
        print(f"error: corpus file not found: {corpus_path}", file=sys.stderr)
        return 2

    repos_dir.mkdir(parents=True, exist_ok=True)
    out_path.parent.mkdir(parents=True, exist_ok=True)

    diff_supported, probe_reason = probe_diff_support(args.binary)
    if not diff_supported:
        print(
            f"[info] `{args.binary}` has no `diff` subcommand ({probe_reason}); "
            "migrated rows will record verdict=`unsupported` cleanly.",
            flush=True,
        )

    with corpus_path.open("r", encoding="utf-8", newline="") as f:
        rows = list(csv.DictReader(f, delimiter="\t"))

    if args.filter:
        sub = args.filter.lower()
        rows = [
            r for r in rows
            if sub in r["repository"].lower()
            or sub in r["module"].lower()
            or sub in r["configuration"].lower()
        ]

    done_keys: set[str] = set()
    existing_records: list[dict[str, Any]] = []
    if args.resume and out_path.is_file():
        with out_path.open("r", encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line:
                    continue
                try:
                    rec = json.loads(line)
                    k = rec.get("key")
                    if k:
                        done_keys.add(k)
                    existing_records.append(rec)
                except json.JSONDecodeError:
                    pass

    todo = [r for r in rows if row_key(r) not in done_keys]
    if args.limit is not None:
        todo = todo[: args.limit]

    print(
        f"Corpus: {len(rows)} matching rows, {len(done_keys)} resumed/done, {len(todo)} to run "
        f"(workers={args.workers}, binary={args.binary})",
        flush=True,
    )

    community_modules = discover_community_modules(corpus_path.parent)
    write_lock = threading.Lock()
    new_records: list[dict[str, Any]] = []
    t_start = time.monotonic()

    mode = "a" if args.resume else "w"
    with out_path.open(mode, encoding="utf-8") as out_f:
        with ThreadPoolExecutor(max_workers=max(1, args.workers)) as pool:
            futs = [
                pool.submit(
                    process_row,
                    row,
                    binary=args.binary,
                    diff_supported=diff_supported,
                    repos_dir=repos_dir,
                    community_modules=community_modules,
                    max_states=args.max_states,
                    depth=args.depth,
                    git_timeout=args.git_timeout,
                    migrate_timeout=args.migrate_timeout,
                    diff_timeout=args.diff_timeout,
                )
                for row in todo
            ]
            done_count = 0
            for fut in as_completed(futs):
                rec = fut.result()
                with write_lock:
                    out_f.write(json.dumps(rec, separators=(",", ":")) + "\n")
                    out_f.flush()
                    new_records.append(rec)
                    done_count += 1
                    print(
                        f"[{done_count}/{len(todo)}] {rec['repository']} :: {rec['module']} "
                        f"({Path(rec['configuration']).name}) -> "
                        f"mig={'ok' if rec['migrate_ok'] else 'err'} verdict={rec['verdict']} ({rec['secs']:.2f}s)",
                        flush=True,
                    )

    all_records = existing_records + new_records if args.resume else new_records
    print_summary(all_records, time.monotonic() - t_start, out_path)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
