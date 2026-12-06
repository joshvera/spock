#!/usr/bin/env python3
"""Compile `spock types` output for every model of every spec in a corpus.

For each model it runs `spock types --lang rust --lanes`, `spock types` (TypeScript
declarations) and `spock types --driver --lanes` (TypeScript with the driver and RFD0019's
lanes, a superset of `--driver` alone). All three must refuse the same models,
with the spec-error exit code (150) and a message, never a crash. What they generate must
compile: the Rust as modules of one scratch crate (`cargo check`), the TypeScript with
`tsc --strict --noEmit`.

    redteam/codegen/compile_corpus.py --spock target/release/spock --tsc tsc specs examples

Exits nonzero when anything fails, and prints which model and why.
"""

import argparse
import pathlib
import re
import subprocess
import sys
import tempfile

SPEC_ERROR = 150
MODEL = re.compile(r"^model\s+([A-Za-z_][A-Za-z0-9_]*)", re.M)

CARGO_TOML = """[package]
name = "spock-codegen-corpus"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"

[workspace]
"""


def models(spec):
    return MODEL.findall(spec.read_text())


def generate(spock, spec, model, lang):
    args = [spock, "types", "--model", model]
    args += {"rust": ["--lang", "rust", "--lanes"], "ts": [], "ts-driver": ["--driver", "--lanes"]}[lang]
    return subprocess.run(args + [str(spec)], capture_output=True, text=True)


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--spock", required=True, help="the spock binary")
    p.add_argument("--tsc", help="the TypeScript compiler; without it TypeScript isn't compiled")
    p.add_argument("--out", help="where to write the scratch crate and files (default: a temp dir)")
    p.add_argument("roots", nargs="+", help="spec files or directories of them")
    a = p.parse_args()

    specs = []
    for root in map(pathlib.Path, a.roots):
        specs += sorted(root.rglob("*.spock")) if root.is_dir() else [root]
    out = pathlib.Path(a.out or tempfile.mkdtemp(prefix="spock-codegen-"))
    (out / "src").mkdir(parents=True, exist_ok=True)
    (out / "ts").mkdir(parents=True, exist_ok=True)

    failures, mods, ts_files, refused, generated = [], [], [], {}, 0
    for spec in specs:
        for model in models(spec):
            where = f"{spec} --model {model}"
            runs = {lang: generate(a.spock, spec, model, lang) for lang in ("rust", "ts", "ts-driver")}
            codes = {lang: r.returncode for lang, r in runs.items()}
            if set(codes.values()) - {0, SPEC_ERROR}:
                failures.append(f"{where}: exit codes {codes}: {runs['rust'].stderr.strip()[:400]}")
                continue
            if len(set(codes.values())) > 1:
                why = "; ".join(f"{l}: {r.stderr.strip()[:200]}" for l, r in runs.items() if r.returncode)
                failures.append(f"{where}: the languages disagree on refusing it {codes}: {why}")
                continue
            if codes["rust"] == SPEC_ERROR:
                why = runs["rust"].stderr.strip().splitlines()
                key = why[0].split(": ", 2)[-1] if why else "(no message)"
                if not why:
                    failures.append(f"{where}: refused with no message")
                refused[key] = refused.get(key, 0) + 1
                continue
            generated += 1
            name = f"m{len(mods)}"
            (out / "src" / f"{name}.rs").write_text(runs["rust"].stdout)
            mods.append((name, where))
            (out / "ts" / f"{name}.ts").write_text(runs["ts"].stdout)
            (out / "ts" / f"{name}_driver.ts").write_text(runs["ts-driver"].stdout)
            ts_files += [f"{name}.ts", f"{name}_driver.ts"]

    (out / "Cargo.toml").write_text(CARGO_TOML)
    (out / "src" / "lib.rs").write_text(
        "".join(f"// {where}\npub mod {name};\n" for name, where in mods)
    )
    print(f"{generated} models generated, {sum(refused.values())} refused:")
    for why, n in sorted(refused.items(), key=lambda kv: -kv[1]):
        print(f"  {n:4}  {why}")

    if mods:
        r = subprocess.run(["cargo", "check", "--quiet", "--message-format=short"],
                           cwd=out, capture_output=True, text=True)
        if r.returncode:
            names = dict(mods)
            for line in r.stderr.splitlines():
                m = re.match(r"src/(m\d+)\.rs:", line)
                if m and ("error" in line):
                    failures.append(f"{names.get(m.group(1), m.group(1))}: rust: {line}")
            if not any(": rust: " in f for f in failures):
                failures.append(f"cargo check failed:\n{r.stderr[-2000:]}")
        else:
            print(f"rust: {len(mods)} modules compile")
    if a.tsc and ts_files:
        r = subprocess.run([a.tsc, "--strict", "--noEmit", "--skipLibCheck", "--target", "es2022",
                            "--module", "es2022", *ts_files],
                           cwd=out / "ts", capture_output=True, text=True)
        if r.returncode:
            names = dict(mods)
            for line in (r.stdout + r.stderr).splitlines():
                m = re.match(r"(m\d+)(_driver)?\.ts\(", line)
                if m:
                    failures.append(f"{names.get(m.group(1), m.group(1))}: ts: {line}")
            if not any(": ts: " in f for f in failures):
                failures.append(f"tsc failed:\n{(r.stdout + r.stderr)[-2000:]}")
        else:
            print(f"ts: {len(ts_files)} files compile")

    for f in failures:
        print(f"FAIL {f}")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
