"""Compare Spock with sTLA+ on the pinned external models, offline on Linux."""

import argparse
import csv
import hashlib
import json
import os
import re
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
from zipfile import ZipFile

if __package__:
    from . import inventory
else:
    import inventory

sys.path.insert(0, str(inventory.HERE.parent))
from industry.compare import classify
from industry.runner import relative

TLAPM = "b02ff33d8259c8925ffceb8f7b5a16f73043ce7d"
MODULES = "60d010f11a2711cd9848d52add7cee0493e235e6b67f00b078c594626cf48eb8"
CDOT = "-Dtlc2.tool.impl.Tool.cdot=true"
BASE = ["-workers", "1", "-fp", "0", "-seed", "1", "-lncheck", "final"]
MODES = {"exhaustive": [], "simulate": ["-simulate", "num=100"], "generate": ["-generate"]}
SECONDS = {"migrate": 6, "check": 8, "stla": 10}


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def mode(row):
    """Accept only the command shapes returned by the pinned selector."""
    if not re.fullmatch(r"(?:tlc_test-model_|ex_)[A-Za-z0-9_.-]+", row["id"]):
        raise ValueError("invalid case ID")
    if row["options"] not in ("", CDOT):
        raise ValueError("unknown JVM option")
    root, module, cfg = (relative(row[key]) for key in ("root", "module", "config"))
    if (not module.parent.is_relative_to(root) or cfg.parent != module.parent
            or module.suffix != ".tla" or cfg.suffix != ".cfg"):
        raise ValueError("invalid model paths")
    if row["suite"] == "test-model.tlc":
        if cfg != module.with_suffix(".cfg") or not root.is_relative_to(inventory.TEST_MODEL):
            raise ValueError("invalid TLC input")
        suffix = [module.stem]
    elif row["suite"] == "Examples" and root.is_relative_to("specifications"):
        suffix = ["-config", cfg.name, module.name]
    else:
        raise ValueError("invalid suite or root")
    for name, extra in MODES.items():
        if row["args"].split() == BASE + extra + suffix:
            return name
    raise ValueError("unknown TLC arguments")


def verify_inputs(opts):
    """Check all inputs even for a filtered run. Never follow links while copying."""
    inventory.require_checkout(opts.deps / "tlapm", TLAPM, "library")
    if digest(opts.deps / "community/modules.jar") != MODULES:
        raise ValueError("CommunityModules digest mismatch")
    lines = inventory.select(opts.stla, opts.tlaplus, opts.examples)
    rows, _ = inventory.inventory(lines, opts.tlaplus, opts.examples)
    inventory.verify(rows)
    for tree in (opts.tlaplus / inventory.TEST_MODEL, opts.examples / "specifications",
                 opts.deps / "tlapm/library"):
        if opts.output.resolve().is_relative_to(tree) or Path(tempfile.gettempdir()).is_relative_to(tree):
            raise ValueError(f"keep output and temporary directories outside {tree}")
        if tree.resolve(strict=True) != tree or any(p.is_symlink() for p in tree.rglob("*")):
            raise ValueError(f"unexpected symlink under {tree}")
    cases = list(csv.DictReader(rows, delimiter="\t"))
    for row in cases:
        row["mode"] = mode(row)
    if opts.id:
        cases = [row for row in cases if row["id"] in opts.id]
        if len(cases) != len(opts.id):
            raise ValueError("unknown or duplicate case ID")
    return cases


def missing_module(log):
    # Only resolve plain module names from a missing-source diagnostic.
    match = re.search(
        r"^error: (?:.*: (?:EXTENDS|INSTANCE)|\w+(?:!\w+)* imports) "
        r"(\w+): \1\.tla: No such file or directory",
        log, re.MULTILINE | re.ASCII,
    )
    return match[1] + ".tla" if match else None


