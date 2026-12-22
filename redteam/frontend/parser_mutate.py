#!/usr/bin/env python3
"""Parser/front-end mutation fuzzer: mutate corpus specs token by token (delete, replace,
insert, duplicate a region) and run the graded suite, spock check, on each mutant. An exit
other than check's 0/1/15/150, a panic, or a timeout is a finding.

usage: parser_mutate.py SEED COUNT [--corpus DIR] [--spock BIN] [--out DIR]"""
import random, glob, subprocess, sys, os, re
import argparse
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common import add_common_args, isolate_cache, out_dir, repo_root
ap = argparse.ArgumentParser()
ap.add_argument("seed", type=int); ap.add_argument("count", type=int)
ap.add_argument("--corpus", default=os.path.join(repo_root() or ".", "specs"))
add_common_args(ap, "parser_mutate")
A = ap.parse_args()
isolate_cache()
S = A.spock
OUT = out_dir("parser_mutate", A.out)
files=sorted(glob.glob(os.path.join(A.corpus, "*.spock")))
TOK=["{","}","(",")","[","]",",",";","::","..","..=","->","=>","==>","|","&","+","-","*","/","%","!","_","0","9223372036854775807","self","Self","any","exists","all","choose","let","require","match","if","else","fn","action","model","..base;","State","Int","Set<Int>","Map<Int, Int>","x","None","Some(","true","in","for","enabled(","always(","eventually(","|s: State|","..self","\"","'","/*","*/","//","\n","é","🖖"]
rng=random.Random(A.seed)
n=A.count
for i in range(n):
    f=rng.choice(files); src=open(f).read()
    toks=re.split(r'(\s+)',src)
    for _ in range(rng.randint(1,4)):
        j=rng.randrange(len(toks)); c=rng.random()
        if c<0.33: toks[j]=""
        elif c<0.66: toks[j]=rng.choice(TOK)
        else: toks.insert(j, rng.choice(TOK)+" ")
        if rng.random()<0.2 and len(toks)>4:  # duplicate a region
            a=rng.randrange(len(toks)-2); b=min(len(toks),a+rng.randint(1,30)); toks[a:a]=toks[a:b]
    s="".join(toks)
    p=f"{OUT}/m_{A.seed}_{i}.spock"
    open(p,"w").write(s)
    try:
        r=subprocess.run([S,"check",p,"--no-cache","--max-distinct","2000","--workers","2"],capture_output=True,text=True,timeout=20)
        bad = r.returncode not in (0,1,15,150) or "panick" in r.stderr or "engine failed" in r.stderr.lower() or "bug in spock" in r.stderr.lower()
    except subprocess.TimeoutExpired:
        bad=True; r=None
    if bad:
        print("BAD", p, r.returncode if r else "TIMEOUT", (r.stderr if r else "")[-400:].replace("\n"," | "), flush=True)
    else: os.remove(p)
