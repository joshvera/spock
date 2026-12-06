"""Splits the EWD998 TLC trace fixture into one log per node. Usage: ewd_logs.py OUTDIR [noclock]

With noclock the vector clocks are dropped, so only each log's own order constrains the search."""
import json, os, sys

FIX = os.path.join(os.path.dirname(__file__), "../../../crates/spock/tests/fixtures/ewd998_trace")
out = sys.argv[1]
clocks = not (len(sys.argv) > 2 and sys.argv[2] == "noclock")
# decode.py's line() maps a TLC packet to a spock trace line; its tail reads stdin, so skip it.
ns = {}
exec(open(os.path.join(FIX, "decode.py")).read().split("for raw in")[0], ns)
logs = {}
for raw in open(os.path.join(FIX, "tlc/ordered.ndjson")):
    l = json.loads(raw)
    if "event" not in l:
        continue
    entry = {"line": ns["line"](l)}
    if clocks:
        entry["clock"] = l["pkt"]["vc"]
    logs.setdefault(str(l["node"]), []).append(entry)
os.makedirs(out, exist_ok=True)
for n, ls in logs.items():
    with open(f"{out}/{n}.jsonl", "w") as f:
        f.writelines(json.dumps(x) + "\n" for x in ls)
print({n: len(ls) for n, ls in logs.items()})
