"""Writes mutants of the ordered EWD998 log: mutants/K.ndjson (with the {"N":5} header, for TLC)."""
import json, random, sys, os
lines = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
out = sys.argv[2]; os.makedirs(out, exist_ok=True)
rng = random.Random(998)
def write(k, ls, what):
    with open(f"{out}/{k:03}.ndjson", "w") as f:
        f.write('{"N":5}\n')
        for l in ls: f.write(json.dumps(l) + "\n")
    with open(f"{out}/{k:03}.what", "w") as f: f.write(what)
k = 0
write(k, lines, "original"); k += 1
import copy
toks = [i for i, l in enumerate(lines) if l.get("pkt", {}).get("msg", {}).get("type") == "tok"]
pls = [i for i, l in enumerate(lines) if l.get("pkt", {}).get("msg", {}).get("type") == "pl"]
ds = [i for i, l in enumerate(lines) if l["event"] == "d"]
for _ in range(8):
    i = rng.choice(toks); ls = copy.deepcopy(lines); ls[i]["pkt"]["msg"]["q"] += rng.choice([-1, 1])
    write(k, ls, f"q of line {i}"); k += 1
for _ in range(8):
    i = rng.choice(toks); ls = copy.deepcopy(lines); m = ls[i]["pkt"]["msg"]
    m["color"] = "white" if m["color"] == "black" else "black"
    write(k, ls, f"color of line {i}"); k += 1
for _ in range(10):
    i = rng.randrange(len(lines) - 1); ls = copy.deepcopy(lines); ls[i], ls[i + 1] = ls[i + 1], ls[i]
    write(k, ls, f"swap {i},{i+1}"); k += 1
for _ in range(10):
    i = rng.randrange(len(lines)); ls = copy.deepcopy(lines); del ls[i]
    write(k, ls, f"drop {i}"); k += 1
for _ in range(6):
    i = rng.choice(pls); ls = copy.deepcopy(lines); p = ls[i]["pkt"]
    if ls[i]["event"] == ">": p["rcv"] = (p["rcv"] + rng.randrange(1, 5)) % 5
    else: p["rcv"] = (p["rcv"] + rng.randrange(1, 5)) % 5
    write(k, ls, f"rcv of line {i}"); k += 1
for _ in range(6):
    i = rng.choice(ds); ls = copy.deepcopy(lines); ls[i]["node"] = (ls[i]["node"] + rng.randrange(1, 5)) % 5
    write(k, ls, f"deactivate node of line {i}"); k += 1
for _ in range(3):
    i = rng.randrange(len(lines)); ls = copy.deepcopy(lines); ls[i]["failure"] = "boom"
    write(k, ls, f"failure at line {i}"); k += 1
print(k)
