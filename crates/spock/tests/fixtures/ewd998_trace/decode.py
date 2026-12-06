"""Decode EWD998's Java log (already in TLC's causal order) into spock lines for `spock trace`.
Usage: convert.py ORDERED.ndjson > trace.jsonl. A line with no header."""
import json, sys

def msg(m):
    t = m["type"]
    if t == "tok":
        return {"LogTok": {"q": m["q"], "color": m["color"].capitalize()}}
    return {"pl": "LogPl", "trm": "LogTrm"}[t]

def line(l):
    if "failure" in l:
        return "Failed"
    e = l["event"]
    if e == "d":
        return {"Deactivate": {"node": l["node"]}}
    p = l["pkt"]
    kind = {">": "Send", "<": "Recv"}[e]
    return {kind: {"snd": p["snd"], "rcv": p["rcv"], "msg": msg(p["msg"])}}

for raw in open(sys.argv[1]):
    raw = raw.strip()
    if not raw:
        continue
    l = json.loads(raw)
    if "N" in l and "event" not in l:
        continue
    print(json.dumps({"line": line(l)}, separators=(",", ":")))
