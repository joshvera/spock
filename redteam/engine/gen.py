#!/usr/bin/env python3
"""Random typed expressions for spock, with a reference evaluator (RFD0001 semantics)."""
import random, sys, json, subprocess, os

I64_MIN, I64_MAX = -(1 << 63), (1 << 63) - 1


class SpockErr(Exception):
    pass


def chk(n):
    if n < I64_MIN or n > I64_MAX:
        raise SpockErr("integer overflow")
    return n


def tdiv(x, y):
    if y == 0:
        raise SpockErr("division by zero")
    q = abs(x) // abs(y)
    if (x < 0) != (y < 0):
        q = -q
    return chk(q)


def trem(x, y):
    if y == 0:
        raise SpockErr("division by zero")
    q = tdiv(x, y)  # overflow at MIN % -1 as rust checked_rem
    return x - q * y


# Values: int, bool, frozenset (Set<Int>), tuple-as-seq ('seq', tuple), map ('map', frozenset of items)
class Seq(tuple):
    pass


class Map(dict):
    def __hash__(self):
        return hash(frozenset(self.items()))


def lit(v, ty):
    if ty == "Int":
        if v < 0:
            if v == I64_MIN:
                return "(-9223372036854775807 - 1)"
            return f"({v})"
        return str(v)
    if ty == "Bool":
        return "true" if v else "false"
    if ty == "Set":
        return "{" + ", ".join(lit(x, "Int") for x in sorted(v)) + "}"
    if ty == "Seq":
        return "[" + ", ".join(lit(x, "Int") for x in v) + "]"
    if ty == "Map":
        return "{" + ", ".join(f"{lit(k,'Int')} -> {lit(x,'Int')}" for k, x in sorted(v.items())) + "}"


INTS = [0, 1, 2, 3, -1, -2, 5, 7, 10, -7, (1 << 55) - 1, 1 << 55, -(1 << 55), -(1 << 55) - 1, I64_MAX, I64_MIN, 1 << 32, 100]


