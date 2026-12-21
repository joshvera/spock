#!/usr/bin/env python3
"""Action fuzzer: an action with nested `any`, `require` and `let` over random expressions.
The reference evaluator computes the exact set of successors; spock check must find exactly
that many distinct states (or the same error). Exercises action loops and guard hoisting.

usage: action_fuzz.py FROM TO [--jobs N] [--spock BIN] [--out DIR]"""
import random, sys, subprocess, os, json
import argparse, concurrent.futures as cf
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import add_common_args, isolate_cache, out_dir, raw_command
sys.setrecursionlimit(10000)
from gen import *
from expr_fuzz import FIELDS, rand_state, state_lit, HEADER as H0
S = None
OUT = None
HEADER=H0.replace("struct State { a: Int,", "struct State { n: Int, out: Int, a: Int,")
def slit(st): return state_lit(st).replace("State { ", "State { n: 0, out: 0, ")
def one(seed):
    rng=random.Random(seed); g=Gen(rng)
    st=rand_state(rng)
    env={f"self.{f}":t for f,t in FIELDS.items()}
    ev={f"self.{f}":st[f] for f in FIELDS}
    d=3
    s1,f1=g.gen("Set",2,env); s2,f2=g.gen("Set",2,env)
    env2={**env,"v":"Int","w":"Int"}
    p,fp=g.gen("Bool",d,env2); z,fz=g.gen("Int",d,env2); q,fq=g.gen("Bool",d,{**env2,"z":"Int"})
    l2,fl2=g.gen("Int",d,env)  # loop-invariant let
    try:
        outs=set(); 
        D1=f1(ev)
        for v in sorted(D1):
            D2=f2({**ev,"v":v})
            for w in sorted(D2):
                e={**ev,"v":v,"w":w}
                if not fp(e): continue
                zz=fz(e); e["z"]=zz
                inv=fl2(e)
                if not fq(e): continue
                outs.add(chk(zz+0))
        exp=("ok",outs)
    except SpockErr as ex:
        if str(ex)=="toolarge": return []
        exp=("error",str(ex))
    except RecursionError: return []
    spec=HEADER+f'''impl State {{
    action init() -> State {{ {slit(st)} }}
    action next(self) -> State {{
        require self.n == 0;
        any v in {g.paren(s1)}, w in {g.paren(s2)} {{
            require {p};
            let z = {z};
            let inv = {l2};
            require {q};
            Self {{ ..self, n: 1, out: z }}
        }}
    }}
'''
    if exp[0]=="ok":
        o=exp[1]
        cond = f"self.out in {lit(frozenset(o),'Set')}" if o else "false"
        spec+=f"    fn inv(self) -> Bool {{ self.n == 0 || {cond} }}\n}}\nmodel m {{ init = State::init; next = State::next; deadlock = false; invariants = [State::inv]; }}\n"
    else:
        spec+="}\nmodel m { init = State::init; next = State::next; deadlock = false; }\n"
    path=f"{OUT}/a_{seed}.spock"
    open(path,"w").write(spec)
    try: pr=subprocess.run(raw_command([S,"check",path,"--no-cache","--workers","1","--json"]),capture_output=True,text=True,timeout=30)
    except subprocess.TimeoutExpired: return [("TIMEOUT",path)]
    try: dd=json.loads(pr.stdout)
    except: return [("CRASH",path,pr.stderr[:300])]
    k=dd["outcome"]["kind"]
    if exp[0]=="ok":
        # distinct = 1 (init) + number of distinct successor states
        want=1+len(exp[1])
        if k!="ok" or dd["distinct"]!=want:
            return [("MISMATCH-OK",path,k,dd.get("distinct"),want,json.dumps(dd["outcome"])[:200])]
    else:
        if k!="error": return [("MISMATCH-ERR",path,exp[1],k,dd.get("distinct"))]
    os.remove(path); return []
def main():
    global S, OUT
    ap = argparse.ArgumentParser()
    ap.add_argument("lo", type=int); ap.add_argument("hi", type=int)
    ap.add_argument("--jobs", type=int, default=1)
    add_common_args(ap, "action_fuzz")
    a = ap.parse_args()
    isolate_cache()
    S, OUT = a.spock, out_dir("action_fuzz", a.out)
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        for s, bads in zip(range(a.lo, a.hi), pool.map(one, range(a.lo, a.hi))):
            for b in bads: print(s, *b, flush=True)

if __name__=="__main__":
    main()
