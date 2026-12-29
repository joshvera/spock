"""Immutable inputs for the industry differential test. No upstream code is run."""
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re
from urllib.parse import quote
from urllib.request import urlopen
from zipfile import ZipFile

from runner import key, relative

BASE = Path(__file__).resolve().parent


def read_manifest():
    return json.loads((BASE / "models.json").read_text())


def cases(manifest):
    seen = set()
    for project, item in manifest.items():
        if not re.fullmatch(r"[\w.-]+/[\w.-]+", project) or not re.fullmatch(
            "[0-9a-f]{40}", item["revision"]
        ):
            raise ValueError(project)
        relative(project)
        for row in item["cases"]:
            names = [row["config"], *item["groups"][row["group"]]]
            files = {n: item["files"][n] for n in names}
            if len({relative(n).name for n in names}) != len(names) or row["module"] not in files:
                raise ValueError(f"bad file group: {row}")
            case = dict(project=project, module=row["module"], config=row["config"], files=files)
            ident = key(case)
            if ident in seen:
                raise ValueError(f"duplicate case {ident}")
            seen.add(ident)
            yield case


def stage(manifest, selected, root, *, sources=None, fetch=False):
    """Write only allowlisted, digest-verified inputs beneath a private fresh root."""
    needed = {(c["project"], f) for c in selected for f in c["files"]}
    with ZipFile(BASE / "fixtures.zip") as archive:
        for project, name in sorted(needed):
            item = manifest[project]
            path = relative(project) / relative(name)
            if item["vendored"]:
                data = archive.read(str(path))
            elif sources is not None and (sources / path).is_file():
                data = (sources / path).read_bytes()
            elif fetch:
                url = (
                    f"https://raw.githubusercontent.com/{project}/"
                    f"{item['revision']}/{quote(name)}"
                )
                with urlopen(url, timeout=60) as stream:
                    data = stream.read(16 * 1024 * 1024)
            else:
                raise FileNotFoundError(f"{path} needs --sources or --fetch")
            if sha256(data).hexdigest() != item["files"][name]:
                raise ValueError(f"source mismatch for {path}")
            dest = root / path
            dest.parent.mkdir(parents=True, exist_ok=True)
            with dest.open("xb") as out:
                out.write(data)


def verify():
    manifest = read_manifest()
    counts = Counter(m["vendored"] for m in manifest.values())
    rows = list(cases(manifest))
    expected = {
        str(relative(project) / relative(n)): digest
        for project, item in manifest.items() if item["vendored"]
        for n, digest in item["files"].items()
    }
    with ZipFile(BASE / "fixtures.zip") as archive:
        if sorted(archive.namelist()) != sorted(expected):
            raise ValueError("unexpected fixture archive contents")
        for name, digest in expected.items():
            if sha256(archive.read(name)).hexdigest() != digest:
                raise ValueError(name)
    offline = sum(manifest[row["project"]]["vendored"] for row in rows)
    print(f"{len(manifest)} projects ({counts[True]} vendored), {len(rows)} pairs ({offline} offline)")


if __name__ == "__main__":
    verify()
