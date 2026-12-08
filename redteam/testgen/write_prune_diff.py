#!/usr/bin/env python3
"""Write goals an old and a new spock give on each model of specs/ and examples/.

    redteam/testgen/write_prune_diff.py OLD NEW [--root .] [--jobs 4] [--out diff.jsonl]

Runs `spock check --cover writes --json` with both on every model both search completely,
and compares the goals by what they describe (action, op, replacement, expression and
place; mutant numbers shift when goals are left out). Fails if a goal OLD reached is not
reached by NEW, unless it is a `keep-old-when-set` goal whose `keep-old` goal at the same
place NEW reaches (where the write is the initial value they are one goal). Prints how
many goals NEW leaves out, by op and old status. Used for F0001's pruning of write goals
no state can meet (Dec 7).
"""
import argparse, collections, glob, json, os, re, subprocess, sys
from concurrent.futures import ThreadPoolExecutor


def goals(binary, path, model, budget, timeout):
    r = subprocess.run([binary, 'check', '--no-cache', '--json', '--workers', '1',
                        '--max-distinct', str(budget), '--model', model, '--cover', 'writes', path],
                       capture_output=True, text=True, timeout=timeout)
    cov = json.loads(r.stdout).get('coverage') or {}
    out = collections.defaultdict(collections.Counter)
    for g in cov.get('writes') or []:
        k = (g['action'], g['op'], g['with'], g['expression'], g['at']['line'], g['at']['column'])
        out[k][g['status']] += 1
    return out, bool(cov.get('complete'))


def one(job):
    a, path, model = job
    rec = {'file': os.path.relpath(path, a.root), 'model': model}
    try:
        old, oc = goals(a.old, path, model, a.budget, a.timeout)
        new, nc = goals(a.new, path, model, a.budget, a.timeout)
    except Exception as e:
        rec['skipped'] = str(e)[:200]
        return rec
    if not (oc and nc):
        rec['skipped'] = 'incomplete'
        return rec
    rec.update(old=sum(sum(c.values()) for c in old.values()),
               new=sum(sum(c.values()) for c in new.values()), pruned=[], merged=[], lost=[])
    for k, sts in old.items():
        for st, n in sts.items():
            d = n - new.get(k, {}).get(st, 0)
            if d <= 0:
                continue
            keep_old = (k[0], 'keep-old', 'old value kept') + k[3:]
            if st != 'reached':
                rec['pruned'].append([list(k), st, d])
            elif k[1] == 'keep-old-when-set' and new.get(keep_old, {}).get('reached', 0) > 0:
                rec['merged'].append([list(k), st, d])
            else:
                rec['lost'].append([list(k), st, d])
    return rec


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('old')
    ap.add_argument('new')
    ap.add_argument('--root', default='.')
    ap.add_argument('--jobs', type=int, default=4)
    ap.add_argument('--budget', type=int, default=2_000_000)
    ap.add_argument('--timeout', type=int, default=900)
    ap.add_argument('--out')
    a = ap.parse_args()
    jobs = []
    for d in ('specs', 'examples'):
        for path in sorted(glob.glob(os.path.join(a.root, d, '**', '*.spock'), recursive=True)):
            for model in re.findall(r'^model\s+(\w+)', open(path).read(), re.M):
                jobs.append((a, path, model))
    with ThreadPoolExecutor(a.jobs) as ex:
        recs = list(ex.map(one, jobs))
    if a.out:
        with open(a.out, 'w') as o:
            for r in recs:
                o.write(json.dumps(r) + '\n')
    done = [r for r in recs if 'skipped' not in r]
    by = collections.Counter()
    for r in done:
        for k, st, n in r['pruned']:
            by[(k[1], st)] += n
    lost = [(r['file'], r['model'], x) for r in done for x in r['lost']]
    print(f"{len(done)} models compared, {len(recs) - len(done)} skipped; "
          f"goals {sum(r['old'] for r in done)} -> {sum(r['new'] for r in done)}; "
          f"merged {sum(x[2] for r in done for x in r['merged'])}")
    for (op, st), n in sorted(by.items()):
        print(f"  pruned {op} ({st}): {n}")
    for f, m, x in lost:
        print(f"LOST {f}:{m} {x}")
    sys.exit(1 if lost else 0)


if __name__ == '__main__':
    main()
