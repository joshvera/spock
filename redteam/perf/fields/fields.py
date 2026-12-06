"""Field ablation: what each field of a log line does to `spock trace`'s width and to the
mutants it rejects. Shortlist only, not plan evidence: the 5/5 plan's W4 counts frozen
implementation mutants; the mutants here are of the logs.

Two protocols, both in this repo:

paxos  `spock walk` of specs/paxos.spock (with redteam/perf/multilog/paxos_models.spock), one
       walk per seed, written as a log per node (leader, a1..aN) at each field level. Mutants are
       edits of the walk's events, drawn from the same seed: the leader's last phase2a logged
       twice (the multilog README's rejecting log), an event logged twice, an event dropped, a
       phase2a's value or an acceptor's ballot changed, two adjacent events swapped. A mutant
       counts only if the reference level (one log in walk order, every field) rejects it, so
       an edit that is still a behavior of the model is never counted as missed.
ewd    The EWD998 fixture (crates/spock/tests/fixtures/ewd998_trace): its 51 log mutants
       (tlc/mutants.py, seed 998) checked through variants of specs/ewd998_chan.spock's
       `from_log` mapper, each ignoring one field of the line. A mutant counts if TLC rejected
       it (tlc/compare-2026-12-06.txt: 34 of 51).

Each row: protocol, seed, level, the verdict on the unmutated log, width (`most`: the widest
set of candidate states), states generated, seconds, and kills (mutants rejected, exit 14) out
of the counted mutants, with how many gave no verdict (an error, such as --max-states, or the
timeout). Rows go to --out as JSON lines and to stdout as a table.

The default run is small (three acceptors, three seeds; under a minute on a 4 vCPU box). --long is the
long table: five acceptors, ten seeds, more mutants, a longer timeout.
"""
import argparse, json, os, random, re, shutil, subprocess, sys, tempfile, time

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "../../.."))
LABEL = "shortlist only, not plan evidence (W4 counts frozen implementation mutants)"

# Paxos field levels: name -> fields. named: action names and args; acc: the acceptor arg;
# bal: the leader's ballot arg; val: phase2a's value arg; ids: sends/receives ids; seenbal: the
# acceptor's ballot after the step as state (max_bal[a] / max_vbal[a]); seenval: max_val[a] on
# phase2b; one: one log in walk order instead of a log per node.
PAXOS_LEVELS = [
    ("reference", "named,acc,bal,val,ids,seenbal,seenval,one"),
    ("base", "named,acc,bal,val,ids"),
    ("-ids", "named,acc,bal,val"),
    ("-leader_ballot", "named,acc,val,ids"),
    ("-value", "named,acc,bal,ids"),
    ("-acceptor", "named,bal,val,ids"),
    ("+seen_ballot", "named,acc,bal,val,ids,seenbal"),
    ("+seen_value", "named,acc,bal,val,ids,seenval"),
    ("+seen_ballot-ids", "named,acc,bal,val,seenbal"),
    ("one_log", "named,acc,bal,val,one"),
    ("unnamed+seen_both", "ids,seenbal,seenval"),
]

# EWD998 mapper variants: name -> (field ignored, [(old, new)] edits of specs/ewd998_chan.spock).
EWD_VARIANTS = [
    ("full", "-", []),
    ("-send_rcv", "Send payload: rcv", [("""                let t = self.send_msg(snd);
                require payloads(self.inbox[rcv]) < payloads(t.inbox[rcv]);
                t""", "                self.send_msg(snd)")]),
    ("-recv_rcv", "Recv payload: rcv", [("Recv { rcv, msg: LogPl, .. } => self.recv_msg(rcv),",
                                         "Recv { msg: LogPl, .. } => any r: Node { self.recv_msg(r) },")]),
    ("-tok_q_color", "Recv token: q, color", [(
        "&& any j in 0..t.inbox[rcv].len() { t.inbox[rcv][j] == Tok { q, color } }",
        "&& any j in 0..t.inbox[rcv].len() { is_tok(t.inbox[rcv][j]) }")]),
    ("-tok_q", "Recv token: q", [(
        "&& any j in 0..t.inbox[rcv].len() { t.inbox[rcv][j] == Tok { q, color } }",
        "&& any j in 0..t.inbox[rcv].len() { match t.inbox[rcv][j] { Tok { color: c, .. } => c == color, Pl => false } }")]),
    ("-pass_snd", "Send token: snd", [("Send { snd, msg: LogTok { .. }, .. } => self.pass_token(snd),",
                                       "Send { msg: LogTok { .. }, .. } => any n: Node { require n != 0; self.pass_token(n) },")]),
    ("-deact_node", "Deactivate: node", [("Deactivate { node } => self.deactivate(node),",
                                          "Deactivate { .. } => any n: Node { self.deactivate(n) },")]),
]


