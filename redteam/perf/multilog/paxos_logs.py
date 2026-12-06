"""Random walk of specs/paxos.spock's State::next; writes one log per acceptor and one for the
leader (phase1a, phase2a). Usage: paxos_logs.py N_ACCEPTORS MAX_BALLOT SEED OUTDIR [ids] [seen]
With seen, each acceptor line also shows the ballot it moved to: max_bal[a] or max_vbal[a].
Sets are iterated in sorted order, so the same arguments write the same logs on every run
(b6.sh checks this against the logs checked in under paxos_b6/)."""
import itertools, json, os, random, sys
n, maxb, seed, out = int(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
ids = "ids" in sys.argv[5:]
seen = "seen" in sys.argv[5:]
rng = random.Random(seed)
A = [f"a{i+1}" for i in range(n)]; V = ["v1", "v2"]
Q = [set(c) for c in itertools.combinations(A, n // 2 + 1)]
max_bal = {a: -1 for a in A}; max_vbal = {a: -1 for a in A}; max_val = {a: None for a in A}
p1a, p1b, p2a, p2b = set(), set(), set(), set()
logs = {"leader": []}; logs.update({a: [] for a in A})
def enabled():
    out = []
    for b in range(maxb + 1):
        if b not in p1a: out.append(("phase1a", b))
        if not any(m[0] == b for m in p2a):
            for v in V:
                for q in Q:
                    q1b = [m for m in sorted(p1b, key=repr) if m[0] in q and m[1] == b]
                    if not all(any(m[0] == a for m in q1b) for a in q): continue
                    q1bv = [m for m in q1b if m[2] >= 0]
                    if not q1bv or any(m[3] == v and all(m[2] >= mm[2] for mm in q1bv) for m in q1bv):
                        out.append(("phase2a", b, v)); break
    for a in A:
        for b in sorted(p1a):
            if b > max_bal[a]: out.append(("phase1b", a, b))
        for m in sorted(p2a):
            if m[0] >= max_bal[a] and (a, m[0], m[1]) not in p2b: out.append(("phase2b", a, m))
    return out
steps = 0
while steps < 400:
    en = enabled()
    if not en: break
    s = rng.choice(en); steps += 1
    if s[0] == "phase1a":
        b = s[1]; p1a.add(b)
        logs["leader"].append({"action": "State::phase1a", "args": [b], **({"sends": f"1a-{b}"} if ids else {})})
    elif s[0] == "phase2a":
        _, b, v = s; p2a.add((b, v))
        logs["leader"].append({"action": "State::phase2a", "args": [b, v], **({"sends": f"2a-{b}"} if ids else {})})
    elif s[0] == "phase1b":
        _, a, b = s
        p1b.add((a, b, max_vbal[a], max_val[a])); max_bal[a] = b
        logs[a].append({"action": "State::phase1b", "args": [a], **({"state": {f"max_bal[{a}]": b}} if seen else {}), **({"receives": f"1a-{b}"} if ids else {})})
    else:
        _, a, (b, v) = s
        max_bal[a] = b; max_vbal[a] = b; max_val[a] = v; p2b.add((a, b, v))
        logs[a].append({"action": "State::phase2b", "args": [a], **({"state": {f"max_vbal[{a}]": b}} if seen else {}), **({"receives": f"2a-{b}"} if ids else {})})
os.makedirs(out, exist_ok=True)
for name, ls in logs.items():
    with open(f"{out}/{name}.jsonl", "w") as f:
        f.write(json.dumps({"state": {}}) + "\n")
        for l in ls: f.write(json.dumps(l) + "\n")
print(steps, "steps;", {k: len(v) for k, v in logs.items()})
