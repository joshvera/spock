"""Run Spock migration and model checking on the upstream sTLA+ input corpus."""

import argparse
import concurrent.futures
import hashlib
import json
import multiprocessing
import os
import shutil
import signal
import subprocess
import tempfile
from pathlib import Path

from compare import summarize
from upstream import SHA256, source


def discover(root):
    for config in sorted((root / "tests").rglob("*.cfg")):
        module = config.with_suffix(".tla")
        if not module.is_file():
            if config.parent.name == "lines" and config.stem in ("Live", "Bad"):
                module = config.with_name("M.tla")
            elif config.name == "CrewMC5.cfg":
                module = config.with_name("CrewMC.tla")
        yield {
            "id": str(config.relative_to(root)),
            "module": str(module),
            "config": str(config),
            "args": [],
            "excluded": None if module.is_file() else "missing-module",
        }


def run(cmd, work, log, seconds, is_spock):
    with log.open("wb") as out:
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(work),
            "TMPDIR": str(work),
            "SPOCK_CACHE_DIR": str(work / "cache"),
            "LC_ALL": "C.UTF-8",
        }
        limits = ["prlimit", "--core=0", "--fsize=4194304"]
        if is_spock:
            # sTLA+ reserves a large virtual heap. Bound its heap via -Xmx.
            limits.append("--as=2147483648")
        with subprocess.Popen(
            [*limits, "--", *cmd],
            cwd=work,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=out,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        ) as proc:
            try:
                return proc.wait(timeout=seconds)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()
                return 124


def probe(job):
    options, case = job
    row = {"id": case["id"], "excluded": case["excluded"]}
    if row["excluded"]:
        return row
    module, config = Path(case["module"]), Path(case["config"])
    key = hashlib.sha256(case["id"].encode()).hexdigest()[:20]
    folder = options.output / key
    folder.mkdir()
    row["logs"] = key
    # A verdict alone does not identify the configured obligation or
    # establish how to decode model values in a counterexample.
    shutil.copyfile(module, folder / "input.tla")
    shutil.copyfile(config, folder / "input.cfg")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        if options.suite == "cases":
            # Compare.java fixtures may include additional modules and data files.
            shutil.copytree(module.parent, work, dirs_exist_ok=True)
        else:
            for src in (module, config, *options.dependencies.get(module.parent, [])):
                shutil.copyfile(src, work / src.name)
        row["migrate"] = run(
            [
                options.migrator or options.spock,
                "migrate",
                module.name,
                config.name,
                "--model",
                "probe",
                "-o",
                "probe.spock",
            ],
            work,
            folder / "migrate.log",
            options.seconds,
            True,
        )
        if row["migrate"] == 0 and (work / "probe.spock").is_file():
            shutil.copyfile(work / "probe.spock", folder / "probe.spock")
            row["check"] = run(
                [
                    options.spock,
                    "check",
                    "--json",
                    # Each case has a private HOME. Auto GPU discovery would
                    # start a detached daemon per fixture on CUDA hosts.
                    "--no-gpu",
                    "--no-cache",
                    "--no-config",
                    "--ignore-expect",
                    "--exact",
                    "--workers",
                    "1",
                    "--max-distinct",
                    "200000",
                    "probe.spock",
                ],
                work,
                folder / "check.log",
                options.seconds,
                True,
            )
        if "reference" in case:
            row["stla"], log = case["reference"]
            (folder / "stla.log").write_bytes(log)
            return row
        row["stla"] = run(
            [
                options.stla,
                "-Xmx256m",
                "-Xss16m",
                "tlc",
                "-workers",
                "1",
                "-fp",
                "1",
                "-seed",
                "1",
                "-noTE",
                *case["args"],
                "-config",
                config.name,
                module.name,
            ],
            work,
            folder / "stla.log",
            options.seconds,
            False,
        )
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--upstream",
        type=lambda s: Path(s).resolve(),
        help="Use a local sTLA+ Git checkout instead of the bundled fixtures",
    )
    reference = parser.add_mutually_exclusive_group(required=True)
    reference.add_argument("--stla", type=lambda s: Path(s).resolve())
    reference.add_argument(
        "--regressions", action="store_true",
        help="Check previously matched models against the bundled reference logs",
    )
    for key in ["spock", "output"]:
        parser.add_argument("--" + key, type=lambda s: Path(s).resolve(), required=True)
    parser.add_argument(
        "--migrator",
        type=lambda s: Path(s).resolve(),
        help="Override the CLI for import only",
    )
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("--seconds", type=int, default=10)
    parser.add_argument("--suite", choices=["files", "cases"], default="files")
    options = parser.parse_args()
    if options.jobs < 1 or options.seconds < 1:
        parser.error("jobs and seconds must be positive")
    if not shutil.which("prlimit"):
        parser.error("Linux prlimit is required")
    if options.regressions and options.upstream:
        parser.error("the offline oracles require the bundled fixtures")
    options.snapshot_sha256 = SHA256 if options.upstream is None else None
    with source(options.upstream) as (root, revision):
        options.upstream = root
        run_suite(options, revision)


def run_suite(options, revision):
    options.output.mkdir(parents=True)
    if options.suite == "files":
        items = list(discover(options.upstream))
        options.dependencies = {}
        for src in (options.upstream / "tests").rglob("*.tla"):
            if not src.with_suffix(".cfg").is_file():
                options.dependencies.setdefault(src.parent, []).append(src)
    else:
        from cases import materialize

        items = materialize(options.upstream, options.output / "fixtures")
    if not items or len(items) != len({item["id"] for item in items}):
        raise ValueError("empty or ambiguous case selection")
    if options.regressions:
        from regressions import select, verify

        items, expected, stla = select(options.suite, items)
    ids = [item["id"] for item in items]
    manifest = {
        "ids": ids,
        "seconds": options.seconds,
        "jobs": options.jobs,
        "suite": options.suite,
        "upstream_revision": revision,
        "snapshot_sha256": options.snapshot_sha256,
    }
    binaries = {"spock": options.spock, "migrator": options.migrator or options.spock}
    if options.regressions:
        manifest.update(stla=stla, regressions=True)
    else:
        binaries["stla"] = options.stla
    for label, path in binaries.items():
        with path.open("rb") as binary:
            manifest[label] = hashlib.file_digest(binary, "sha256").hexdigest()
    (options.output / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"{len(items)} fixtures", flush=True)
    with (
        concurrent.futures.ProcessPoolExecutor(
            options.jobs, mp_context=multiprocessing.get_context("fork")
        ) as pool,
        (options.output / "runs.jsonl").open("w") as log,
    ):
        futures = [pool.submit(probe, (options, case)) for case in items]
        for f in concurrent.futures.as_completed(futures):
            print(json.dumps(f.result()), file=log, flush=True)

    print(summarize(options.output))
    if options.regressions:
        verify(options.output, expected)
        if options.suite == "cases":
            from printed_values import verify_prints

            count = verify_prints(options.output, options.spock, options.seconds, run)
            print(f"{count} PrintT values matched")


if __name__ == "__main__":
    main()
