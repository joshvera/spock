"""Writes a rejecting copy of a log set: every SRC/*.jsonl copied to OUT, with LOG's last line
naming ACTION appended to LOG again. The README's Paxos rejecting rows are
`reject_log.py DIR OUT` (the leader's last phase2a, logged twice); they run with
`--at-least-once`, since the copy repeats the line's `sends` id."""
import argparse, json, os, shutil

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("src")
p.add_argument("out")
p.add_argument("--log", default="leader", help="the log to append to (file name without .jsonl)")
p.add_argument("--action", default="State::phase2a", help="the action of the line to repeat")
a = p.parse_args()
os.makedirs(a.out, exist_ok=True)
names = sorted(f for f in os.listdir(a.src) if f.endswith(".jsonl"))
if f"{a.log}.jsonl" not in names:
    raise SystemExit(f"reject_log: no {a.log}.jsonl in {a.src}")
for f in names:
    shutil.copyfile(os.path.join(a.src, f), os.path.join(a.out, f))
path = os.path.join(a.out, f"{a.log}.jsonl")
lines = [l for l in open(path) if l.strip()]
hits = [l for l in lines if json.loads(l).get("action") == a.action]
if not hits:
    raise SystemExit(f"reject_log: {a.log} has no {a.action} line")
with open(path, "a") as f:
    f.write(hits[-1] if hits[-1].endswith("\n") else hits[-1] + "\n")
