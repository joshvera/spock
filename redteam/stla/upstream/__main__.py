"""Compare the bundled fixture paths and contents with a committed sTLA+ tree."""

import argparse
import subprocess
from pathlib import Path

from . import source


def differences(repo: Path, revision: str, root: Path):
    # Discover inputs across tests/, independently of the snapshot allowlist.
    # A future spec in a new subdirectory must show up here.
    tree = subprocess.check_output(
        ["git", "-C", repo, "ls-tree", "-rz", "--full-tree", revision, "--", "tests"]
    )
    expected = {}
    for record in tree.split(b"\0"):
        if not record:
            continue
        meta, name = record.decode().split("\t", 1)
        if name.endswith((".tla", ".cfg")) or (
            name.startswith("tests/compare/") and name.endswith(".txt")
        ):
            mode, kind, oid = meta.split()
            if kind != "blob" or not mode.startswith("100"):
                raise ValueError(f"expected a regular fixture at {name!r}")
            expected[name] = oid

    # The loader admits only simple ASCII file names. Hash unfiltered bytes
    # with the upstream repository's object format, even on a dirty checkout.
    paths = sorted(path for path in root.rglob("*") if path.is_file())
    blobs = subprocess.check_output(
        ["git", "-C", repo, "hash-object", "--no-filters", "--stdin-paths"],
        input="".join(f"{path.resolve()}\n" for path in paths),
        text=True,
    ).splitlines()
    actual = {
        path.relative_to(root).as_posix(): oid
        for path, oid in zip(paths, blobs, strict=True)
    }
    for name in sorted(expected.keys() | actual.keys()):
        if name not in actual:
            yield f"missing from snapshot: {name}"
        elif name not in expected:
            yield f"absent upstream: {name}"
        elif actual[name] != expected[name]:
            yield f"content differs: {name}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", type=Path, help="Local sTLA+ Git repository")
    parser.add_argument("ref", nargs="?", default="HEAD", help="Upstream commit or ref")
    args = parser.parse_args()
    revision = subprocess.check_output(
        ["git", "-C", args.repo, "rev-parse", "--verify", "--end-of-options", args.ref + "^{commit}"],
        text=True,
    ).strip()
    with source() as (root, pinned):
        print(f"Bundled {pinned}, upstream {revision}")
        changes = list(differences(args.repo, revision, root))
        if changes:
            raise SystemExit("\n".join(changes))
        print("All test modules, configurations and comparison inputs match.")


if __name__ == "__main__":
    main()
