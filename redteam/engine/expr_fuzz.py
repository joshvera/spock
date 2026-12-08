#!/usr/bin/env python3
"""Expression fuzzer: random typed expressions over a random state, evaluated by gen.py's
reference evaluator (RFD0001 semantics). Each expression becomes an invariant
`expr == expected`, which spock check must accept; an expression the reference rejects
(overflow, division by zero, ...) must make spock check report an error.

usage: expr_fuzz.py FROM TO [--jobs N] [--spock BIN] [--out DIR]
prints one line per mismatch; the spec is kept in --out."""
import random, sys, subprocess, os, json
import argparse, concurrent.futures as cf
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import add_common_args, isolate_cache, out_dir, raw_command
sys.setrecursionlimit(10000)
from gen import *
S = None
OUT = None
FIELDS={"a":"Int","b":"Int","c":"Int","s":"Set","t":"Set","q":"Seq","r":"Seq","m":"Map"}
def rand_state(rng):
    st={}
    for f,t in FIELDS.items():
        if t=="Int": st[f]=rng.choice(INTS) if rng.random()<0.3 else rng.randint(-4,8)
        elif t=="Set": st[f]=frozenset(rng.randint(-3,6) for _ in range(rng.randint(0,5)))
        elif t=="Seq": st[f]=Seq(rng.randint(-3,6) for _ in range(rng.randint(0,4)))
        else: st[f]=Map({rng.randint(-2,5):rng.randint(-3,9) for _ in range(rng.randint(0,3))})
    return st
def state_lit(st):
    parts=[]
    for f,t in FIELDS.items():
        v=st[f]
        if t in("Set","Seq","Map") and len(v)==0:
            parts.append(f"{f}: " + {"Set":"(0..0)","Seq":"[0].tail()","Map":"{0 -> 0}.remove(0)"}[t])
        else: parts.append(f"{f}: {lit(v,t)}")
    return "State { "+", ".join(parts)+" }"
def cmp_lit(src,v,ty):
    if ty in("Set","Seq","Map") and len(v)==0: return f"({src}).len() == 0"
    return f"({src}) == {lit(v,ty)}"
HEADER='''fn sum(s: Seq<Int>) -> Int { if s.len() == 0 { 0 } else { s.head() + sum(s.tail()) } }
struct State { a: Int, b: Int, c: Int, s: Set<Int>, t: Set<Int>, q: Seq<Int>, r: Seq<Int>, m: Map<Int, Int> }
'''
def run(spec, path):
    open(path,"w").write(spec)
    try: p=subprocess.run(raw_command([S,"check",path,"--no-cache","--workers","1","--json"]),capture_output=True,text=True,timeout=30)
    except subprocess.TimeoutExpired:
        class P: stdout="";stderr="TIMEOUT"
        return {"outcome":{"kind":"timeout"}}, P
    try: return json.loads(p.stdout), p
    except: return None, p
def one(seed, n=40, depth=4):
    rng=random.Random(seed)
    g=Gen(rng)
    st=rand_state(rng)
    env={f"self.{f}":t for f,t in FIELDS.items()}
    ev={f"self.{f}":st[f] for f in FIELDS}
    oks=[]; errs=[]
    for i in range(n):
        ty=rng.choice(TYPES)
        try:
            src,f=g.gen(ty,depth,env)
        except RecursionError: continue
        try:
            v=f(ev); oks.append((src,v,ty))
        except SpockErr as e:
            if str(e) not in ("toolarge",): errs.append((src,str(e),ty))
        except RecursionError: pass
        body="".join(f"    fn i{k}(self) -> Bool {{ {cmp_lit(s,v,t)} }}\n" for k,(s,v,t) in enumerate(oks))
    spec=HEADER+f'''impl State {{
    action init() -> State {{ {state_lit(st)} }}
    action next(self) -> State {{ self }}
{body}}}
model m {{ init = State::init; next = State::next; invariants = [{", ".join(f"State::i{k}" for k in range(len(oks)))}]; }}
'''
    path=f"{OUT}/ok_{seed}.spock"
    d,p=run(spec,path)
    bad=[]
    if d is None or d.get("outcome",{}).get("kind")!="ok":
        bad.append(("OK-CASE",path,(d or {}).get("outcome"),p.stderr[:500]))
    for k,(s,e,t) in enumerate(errs[:3]):
        spec2=HEADER+f'''impl State {{
    action init() -> State {{ {state_lit(st)} }}
    action next(self) -> State {{ self }}
    fn e(self) -> Bool {{ ({s}) == ({s}) }}
}}
model m {{ init = State::init; next = State::next; invariants = [State::e]; }}
'''
        path2=f"{OUT}/err_{seed}_{k}.spock"
        d,p=run(spec2,path2)
        if d is None or d.get("outcome",{}).get("kind")!="error":
            bad.append(("ERR-CASE "+e,path2,(d or {}).get("outcome"),p.stderr[:300]))
        else:
            os.remove(path2)
    if not bad: os.remove(path)
    return bad
def main():
    global S, OUT
    ap = argparse.ArgumentParser()
    ap.add_argument("lo", type=int); ap.add_argument("hi", type=int)
    ap.add_argument("--jobs", type=int, default=1)
    add_common_args(ap, "expr_fuzz")
    a = ap.parse_args()
    isolate_cache()
    S, OUT = a.spock, out_dir("expr_fuzz", a.out)
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        for seed, bads in zip(range(a.lo, a.hi), pool.map(one, range(a.lo, a.hi))):
            for b in bads:
                print(seed, b[0], b[1], json.dumps(b[2])[:300], b[3][:300].replace("\n"," | "), flush=True)

if __name__=="__main__":
    main()
