"""Supply the pinned sTLA+ inputs or an explicit upstream Git checkout."""

import hashlib
import io
import re
import subprocess
import tarfile
import tempfile
from contextlib import contextmanager
from pathlib import Path


REVISION = "a610e1d4e7740d89213ead9ecfcbe8edff2cb1c6"
SHA256 = "5faf7bc59a5240a9490dbebee7984a3ea0d0d4a6519bdd7d2c0f561ad18293c4"
ARCHIVE = Path(__file__).with_name("fixtures.tar.xz")
INPUT = re.compile(
    r"tests/(?:(?:spec|compare/lines|lang/deep)/(?:[\w-]+/)*[\w-]+\.(?:tla|cfg)"
    r"|compare/lines/lines\.txt|compare/cases/[\w-]+\.txt)",
    re.ASCII,
)


def _unpack(data: bytes, root: Path):
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:xz") as archive:
        # git archive puts the commit ID in its global PAX header.
        if archive.pax_headers.get("comment") != REVISION:
            raise ValueError("unexpected sTLA+ archive revision")
        for entry in archive:
            if entry.isdir():
                continue
            if not entry.isfile() or not INPUT.fullmatch(entry.name):
                raise ValueError(f"invalid sTLA+ input {entry.name!r}")
            # Only copy file contents. Never restore archive links, permissions
            # or directory entries. Reject duplicate files, even on macOS.
            path = root / entry.name
            path.parent.mkdir(parents=True, exist_ok=True)
            with archive.extractfile(entry) as src, path.open("xb") as out:
                out.write(src.read())


@contextmanager
def source(checkout: Path | None = None):
    """Keep the private snapshot alive through discovery and all worker runs."""
    if checkout is not None:
        revision = subprocess.check_output(
            ["git", "-C", checkout, "rev-parse", "HEAD"], text=True
        ).strip()
        yield checkout, revision
        return

    data = ARCHIVE.read_bytes()
    if hashlib.sha256(data).hexdigest() != SHA256:
        raise ValueError("sTLA+ fixture archive SHA-256 mismatch")
    with tempfile.TemporaryDirectory(prefix="spock-stla-") as tmp:
        root = Path(tmp)
        _unpack(data, root)
        yield root, REVISION