def trace(a, spec, model, logs, extra):
    """Runs spock trace --json; returns (exit, outcome kind, most, generated, seconds)."""
    cmd = [a.spock, "trace", spec, "--model", model, "--json", "--max-states", str(a.max_states)]
    if isinstance(logs, str):
        cmd.append(logs)
    else:
        for name, path in logs:
            cmd += ["--log", f"{name}={path}"]
    t0 = time.time()
    try:
        p = subprocess.run(cmd + extra, capture_output=True, text=True, timeout=a.timeout)
    except subprocess.TimeoutExpired:
        return ("timeout", "timeout", None, None, round(time.time() - t0, 3))
    dt = round(time.time() - t0, 3)
    try:
        r = json.loads(p.stdout)
    except json.JSONDecodeError:
        return (p.returncode, "no report", None, None, dt)
    return (p.returncode, r["outcome"]["kind"], r.get("most"), r.get("generated"), dt)


# ---- Paxos ----

def paxos_spec(tmp):
    for f in ("paxos", "voting", "consensus"):
        shutil.copy(os.path.join(ROOT, "specs", f + ".spock"), tmp)
    with open(os.path.join(tmp, "paxos.spock"), "a") as f:
        f.write(open(os.path.join(ROOT, "redteam/perf/multilog/paxos_models.spock")).read())
    return os.path.join(tmp, "paxos.spock")


def walk(a, spec, seed):
    p = subprocess.run([a.spock, "walk", spec, "--model", a.model, "--seed", str(seed),
                        "--steps", str(a.steps), "--json"], capture_output=True, text=True, check=True)
    t = json.loads(p.stdout)["trace"]
    events = []
    for s in t[1:]:
        act = s["action"].split("::")[1]; args = s["args"]; st = {k: dict(v) if isinstance(v, list) and v and isinstance(v[0], list) else v for k, v in s["state"].items()}
        e = {"action": act}
        if act == "phase1a":
            e.update(log="leader", bal=args[0])
        elif act == "phase2a":
            e.update(log="leader", bal=args[0], val=args[1])
        elif act == "phase1b":
            e.update(log=args[0], bal=st["max_bal"][args[0]])
        else:
            e.update(log=args[0], bal=st["max_vbal"][args[0]], val=st["max_val"][args[0]])
        events.append(e)
    return events


def paxos_line(e, F):
    act = e["action"]; l = {}
    if "named" in F:
        l["action"] = f"State::{act}"
        if act == "phase1a":
            l["args"] = [e["bal"] if "bal" in F else None]
        elif act == "phase2a":
            l["args"] = [e["bal"] if "bal" in F else None, e["val"] if "val" in F else None]
        else:
            l["args"] = [e["log"] if "acc" in F else None]
    st = {}
    if act == "phase1b" and "seenbal" in F:
        st[f"max_bal[{e['log']}]"] = e["bal"]
    if act == "phase2b":
        if "seenbal" in F: st[f"max_vbal[{e['log']}]"] = e["bal"]
        if "seenval" in F: st[f"max_val[{e['log']}]"] = e["val"]
    if st:
        l["state"] = st
    if "ids" in F:
        if act in ("phase1a", "phase2a"):
            l["sends"] = f"{act[-2:]}-{e['bal']}"
        else:
            l["receives"] = f"{'1a' if act == 'phase1b' else '2a'}-{e['bal']}"
    return l


def write_paxos(events, F, d, nodes):
    os.makedirs(d, exist_ok=True)
    names = ["one"] if "one" in F else ["leader"] + nodes
    out = {n: [{"state": {}}] for n in names}
    for e in events:
        out["one" if "one" in F else e["log"]].append(paxos_line(e, F))
    for n, ls in out.items():
        with open(os.path.join(d, n + ".jsonl"), "w") as f:
            f.writelines(json.dumps(l) + "\n" for l in ls)
    return [(n, os.path.join(d, n + ".jsonl")) for n in names]