class Gen:
    def __init__(self, rng, depth=4):
        self.rng = rng
        self.depth = depth
        self.n = 0

    def fresh(self):
        self.n += 1
        return f"v{self.n}"

    def pick(self, opts):
        return self.rng.choice(opts)

    # Each generator returns (src, evalfn(env) -> value)
    def gen(self, ty, d, env):
        r = self.rng
        if d <= 0:
            return self.leaf(ty, env)
        return getattr(self, "g_" + ty)(d, env)

    def leaf(self, ty, env):
        r = self.rng
        vars_ = [k for k, t in env.items() if t == ty]
        if vars_ and r.random() < 0.7:
            v = r.choice(vars_)
            return (v, lambda e, v=v: e[v])
        if ty == "Int":
            n = r.choice(INTS) if r.random() < 0.4 else r.randint(-5, 9)
            return (lit(n, "Int"), lambda e, n=n: n)
        if ty == "Bool":
            b = r.random() < 0.5
            return (lit(b, "Bool"), lambda e, b=b: b)
        if ty == "Set":
            s = frozenset(r.randint(-3, 6) for _ in range(r.randint(0, 4)))
            if not s:
                return ("(0..0)", lambda e: frozenset())
            return (lit(s, "Set"), lambda e, s=s: s)
        if ty == "Seq":
            q = Seq(r.randint(-3, 6) for _ in range(r.randint(1, 4)))
            return (lit(q, "Seq"), lambda e, q=q: q)
        if ty == "Map":
            m = Map({r.randint(-2, 5): r.randint(-3, 9) for _ in range(r.randint(1, 3))})
            return (lit(m, "Map"), lambda e, m=m: m)

    def g_Int(self, d, env):
        r = self.rng
        c = r.randint(0, 16)
        if c <= 1:
            return self.leaf("Int", env)
        if c <= 5:
            op = r.choice(["+", "-", "*", "/", "%"])
            (sa, fa), (sb, fb) = self.gen("Int", d - 1, env), self.gen("Int", d - 1, env)
            f = {"+": lambda x, y: chk(x + y), "-": lambda x, y: chk(x - y), "*": lambda x, y: chk(x * y),
                 "/": tdiv, "%": trem}[op]
            return (f"({sa} {op} {sb})", lambda e: f(fa(e), fb(e)))
        if c == 6:
            sa, fa = self.gen("Int", d - 1, env)
            return (f"(-{sa})", lambda e: chk(-fa(e)))
        if c == 7:
            t = r.choice(["Set", "Seq", "Map"])
            sa, fa = self.gen(t, d - 1, env)
            return (f"{self.paren(sa)}.len()", lambda e: len(fa(e)))
        if c == 8:
            sa, fa = self.gen("Set", d - 1, env)
            m = r.choice(["min", "max"])
            def f(e):
                s = fa(e)
                if not s:
                    raise SpockErr("empty")
                return min(s) if m == "min" else max(s)
            return (f"{self.paren(sa)}.{m}()", f)
        if c == 9:
            sa, fa = self.gen("Seq", d - 1, env)
            si, fi = self.gen("Int", d - 1, env)
            def f(e):
                q, i = fa(e), fi(e)
                if not (0 <= i < len(q)):
                    raise SpockErr("index")
                return q[i]
            return (f"{self.paren(sa)}[{si}]", f)
        if c == 10:
            sa, fa = self.gen("Map", d - 1, env)
            si, fi = self.gen("Int", d - 1, env)
            def f(e):
                m, k = fa(e), fi(e)
                if k not in m:
                    raise SpockErr("key")
                return m[k]
            return (f"{self.paren(sa)}[{si}]", f)
        if c == 11:
            (sc, fc), (sa, fa), (sb, fb) = self.gen("Bool", d - 1, env), self.gen("Int", d - 1, env), self.gen("Int", d - 1, env)
            return (f"(if {sc} {{ {sa} }} else {{ {sb} }})", lambda e: fa(e) if fc(e) else fb(e))
        if c == 12:
            ss, fs = self.gen("Set", d - 1, env)
            v = self.fresh()
            sp, fp = self.gen("Bool", d - 1, {**env, v: "Int"})
            def f(e):
                for x in sorted(fs(e)):
                    if fp({**e, v: x}):
                        return x
                raise SpockErr("choose")
            return (f"(choose {v} in {self.paren(ss)} {{ {sp} }})", f)
        if c == 13:
            sa, fa = self.gen("Seq", d - 1, env)
            def f(e):
                q = fa(e)
                if not q:
                    raise SpockErr("head")
                return q[0]
            return (f"{self.paren(sa)}.head()", f)
        if c == 14:
            sa, fa = self.gen("Seq", d - 1, env)
            def f(e):
                return sumq(fa(e))
            return (f"sum({sa})", f)
        if c == 15:
            v = self.fresh()
            sa, fa = self.gen("Int", d - 1, env)
            sb, fb = self.gen("Int", d - 1, {**env, v: "Int"})
            return (f"{{ let {v} = {sa}; {sb} }}", lambda e: fb({**e, v: fa(e)}))
        return self.leaf("Int", env)

    def paren(self, s):
        return s if s.startswith("(") or s.startswith("[") or s.isidentifier() or s.startswith("self.") else f"({s})"

    def g_Bool(self, d, env):
        r = self.rng
        c = r.randint(0, 12)
        if c <= 3:
            op = r.choice(["<", "<=", ">", ">=", "==", "!="])
            (sa, fa), (sb, fb) = self.gen("Int", d - 1, env), self.gen("Int", d - 1, env)
            f = {"<": lambda x, y: x < y, "<=": lambda x, y: x <= y, ">": lambda x, y: x > y,
                 ">=": lambda x, y: x >= y, "==": lambda x, y: x == y, "!=": lambda x, y: x != y}[op]
            return (f"({sa} {op} {sb})", lambda e: f(fa(e), fb(e)))
        if c == 4:
            op = r.choice(["&&", "||", "==>"])
            (sa, fa), (sb, fb) = self.gen("Bool", d - 1, env), self.gen("Bool", d - 1, env)
            if op == "&&":
                return (f"({sa} && {sb})", lambda e: fa(e) and fb(e))
            if op == "||":
                return (f"({sa} || {sb})", lambda e: fa(e) or fb(e))
            return (f"({sa} ==> {sb})", lambda e: (not fa(e)) or fb(e))
        if c == 5:
            sa, fa = self.gen("Bool", d - 1, env)
            return (f"!{self.paren(sa)}", lambda e: not fa(e))
        if c == 6:
            (sa, fa), (sb, fb) = self.gen("Int", d - 1, env), self.gen("Set", d - 1, env)
            return (f"({sa} in {sb})", lambda e: fa(e) in fb(e))
        if c == 7:
            t = r.choice(["Set", "Seq", "Map"])
            (sa, fa), (sb, fb) = self.gen(t, d - 1, env), self.gen(t, d - 1, env)
            op = r.choice(["==", "!="])
            return (f"({sa} {op} {sb})", lambda e: (fa(e) == fb(e)) == (op == "=="))
        if c == 8:
            (sa, fa), (sb, fb) = self.gen("Set", d - 1, env), self.gen("Set", d - 1, env)
            return (f"({sa} <= {sb})", lambda e: fa(e) <= fb(e))
        if c in (9, 10):
            q = r.choice(["all", "exists"])
            ss, fs = self.gen("Set", d - 1, env)
            v = self.fresh()
            sp, fp = self.gen("Bool", d - 1, {**env, v: "Int"})
            def f(e):
                xs = sorted(fs(e))
                for x in xs:
                    b = fp({**e, v: x})
                    if q == "all" and not b:
                        return False
                    if q == "exists" and b:
                        return True
                return q == "all"
            return (f"({q} {v} in {self.paren(ss)} {{ {sp} }})", f)
        if c == 11:
            (sm, fm), (sk, fk) = self.gen("Map", d - 1, env), self.gen("Int", d - 1, env)
            return (f"({sk} in {self.paren(sm)}.keys())", lambda e: fk(e) in fm(e))
        return self.leaf("Bool", env)

    def g_Set(self, d, env):
        r = self.rng
        c = r.randint(0, 11)
        if c <= 2:
            op = r.choice(["|", "&", "-"])
            (sa, fa), (sb, fb) = self.gen("Set", d - 1, env), self.gen("Set", d - 1, env)
            f = {"|": lambda x, y: x | y, "&": lambda x, y: x & y, "-": lambda x, y: x - y}[op]
            return (f"({sa} {op} {sb})", lambda e: f(fa(e), fb(e)))
        if c == 3:
            n = r.randint(1, 3)
            parts = [self.gen("Int", d - 1, env) for _ in range(n)]
            return ("{" + ", ".join(p[0] for p in parts) + "}", lambda e: frozenset(p[1](e) for p in parts))
        if c == 4:
            (sa, fa) = self.gen("Int", d - 2, env)
            (sb, fb) = self.gen("Int", d - 2, env)
            inc = r.random() < 0.5
            def f(e):
                lo, hi = fa(e), fb(e)
                if not inc and hi == I64_MIN:
                    raise SpockErr("KNOWN exclusive range to MIN")
                if hi - lo > 200:
                    raise SpockErr("toolarge")
                return frozenset(range(lo, hi + 1 if inc else hi))
            return (f"({sa}{'..=' if inc else '..'}{sb})", f)
        if c in (5, 6):
            ss, fs = self.gen("Set", d - 1, env)
            v = self.fresh()
            sx, fx = self.gen("Int", d - 1, {**env, v: "Int"})
            if r.random() < 0.5:
                sp, fp = self.gen("Bool", d - 1, {**env, v: "Int"})
                def f(e):
                    out = set()
                    for x in sorted(fs(e)):
                        ee = {**e, v: x}
                        if fp(ee):
                            out.add(fx(ee))
                    return frozenset(out)
                return (f"{{ {sx} for {v} in {self.paren(ss)} if {sp} }}", f)
            return (f"{{ {sx} for {v} in {self.paren(ss)} }}", lambda e: frozenset(fx({**e, v: x}) for x in sorted(fs(e))))
        if c == 7:
            sm, fm = self.gen("Map", d - 1, env)
            return (f"{self.paren(sm)}.keys()", lambda e: frozenset(fm(e).keys()))
        if c == 8:
            sq, fq = self.gen("Seq", d - 1, env)
            return (f"{self.paren(sq)}.elements()", lambda e: frozenset(fq(e)))
        if c == 9:
            (sc, fc), (sa, fa), (sb, fb) = self.gen("Bool", d - 1, env), self.gen("Set", d - 1, env), self.gen("Set", d - 1, env)
            return (f"(if {sc} {{ {sa} }} else {{ {sb} }})", lambda e: fa(e) if fc(e) else fb(e))
        return self.leaf("Set", env)

    def g_Seq(self, d, env):
        r = self.rng
        c = r.randint(0, 9)
        if c <= 1:
            (sa, fa), (sx, fx) = self.gen("Seq", d - 1, env), self.gen("Int", d - 1, env)
            return (f"{self.paren(sa)}.push({sx})", lambda e: Seq(fa(e) + (fx(e),)))
        if c == 2:
            (sa, fa), (sb, fb) = self.gen("Seq", d - 1, env), self.gen("Seq", d - 1, env)
            return (f"({sa} ++ {sb})", lambda e: Seq(fa(e) + fb(e)))
        if c == 3:
            sa, fa = self.gen("Seq", d - 1, env)
            def f(e):
                q = fa(e)
                if not q:
                    raise SpockErr("tail")
                return Seq(q[1:])
            return (f"{self.paren(sa)}.tail()", f)
        if c == 4:
            (sa, fa), (si, fi), (sj, fj) = self.gen("Seq", d - 1, env), self.gen("Int", d - 2, env), self.gen("Int", d - 2, env)
            def f(e):
                q, i, j = fa(e), fi(e), fj(e)
                if not (0 <= i <= j <= len(q)):
                    raise SpockErr("slice")
                return Seq(q[i:j])
            return (f"{self.paren(sa)}.slice({si}, {sj})", f)
        if c == 5:
            (sa, fa), (si, fi), (sx, fx) = self.gen("Seq", d - 1, env), self.gen("Int", d - 2, env), self.gen("Int", d - 1, env)
            def f(e):
                q, i, x = fa(e), fi(e), fx(e)
                if not (0 <= i < len(q)):
                    raise SpockErr("update")
                l = list(q); l[i] = x
                return Seq(l)
            return (f"{self.paren(sa)}.update({si}, {sx})", f)
        if c == 6:
            n = r.randint(1, 3)
            parts = [self.gen("Int", d - 1, env) for _ in range(n)]
            return ("[" + ", ".join(p[0] for p in parts) + "]", lambda e: Seq(p[1](e) for p in parts))
        return self.leaf("Seq", env)

    def g_Map(self, d, env):
        r = self.rng
        c = r.randint(0, 8)
        if c <= 1:
            (sm, fm), (sk, fk), (sv, fv) = self.gen("Map", d - 1, env), self.gen("Int", d - 1, env), self.gen("Int", d - 1, env)
            def f(e):
                m = Map(fm(e)); m[fk(e)] = fv(e)
                return m
            return (f"{self.paren(sm)}.update({sk}, {sv})", f)
        if c == 2:
            (sm, fm), (sk, fk) = self.gen("Map", d - 1, env), self.gen("Int", d - 1, env)
            def f(e):
                m = Map(fm(e)); m.pop(fk(e), None)
                return m
            return (f"{self.paren(sm)}.remove({sk})", f)
        if c in (3, 4):
            ss, fs = self.gen("Set", d - 1, env)
            v = self.fresh()
            sx, fx = self.gen("Int", d - 1, {**env, v: "Int"})
            return (f"{{ {v} -> {sx} for {v} in {self.paren(ss)} }}", lambda e: Map({x: fx({**e, v: x}) for x in sorted(fs(e))}))
        if c == 5:
            (sk, fk), (sv, fv) = self.gen("Int", d - 1, env), self.gen("Int", d - 1, env)
            return (f"{{{sk} -> {sv}}}", lambda e: Map({fk(e): fv(e)}))
        return self.leaf("Map", env)


def sumq(q):
    t = 0
    for x in reversed(q):
        t = chk(x + t)
    return t


TYPES = ["Int", "Bool", "Set", "Seq", "Map"]
SPOCKTY = {"Int": "Int", "Bool": "Bool", "Set": "Set<Int>", "Seq": "Seq<Int>", "Map": "Map<Int, Int>"}
