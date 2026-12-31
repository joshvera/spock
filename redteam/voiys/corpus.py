"""Load the pinned voiys inputs. Neither the model checker nor the importer sees a ledger."""

from collections import defaultdict
from hashlib import sha256
from pathlib import Path
import json

REVISION = "bf93a8933c864b8631233b84d83744c3acf5b354"
DIGEST = "dc3011a2cc0a2e190289227b909cae028e530594a1dfc2d3ca32fd8103ff748d"
SPLITS = ("sanity_public", "blind_core", "blind_proofs", "blind_scale", "blind_negative")
LEDGERS = ("tlc_ledger.jsonl", "negative_ledger.jsonl")


def input_hashes(root):
    files = sorted((root / "specs").rglob("*.tla")) + sorted((root / "specs").rglob("*.cfg"))
    files += [root / name for name in ("lib/TLAPS.tla", *LEDGERS, "manifest.tsv")]
    files += sorted(root / "manifests" / f"{name}.tsv" for name in SPLITS)
    index = {}
    for path in files:
        if path.is_symlink() or not path.is_file() or not path.resolve().is_relative_to(root):
            raise ValueError(f"expected a source file in the checkout: {path}")
        index[path.relative_to(root).as_posix()] = sha256(path.read_bytes()).hexdigest()
    data = "".join(f"{value}  {key}\n" for key, value in index.items())
    if sha256(data.encode()).hexdigest() != DIGEST:
        raise ValueError(f"input or ledger mismatch, use voiys/tla-corpus at {REVISION}")
    return index


def manifest(path):
    rows = {}
    for line in path.read_text().splitlines():
        if line.startswith("#"):
            continue
        _, pair, module, config = line.split("\t")
        if pair in rows:
            raise ValueError(f"duplicate {pair} within {path}")
        rows[pair] = (module, config)
    return rows


def merge_suites(suites):
    inputs = {}
    membership = defaultdict(list)
    for split, rows in suites.items():
        for name, pair in rows.items():
            if inputs.setdefault(name, pair) != pair:
                raise ValueError(f"conflicting paths for {name}")
            membership[name].append(split)
    if len(set(inputs.values())) != len(inputs):
        raise ValueError("multiple IDs identify the same input")
    return inputs, membership


def load(root):
    root = root.resolve()
    index = input_hashes(root)
    inputs, membership = merge_suites({
        s: manifest(root / "manifests" / f"{s}.tsv") for s in SPLITS
    })
    positive = manifest(root / "manifest.tsv")
    if positive != {k: v for k, v in inputs.items() if "blind_negative" not in membership[k]}:
        raise ValueError("positive manifest disagrees with split manifests")
    if {cfg for _, cfg in inputs.values()} != {p for p in index if p.endswith(".cfg")}:
        raise ValueError("unaccounted configuration")
    modules = defaultdict(dict)
    for name, checksum in index.items():
        if name.endswith(".tla"):
            modules[Path(name).parent][name] = checksum
    cases = {}
    for name, (module, config) in inputs.items():
        # Preserve helper modules from this bundle and the shared proof library.
        files = dict(modules[Path(module).parent])
        files[config] = index[config]
        files["lib/TLAPS.tla"] = index["lib/TLAPS.tla"]
        cases[name] = dict(project=root.name, module=module, config=config, files=files)
    oracle = {}
    for ledger in LEDGERS:
        for line in (root / ledger).read_text().splitlines():
            row = json.loads(line)
            name = row["pair"]
            if (name in oracle or inputs[name] != (row["tla"], row["cfg"])
                    or (name not in positive) != (row["verdict"] == "Error")
                    or any(index[row[key]] != row[key + "_sha256"] for key in ("tla", "cfg"))):
                raise ValueError(f"inconsistent reference entry for {name}")
            oracle[name] = row
    if set(oracle) != set(cases):
        raise ValueError("missing reference entry")
    return cases, membership, oracle