def paxos_mutants(events, seed, n):
    """n edits of the walk, drawn from seed; the first is the README's rejecting log."""
    rng = random.Random(seed)
    muts = []
    p2a = [i for i, e in enumerate(events) if e["action"] == "phase2a"]
    if p2a:
        muts.append(("dup last phase2a", events + [dict(events[p2a[-1]])]))
    bals = sorted({e["bal"] for e in events})
    tries = 0
    while len(muts) < n and tries < 100 * n:
        tries += 1
        op = rng.choice(["dup", "drop", "value", "ballot", "swap"])
        i = rng.randrange(len(events)); ev = [dict(e) for e in events]
        if op == "dup":
            ev.insert(i + 1, dict(ev[i])); what = f"{ev[i]['action']} {i} logged twice"
        elif op == "drop":
            what = f"{ev[i]['action']} {i} dropped"; del ev[i]
        elif op == "value":
            if ev[i]["action"] != "phase2a": continue
            ev[i]["val"] = "v2" if ev[i]["val"] == "v1" else "v1"; what = f"phase2a {i} value"
        elif op == "ballot":
            if ev[i]["action"] != "phase1b" or len(bals) < 2: continue
            ev[i]["bal"] = rng.choice([b for b in bals if b != ev[i]["bal"]]); what = f"phase1b {i} ballot"
        else:
            if i + 1 >= len(ev): continue
            ev[i], ev[i + 1] = ev[i + 1], ev[i]; what = f"swap {i},{i + 1}"
        if all(what != m[0] for m in muts):
            muts.append((what, ev))
    return muts


def run_paxos(a, tmp, rows):
    spec = paxos_spec(tmp)
    for seed in a.seeds:
        events = walk(a, spec, seed)
        nodes = sorted({e["log"] for e in events if e["log"] != "leader"}, key=lambda x: int(x[1:]))
        muts = paxos_mutants(events, seed, a.mutants)
        counted = None
        for level, flags in PAXOS_LEVELS:
            F = set(flags.split(","))
            extra = ["--at-least-once"] if "ids" in F else []
            d = os.path.join(tmp, f"paxos-{seed}-{level}")
            code, kind, most, gen, secs = trace(a, spec, a.model, write_paxos(events, F, d + "-orig", nodes), extra)
            results = []
            for k, (what, ev) in enumerate(muts):
                if counted is not None and k not in counted:
                    continue
                r = trace(a, spec, a.model, write_paxos(ev, F, f"{d}-m{k}", nodes), extra)
                results.append((k, r[0]))
            if counted is None:  # the reference level picks the mutants that count
                counted = {k for k, c in results if c == 14}
                results = [(k, c) for k, c in results if k in counted]
            rows.append(dict(label=LABEL, protocol="paxos", model=a.model, seed=seed, mutant_seed=seed,
                             level=level, fields=flags, events=len(events), exit=code, outcome=kind,
                             most=most, generated=gen, secs=secs,
                             kills=sum(1 for _, c in results if c == 14),
                             missed=sum(1 for _, c in results if c == 0),
                             no_verdict=sum(1 for _, c in results if c not in (0, 14)),
                             counted=len(counted), drawn=len(muts),
                             missed_mutants=[muts[k][0] for k, c in results if c == 0]))
            show(rows[-1])


# ---- EWD998 ----