def library_module(deps, name):
    if not re.fullmatch(r"\w+\.tla", name, re.ASCII):
        raise ValueError("invalid module name")
    path = deps / "tlapm/library" / name
    if path.is_file():
        return path.read_bytes()
    with ZipFile(deps / "community/modules.jar") as modules:
        if name in modules.namelist():
            return modules.read(name)
    return None


def command(opts, row, stage, tmp):
    """Only a fresh scratch tree is writable. No environment or network is inherited."""
    reference = stage == "stla"
    exe = opts.reference if reference else opts.spock
    where = Path("/tmp")
    binds = []
    module = Path(row["module"])
    cfg = Path(row["config"])
    if stage != "check":
        root = Path(row["root"])
        source = (opts.tlaplus if row["suite"] == "test-model.tlc" else opts.examples) / root
        subdir = module.parent.relative_to(root)
        if reference:
            # TLC can create states and traces relative to the nested model.
            shutil.copytree(source, tmp / "model", symlinks=True)
            where = where / "model" / subdir
            binds = ["--ro-bind", opts.deps / "community/modules.jar", "/modules.jar",
                     "--ro-bind", opts.deps / "tlapm/library", "/library"]
        else:
            # Spock resolves imports beside the module. Only supply
            # missing library sources from the same pinned inputs as TLC.
            if row.get("libraries"):
                source = shutil.copytree(source, tmp / "model")
                for name in row["libraries"]:
                    data = library_module(opts.deps, name)
                    with (source / subdir / name).open("xb") as output:
                        output.write(data)
            binds = ["--ro-bind", source, "/source"]
            where = Path("/source") / subdir
    if reference:
        if mode(row) != "exhaustive":
            raise ValueError("non-exhaustive reference")
        args = ["-Xmx768m", "-cp", "/modules.jar", *([CDOT] if row["options"] else []),
                "-DTLA-Library=/library", "tlc", "-noTE", *row["args"].split()]
    elif stage == "migrate":
        args = ["migrate", module.name, cfg.name, "--model", "probe", "-o", "/tmp/probe.spock"]
    elif stage == "check":
        args = ["check", "probe.spock", "--exact", "--ignore-expect", "--workers", "1",
                "--no-cache", "--no-config", "--max-memory", "1G", "--json"]
    else:
        raise ValueError("unknown stage")
    return [
        "prlimit", "--core=0", "--stack=33554432", "--fsize=16777216",
        f"--as={(4 if reference else 2) << 30}", f"--cpu={SECONDS[stage] + 2}",
        "--", "bwrap", "--unshare-all", "--die-with-parent",
        "--ro-bind", "/usr", "/usr", "--ro-bind", "/lib", "/lib",
        "--ro-bind", "/lib64", "/lib64", "--proc", "/proc", "--dev", "/dev",
        "--ro-bind", exe, "/bin/tool", "--bind", tmp, "/tmp", *binds,
        "--chdir", where, "--clearenv", "--setenv", "HOME", "/tmp",
        "--setenv", "PATH", "/usr/bin:/bin", "--setenv", "LC_ALL", "C.UTF-8",
        "--setenv", "SPOCK_CACHE_DIR", "/tmp/cache", "/bin/tool", *args,
    ]


def run_stage(opts, row, stage, folder, code=None):
    path = folder / f"{stage}.log"
    with tempfile.TemporaryDirectory() as scratch, path.open("xb") as log:
        tmp = Path(scratch)
        generated = tmp / "probe.spock"
        if stage == "check":
            generated.write_text(code, encoding="utf-8")
        cmd = command(opts, row, stage, tmp)
        start = time.monotonic_ns()
        with subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                              start_new_session=True) as process:
            try:
                fd = os.pidfd_open(process.pid)
                try:
                    ready, _, _ = select.select([fd], [], [], SECONDS[stage])
                finally:
                    os.close(fd)
                if ready:
                    status = process.wait()
                else:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
                    status = 124
            except BaseException:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGKILL)
                raise
        ns = time.monotonic_ns() - start
        if stage == "migrate" and status == 0 and generated.is_file() and not generated.is_symlink():
            code = generated.read_text(encoding="utf-8")
    text = path.read_text(encoding="utf-8", errors="replace")
    if text.startswith(("bwrap:", "prlimit:")):
        raise RuntimeError(text[:400])
    return status, ns, text, code


