"""Check the external model inventory with sTLA+'s pinned Compare.java selectors."""

import argparse
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
MANIFEST = HERE / "models.tsv"
STLA = "a610e1d4e7740d89213ead9ecfcbe8edff2cb1c6"
TLAPLUS = "7c00e6c4f31e587b17fdd8a9a619ddd150d2bd6e"
EXAMPLES = "59fd4c8af32d7e4d6787a5547a8955a0e0aa893e"
TEST_MODEL = "tlatools/org.lamport.tlatools/test-model"
HEADER = "suite\tid\troot\tmodule\tconfig\toptions\targs"


def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args], text=True)


def require_checkout(repo, expected, folder):
    if git(repo, "rev-parse", "HEAD").strip() != expected:
        raise ValueError(f"{repo}: expected revision {expected}")
    status = git(repo, "status", "--porcelain", "--ignored", "-uall", "--", folder)
    if status:
        raise ValueError(f"expected clean inputs in {repo / folder}: {status.splitlines()[0]}")


def select(stla, tlaplus, examples):
    """Read the pinned selector from Git and compile it outside every checkout."""
    require_checkout(tlaplus, TLAPLUS, TEST_MODEL)
    require_checkout(examples, EXAMPLES, "specifications")
    with tempfile.TemporaryDirectory() as tmp:
        selector = Path(tmp) / "Compare.java"
        selector.write_text(
            git(stla, "show", f"{STLA}:tests/compare/Compare.java"), encoding="utf-8"
        )
        subprocess.run(
            ["javac", "-proc:none", "-encoding", "UTF-8", "-d", tmp, selector, HERE / "Selection.java"],
            check=True,
            cwd=tmp,
        )
        return subprocess.check_output(
            ["java", "-cp", tmp, "Selection", tlaplus / TEST_MODEL, examples],
            cwd=tmp,
            text=True,
        ).splitlines()


def inventory(lines, tlaplus, examples):
    """Retain the copy root as well as the working directory of nested models."""
    rows = [HEADER]
    tables = {"test-model.tlc": [], "Examples": []}
    names = set()
    for line in lines:
        name, root, wd, main, options, raw = line.split("\t")
        if not name or name in names or main != "tlc2.TLC":
            raise ValueError(f"unexpected command or duplicate model: {line}")
        names.add(name)
        if name.startswith("tlc_test-model_"):
            suite, base = "test-model.tlc", tlaplus
        elif name.startswith("ex_"):
            suite, base = "Examples", examples
        else:
            raise ValueError(f"unrecognized selector: {name}")
        tables[suite].append(line)
        args = raw.split()
        if "-config" in args:
            module = Path(wd) / args[-1]
            config = Path(wd) / args[args.index("-config") + 1]
        else:
            module = Path(wd) / (args[-1] + ".tla")
            config = module.with_suffix(".cfg")
        for path in (module, config):
            if not path.is_file() or not path.resolve().is_relative_to(Path(root).resolve()):
                raise ValueError(f"{name}: missing file or path outside the copy root: {path}")
        paths = [p.relative_to(base).as_posix() for p in (Path(root), module, config)]
        rows.append("\t".join([suite, name, *paths, options, raw]))
    return rows, tables


def verify(rows):
    expected = MANIFEST.read_text(encoding="utf-8").splitlines()
    if rows != expected:
        missing = sorted(set(expected) - set(rows))
        added = sorted(set(rows) - set(expected))
        raise ValueError(
            f"selection differs from {MANIFEST} in content or order "
            f"({len(missing)} missing, {len(added)} new). "
            f"First differences: {missing[:1]} {added[:1]}"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("stla", "tlaplus", "examples"):
        parser.add_argument("--" + key, type=Path, required=True, help="Local Git repository")
    parser.add_argument("--export", type=Path, help="New directory for local Compare.java tables")
    args = parser.parse_args()
    tlaplus, examples = args.tlaplus.resolve(), args.examples.resolve()
    lines = select(args.stla.resolve(), tlaplus, examples)
    rows, tables = inventory(lines, tlaplus, examples)
    verify(rows)
    if args.export:
        args.export.mkdir(parents=True)
    for suite, lines in tables.items():
        print(f"{suite}: {len(lines)} model selections match")
        if args.export:
            path = args.export / f"{suite}.tsv"
            path.write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