def run_ewd(a, tmp, rows):
    fix = os.path.join(ROOT, "crates/spock/tests/fixtures/ewd998_trace")
    mdir = os.path.join(tmp, "ewd-mutants")
    subprocess.run([sys.executable, "-I", os.path.join(fix, "tlc/mutants.py"),
                    os.path.join(fix, "tlc/ordered.ndjson"), mdir], check=True, capture_output=True)
    ns = {}
    exec(open(os.path.join(fix, "decode.py")).read().split("for raw in")[0], ns)
    tlc = {}
    for l in open(os.path.join(fix, "tlc/compare-2026-12-06.txt")):
        k, _, verdicts = l.split(" ", 2)
        tlc[k] = "tlc=reject" in verdicts
    muts = sorted(f[:-7] for f in os.listdir(mdir) if f.endswith(".ndjson"))
    for k in muts:
        with open(os.path.join(mdir, k + ".jsonl"), "w") as out:
            for raw in open(os.path.join(mdir, k + ".ndjson")):
                l = json.loads(raw)
                if "event" in l:
                    out.write(json.dumps({"line": ns["line"](l)}) + "\n")
    src = open(os.path.join(ROOT, "specs/ewd998_chan.spock")).read()
    sdir = os.path.join(tmp, "ewd-specs")  # the variants sit beside the specs they `use`
    shutil.copytree(os.path.join(ROOT, "specs"), sdir)
    counted = [k for k in muts if tlc.get(k)]
    for name, field, subs in EWD_VARIANTS:
        s = src
        for old, new in subs:
            if s.count(old) != 1:
                raise SystemExit(f"fields.py: ewd variant {name} no longer applies to specs/ewd998_chan.spock")
            s = s.replace(old, new)
        spec = os.path.join(sdir, f"ewd998_chan_{name.lstrip('-')}.spock")
        open(spec, "w").write(s)
        code, kind, most, gen, secs = trace(a, spec, "trace", os.path.join(mdir, "000.jsonl"), [])
        res = [trace(a, spec, "trace", os.path.join(mdir, k + ".jsonl"), [])[0] for k in counted]
        what = [open(os.path.join(mdir, k + ".what")).read() for k in counted]
        rows.append(dict(label=LABEL, protocol="ewd998", model="trace", seed=None, mutant_seed=998,
                         level=name, fields=field, events=None, exit=code, outcome=kind, most=most,
                         generated=gen, secs=secs, kills=res.count(14), missed=res.count(0),
                         no_verdict=sum(1 for c in res if c not in (0, 14)), counted=len(counted),
                         drawn=len(muts) - 1,
                         missed_mutants=[w for w, c in zip(what, res) if c == 0]))
        show(rows[-1])


def show(r):
    print(f"| {r['protocol']} | {r['seed'] if r['seed'] is not None else '-'} | {r['mutant_seed']} | {r['level']} "
          f"| {r['outcome']} | {fmt(r['most'])} | {fmt(r['generated'])} | {r['secs']} "
          f"| {r['kills']}/{r['counted']} | {r['no_verdict']} | {r['drawn']} |", flush=True)


def fmt(n):
    return "-" if n is None else f"{n:,}"


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--spock", default=os.path.join(ROOT, "target/release/spock"), help="the spock binary")
    p.add_argument("--protocol", choices=["paxos", "ewd", "all"], default="all")
    p.add_argument("--long", action="store_true",
                   help="the long table: --model five_acceptors --seeds 1-10 --mutants 24 --timeout 120")
    p.add_argument("--model", help="the Paxos model (default three_acceptors_b3)")
    p.add_argument("--seeds", help="Paxos walk seeds: a list (1,2,5) or a range (1-10); default 1-3")
    p.add_argument("--mutants", type=int, help="Paxos mutants drawn per seed (default 12)")
    p.add_argument("--steps", type=int, default=400, help="the most steps a walk takes")
    p.add_argument("--timeout", type=float, help="seconds per spock trace run (default 30)")
    p.add_argument("--max-states", type=int, default=1_000_000, help="passed to spock trace")
    p.add_argument("--out", help="write the rows here as JSON lines")
    a = p.parse_args()
    long = dict(model="five_acceptors", seeds="1-10", mutants=24, timeout=120.0)
    short = dict(model="three_acceptors_b3", seeds="1-3", mutants=12, timeout=30.0)
    for k, v in (long if a.long else short).items():
        if getattr(a, k) is None:
            setattr(a, k, v)
    if re.fullmatch(r"\d+-\d+", a.seeds):
        lo, hi = map(int, a.seeds.split("-")); a.seeds = list(range(lo, hi + 1))
    elif re.fullmatch(r"\d+(,\d+)*", a.seeds):
        a.seeds = [int(x) for x in a.seeds.split(",")]
    else:
        p.error("--seeds: give a list (1,2,5) or a range (1-10)")
    if not os.path.exists(a.spock):
        p.error(f"--spock: no binary at {a.spock}; build with `cargo build --release -p spock-cli`")
    print(f"Field ablation, {LABEL}.")
    print(f"spock {a.spock}; paxos model {a.model}, seeds {a.seeds}, {a.mutants} mutants a seed; timeout {a.timeout} s\n")
    print("| protocol | seed | mutant seed | level | unmutated | width | generated | s | kills | no verdict | drawn |")
    print("|---|---|---|---|---|---|---|---|---|---|---|")
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        if a.protocol in ("paxos", "all"):
            run_paxos(a, tmp, rows)
        if a.protocol in ("ewd", "all"):
            run_ewd(a, tmp, rows)
    if a.out:
        with open(a.out, "w") as f:
            f.writelines(json.dumps(r) + "\n" for r in rows)


if __name__ == "__main__":
    main()