def run_one(opts, row):
    result = {**row, "eligible": False}
    if row["mode"] != "exhaustive":
        return dict(result, status="excluded-" + row["mode"])
    folder = opts.output / row["id"]
    folder.mkdir()
    result["logs"] = folder.name
    logs = {}
    code = None
    for stage in ("migrate", "check", "stla"):
        if stage == "check" and not code:
            continue
        rc, ns, logs[stage], code = run_stage(opts, row, stage, folder, code)
        if stage == "migrate":
            libraries = []
            while rc == 1 and (name := missing_module(logs[stage])):
                if name in libraries or library_module(opts.deps, name) is None:
                    break
                (folder / "migrate.log").rename(folder / f"missing-{name}.log")
                libraries.append(name)
                rc, elapsed, logs[stage], code = run_stage(
                    opts, dict(row, libraries=libraries), stage, folder
                )
                ns += elapsed
            if libraries:
                result["libraries"] = libraries
        result[stage] = rc
        result[stage + "_ns"] = ns
        if stage == "migrate" and code:
            (folder / "probe.spock").write_text(code, encoding="utf-8")
    if not code:
        if result["migrate"] < 0 or result["migrate"] == 124:
            return dict(result, status="import-incomplete")
        if re.search(r"^typecheck errors \(\d+\):", logs["migrate"], re.MULTILINE):
            return dict(result, status="import-typecheck")
        return dict(result, status="import-failed")
    root = opts.tlaplus if row["suite"] == "test-model.tlc" else opts.examples
    result.update(classify(
        result["stla"], logs["stla"], result["check"], logs["check"],
        migration=logs["migrate"], code=code,
        source=(root / row["module"]).read_text(encoding="utf-8", errors="replace"),
        config=(root / row["config"]).read_text(encoding="utf-8", errors="replace"),
    ))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("spock", "reference", "stla", "tlaplus", "examples", "deps"):
        parser.add_argument("--" + name, type=lambda s: Path(s).resolve(strict=True), required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--id", action="append", help="exact case ID, repeatable")
    parser.add_argument("--jobs", type=int, default=1, help="concurrent configurations")
    opts = parser.parse_args()
    if opts.jobs < 1:
        parser.error("expected a positive job count")
    for exe in (opts.spock, opts.reference):
        if not exe.is_file() or not os.access(exe, os.X_OK):
            parser.error(f"expected executable: {exe}")
    for util in ("prlimit", "bwrap"):
        if not shutil.which(util):
            parser.error(f"required Linux tool missing: {util}")
    cases = verify_inputs(opts)
    opts.output.mkdir(parents=True)
    metadata = dict(
        spock=digest(opts.spock), reference=digest(opts.reference),
        selector=inventory.STLA, tlaplus=inventory.TLAPLUS, examples=inventory.EXAMPLES,
        modules=MODULES, tlapm=TLAPM, inventory=digest(inventory.MANIFEST),
        count=len(cases), jobs=opts.jobs, seconds=SECONDS,
    )
    (opts.output / "run.json").write_text(json.dumps(metadata, indent=2) + "\n")
    counts = Counter()
    with (opts.output / "results.jsonl").open("x") as report, ThreadPoolExecutor(opts.jobs) as pool:
        tasks = [pool.submit(run_one, opts, row) for row in cases]
        for index, task in enumerate(as_completed(tasks), 1):
            result = task.result()
            print(json.dumps(result), file=report, flush=True)
            counts[result["status"]] += 1
            if index % 25 == 0 or index == len(cases):
                print(index, dict(counts), flush=True)


if __name__ == "__main__":
    main()
