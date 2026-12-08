#!/usr/bin/env python3
"""Differential fuzzer for spock_gpu (RFD0010): random models in the GPU-eligible subset, each
checked by the CPU engine and by spock_gpu's packed CPU and Metal backends. The GPU verdicts
are compared RAW, before spock_gpu::check would replay a violation on the CPU, since that
replay hides every wrong GPU violation and the packed backend shares the lowering.

It needs the gpucheck driver (crates/spock_gpu/examples/gpucheck.rs, an example of spock_gpu; see
redteam/README.md).

Rules (only failing seeds are kept, each with its spec):
  P0 GPU-OK-BUT-VIOLATED   a GPU backend says ok, the engine finds a violation or deadlock
  P1 GPU-CRASH             gpucheck panicked or died on a signal (a stack overflow aborts)
  P1 GPU-RSS               gpucheck passed --max-rss-mb (default 4096 MiB) on a model the engine
                           alone checked under it; the run is killed, so the machine survives
  P2 GPU-OK-BUT-ERROR      a GPU backend says ok, the engine reports an evaluation error
  P2 GPU-COUNTS            both ok, but distinct, generated or depth differ
  P2 GPU-SPURIOUS          a GPU backend reports a violation, deadlock or error the engine
                           doesn't (spock_gpu::check hides it by replaying on the CPU)
  P2 GPU-RUN-ERROR         Metal fails (MSL compile, pipeline) on a model it lowered
  P3 GPU-DEPTH             both report a violation, at different depths
  P3 GPU-SLOW-JIT          Metal or CUDA compiled a model for longer than --slow-jit-ms (default
                           5,000): spock gives up at 20 s and checks on the CPU, so a cold compile
                           this slow is close to P2-AV (a fresh seed compiles cold; load slows it)
When the engine and a GPU backend both report a violation but not the same one (kind, property,
depth), each claimed property is rechecked alone (the spec keeps only that invariant or step
property, or only deadlock), and those runs go through the same rules: a spurious GPU violation
can't hide behind a real one at the same depth, and a GPU that missed the shallower violation
shows up as GPU-OK-BUT-VIOLATED or GPU-DEPTH. The tally counts them as `rechecked`.
Ineligible seeds are tallied by reason (coverage), not findings.

  gpu_fuzz.py [--gpucheck BIN] [--seeds 0:300] [--jobs 3] [--out DIR] [--backends packed,metal]
"""
import argparse, json, os, random, subprocess, sys, time, concurrent.futures as cf
from collections import Counter

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import common  # noqa: E402


# ---------------------------------------------------------------------------------------
# Types. A type is a tuple: ("bool",), ("range", lo, hi), ("int",), ("phase",), ("opt",),
# ("option", hi), ("pair",), ("tup",), ("node",), ("set", elem), ("map", key, val), ("seq", elem).
PHASES = ["A", "B", "C"]
BOOL, INT, PHASE, OPT, PAIR, TUP, NODE = ("bool",), ("int",), ("phase",), ("opt",), ("pair",), ("tup",), ("node",)
# Element types with more than 16 values (QuantBits territory): a struct, a tuple, an Option and a
# payload variant (P0-T); and a plain range, whose position is its value.
BIGQ, BIGT, BIGO, BIGV = ("bigq",), ("bigt",), ("bigo",), ("bigv",)


def is_intish(t):
    return t[0] in ("range", "int")


def src_ty(t):
    k = t[0]
    if k == "bool": return "Bool"
    if k == "range": return f"{t[1]}..={t[2]}"
    if k == "int": return "Int"
    if k == "phase": return "Phase"
    if k == "opt": return "Opt"
    if k == "option": return f"Option<R{t[1]}>"
    if k == "pair": return "Pair"
    if k == "tup": return "(0..=2, Bool)"
    if k == "node": return "Node"
    if k == "bigq": return "Q"
    if k == "bigt": return "(0..=4, 0..=4)"
    if k == "bigo": return "Option<R20>"
    if k == "bigv": return "V"
    if k == "set": return f"Set<{src_ty(t[1])}>"
    if k == "map": return f"Map<{src_ty(t[1])}, {src_ty(t[2])}>"
    if k == "seq": return f"Seq<{src_ty(t[1])}>"
    raise ValueError(t)


RANGES_SMALL = [(0, 3), (0, 2), (-2, 2), (1, 4), (0, 7)]
RANGES_WIDE = [(0, 1000000000), (-1000000000, 1000000000), (3000000000, 3000000003), (0, 100000), (-5, 2000000)]


# Known bug triggers --avoid can switch off, so they stop masking new classes:
#   partial_map   a comprehension over fewer keys written to a map field inferred total (P0-P)
#   variant_elems payload variants as set elements or map keys (P0-Q)
#   wide_ranges   range fields up to 2^31 and beyond, which wrap in the int32 kernel (P0-R)
#   oot_set       set literals with computed elements, which may fall outside the type (P0-S)
#   lazy_let      a `require` after a `let` whose value can fail (P2-AE)
#   ctor_guard    a computed payload constructor inside a guard or invariant (P2-AF)
#   stutter       step properties that a stuttering step violates (P2-AG)
#   big_composite sets of structs, tuples, Options or payload variants with more than 16
#                 values, which `all`/`any` walk with QuantBits (P0-T)
#   oob_map_key   a computed key outside the key type in a struct- or tuple-valued map update
#                 (--focus d6): the GPU raises eval_error where the engine reports the type (P3)
#   big_range     wide constants (2^31 - 1, 10^6) as the bounds of runtime ranges and elements of
#                 Int sets (--focus d6), which spock_gpu materializes or unrolls (P1-S)
KNOWN = ["partial_map", "variant_elems", "wide_ranges", "oot_set", "lazy_let", "ctor_guard", "stutter",
         "big_composite", "oob_map_key", "big_range"]


# Constant padding pushes the packed state into each Metal kernel: QUOT32 (<= 52 bits),
# INLINE62 (53..=62) and SLAB (> 62, several words). The pad never changes, so it only moves
# the other fields' bit offsets and the table the run uses.
PADS = [0, 0, 36, 48, 56, 70, 100, 130]


class Gen:
    def __init__(self, rng, avoid=frozenset(), pad=None, focus=None):
        self.r = rng
        self.avoid = avoid
        self.focus = focus
        self.fields = []  # (name, type)
        self.nodes = rng.choice([2, 3])
        self.pad = rng.choice(PADS) if pad is None else pad
        # `enabled(...)` calls an expression may use: only actions defined so far, so no action
        # depends on its own enabledness.
        self.enabled_ok = []
        self.nbind = 0

    def fresh(self):
        self.nbind += 1
        return f"q{self.nbind}"

    def pick(self, xs):
        return self.r.choice(xs)

    def chance(self, p):
        return self.r.random() < p

    # --- field types -----------------------------------------------------------------
    def field_type(self):
        r = self.r.random()
        if r < 0.12: return BOOL
        if r < 0.30: return ("range",) + self.pick(RANGES_SMALL)
        if r < 0.38:
            if "wide_ranges" in self.avoid: return ("range",) + self.pick(RANGES_SMALL)
            return ("range",) + self.pick(RANGES_WIDE)
        if r < 0.44: return INT
        if r < 0.50: return PHASE
        if r < 0.56: return OPT
        if r < 0.60: return ("option", self.pick([1, 3]))
        if r < 0.64: return PAIR
        if r < 0.67: return TUP
        if r < 0.70: return NODE
        elems = [("range", 0, 3), ("range", 0, 3), ("range", -1, 2), NODE, PHASE, ("range", 0, 5), ("range", 0, 20)]
        if "variant_elems" not in self.avoid: elems.append(OPT)
        if "big_composite" not in self.avoid: elems += [BIGQ, BIGT, BIGO, BIGV]
        # Multi-word bitsets (65..=512 elements), with constants at the 32-bit word boundaries.
        elems += [("range", 0, 99), ("range", 0, 127), ("range", 0, 200)] * 2
        if r < 0.78:
            return ("set", self.pick(elems))
        if r < 0.86:
            # Bounded Seq<T> (RFD0010's auto-widening capacity 3 -> 7 -> 15 -> 31).
            return ("seq", self.pick([("range", 0, 3), BOOL, PHASE, OPT, ("range", -1, 1)]))
        vals = [("range", 0, 3), BOOL, OPT, PHASE, ("range", -2, 1)]
        if self.focus == "d6":
            vals = [PAIR, PAIR, TUP, ("range", 0, 3), BOOL]
        return ("map", self.pick([NODE, ("range", 0, 2), PHASE, ("range", 1, 3)]), self.pick(vals))

    # --- constants -------------------------------------------------------------------
    def const(self, t):
        k = t[0]
        if k == "bool": return self.pick(["true", "false"])
        if k == "range":
            lo, hi = t[1], t[2]
            pool = [lo, hi, (lo + hi) // 2, lo + 1 if lo < hi else lo]
            if hi - lo >= 64:
                pool += [b for b in (31, 32, 63, 64, 95, 96, 127, 128, 159, 160, 191, 192) if lo <= b <= hi]
            v = self.pick(pool)
            return f"({v})" if v < 0 else str(v)
        if k == "int": return str(self.pick([0, 1, 2, -1]))
        if k == "phase": return self.pick(PHASES)
        if k == "opt": return self.pick(["No", "Yes(0)", "Yes(1)", "Yes(2)"])
        if k == "option": return self.pick(["None", "Some(0)", f"Some({t[1]})", "Some(1)"])
        if k == "pair": return f"Pair {{ a: {self.pick([0, 1, 3])}, b: {self.pick(['true', 'false'])} }}"
        if k == "tup": return f"({self.pick([0, 1, 2])}, {self.pick(['true', 'false'])})"
        if k == "bigq": return f"Q {{ a: {self.r.randint(0, 4)}, c: {self.r.randint(0, 4)} }}"
        if k == "bigt": return f"({self.r.randint(0, 4)}, {self.r.randint(0, 4)})"
        if k == "bigo": return self.pick(["None", f"Some({self.r.randint(0, 20)})"])
        if k == "bigv": return self.pick(["Nil", f"Val({self.r.randint(0, 19)})"])
        if k == "set":
            e = t[1]
            if e[0] == "node" or self.chance(0.4): return "{}"
            n = self.pick([1, 2, 3, 4] if e[0] == "range" and e[2] - e[1] >= 64 else [1, 2])
            return "{" + ", ".join(sorted({self.const(e) for _ in range(n)})) + "}"
        if k == "seq":
            # Sometimes longer than the first capacity (3), so packing the initial state widens.
            n = self.pick([0, 0, 1, 2, 4, 5])
            return "[" + ", ".join(self.const(t[1]) for _ in range(n)) + "]"
        if k == "map":
            kt, vt = t[1], t[2]
            if kt[0] == "node" or self.chance(0.7) or "partial_map" in self.avoid:
                return f"{{ k -> {self.const(vt)} for k: {src_ty(kt)} }}"
            # Partial: a comprehension over a constant subset of the key type.
            sub = self.key_subset(kt)
            return f"{{ k -> {self.const(vt)} for k in {sub} }}"
        raise ValueError(t)

    def key_subset(self, kt):
        if kt[0] == "range":
            lo, hi = kt[1], kt[2]
            a = self.r.randint(lo, hi)
            return f"{a}..={self.r.randint(a, hi)}" if self.chance(0.5) else f"{lo}..{a}"
        if kt[0] == "phase":
            return "{" + ", ".join(self.r.sample(PHASES, self.r.randint(1, 2))) + "}"
        return "{}"

    # --- d6c7b13 forms (--focus d6) ------------------------------------------------------
    # Runtime sets of Int (Sym::SetElems), runtime ranges (WideSet BitRange) and dynamic-key
    # updates of struct- and tuple-valued maps. Elements are small computed Ints, so their
    # bounds are provable; the engine sorts and deduplicates every set.
    def small_int(self, env, st):
        if "big_range" in self.avoid:
            v = self.leaf(("range", 0, 3), env, st) or "1"
            return self.pick([v, f"({v} + {self.pick([1, 2])})", f"({v} % 3)", str(self.r.randint(-1, 5))])
        return self.int_expr(1, env, st, ("range", 0, 3))

    def int_set_lit(self, env, st, elems=None):
        xs = elems or [self.small_int(env, st) for _ in range(self.pick([1, 2, 3]))]
        return "{" + ", ".join(xs) + "}"

    def runtime_range(self, env, st):
        return f"({self.small_int(env, st)}{self.pick(['..=', '..'])}{self.small_int(env, st)})"

    def int_src(self, env, st):
        c = self.r.random()
        if c < 0.45: return self.int_set_lit(env, st)
        if c < 0.75: return self.runtime_range(env, st)
        return f"((0..={self.pick([2, 3, 5])}) - {self.int_set_lit(env, st)})"

    def d6_int(self, d, env, st):
        c = self.r.random()
        src = self.int_src(env, st)
        if c < 0.30: return f"{src}.len()"
        if c < 0.45:
            # Mostly a literal, never empty; a runtime range may be (min of an empty set).
            lit = src if src.startswith("{") or self.chance(0.2) else self.int_set_lit(env, st)
            return f"{lit}.{self.pick(['min', 'max'])}()"
        if c < 0.75:
            # The first listed element satisfies the predicate, so the choice exists; which one the
            # engine takes (the least satisfying element) is what is tested.
            q = self.fresh()
            xs = [self.small_int(env, st) for _ in range(self.pick([2, 3]))]
            body = self.bool_expr(d - 1, env + [(q, INT)], st)
            return f"(choose {q} in {self.int_set_lit(env, st, xs)} {{ {body} || {q} == {xs[0]} }})"
        maps = self.ref_fields(lambda ft: ft[0] == "map" and ft[2] in (PAIR, TUP), st)
        if maps:
            m, mt = self.pick(maps)
            key = self.map_key(mt[1], d, env, st)
            if key is not None:
                return f"(if {m}.contains_key({key}) {{ {m}[{key}].{'a' if mt[2] == PAIR else '0'} }} else {{ 0 }})"
        return f"{src}.len()"

    def d6_bool(self, d, env, st):
        c = self.r.random()
        if c < 0.45:
            q = self.fresh()
            return f"({self.pick(['all', 'exists'])} {q} in {self.int_src(env, st)} {{ {self.bool_expr(d - 1, env + [(q, INT)], st)} }})"
        if c < 0.60: return f"({self.small_int(env, st)} in {self.int_src(env, st)})"
        if c < 0.72: return f"({self.int_set_lit(env, st)} {self.pick(['==', '!=', '<='])} {self.int_set_lit(env, st)})"
        if c < 0.86:
            sets = self.ref_fields(lambda ft: ft[0] == "set", st)
            if sets:
                s1, t1 = self.pick(sets)
                s2 = self.pick([x for (x, t) in sets if t == t1])
                other = self.set_expr(t1, d - 1, env, st)
                return f"({{{s1}, {s2}}}.flatten() {self.pick(['==', '!=', '<='])} {other})"
        maps = self.ref_fields(lambda ft: ft[0] == "map" and ft[2] in (PAIR, TUP), st)
        if maps:
            m, mt = self.pick(maps)
            key = self.map_key(mt[1], d, env, st)
            if key is not None:
                return f"({m}.contains_key({key}) && {m}[{key}].{'b' if mt[2] == PAIR else '1'})"
        return f"({self.small_int(env, st)} in {self.int_src(env, st)})"

    def map_key(self, kt, d, env, st):
        if "oob_map_key" in self.avoid or kt[0] == "node":
            return self.leaf(kt, env, st)
        return self.expr(kt, d - 1, env, st)

    def d6_map_update(self, base, kt, vt, d, env, st):
        """`m.update(k, Pair { ..m[k], a: v })`, sometimes twice; the second reads the original map."""
        def val(k):
            if vt == PAIR:
                if self.chance(0.5):
                    return f"Pair {{ ..{base}[{k}], a: {self.int_expr(d - 1, env, st, ('range', 0, 3))} }}"
                return f"Pair {{ ..{base}[{k}], b: !{base}[{k}].b }}"
            return f"((({base}[{k}].0 + {self.pick([1, 2])}) % 3), {self.pick(['!', ''])}{base}[{k}].1)"
        k1 = self.map_key(kt, d, env, st)
        if k1 is None: return None
        out = f"{base}.update({k1}, {val(k1)})"
        if self.chance(0.4):
            k2 = self.map_key(kt, d, env, st)
            if k2 is not None: out = f"{out}.update({k2}, {val(k2)})"
        # A partial map may miss the key: keep the map then (the engine errors on the read).
        if self.chance(0.7):
            out = f"(if {base}.contains_key({k1}) {{ {out} }} else {{ {base} }})"
        return out

    # --- expressions -----------------------------------------------------------------
    # env: list of (name, type) locals in scope; st: the state prefixes in scope ("self", "next").
    def ref_fields(self, pred, st):
        out = []
        for s in st:
            for (n, t) in self.fields:
                if pred(t):
                    out.append((f"{s}.{n}", t))
        return out

    def leaf(self, t, env, st):
        cands = [n for (n, lt) in env if lt == t]
        cands += [e for (e, ft) in self.ref_fields(lambda ft: ft == t, st)]
        if t[0] == "int":
            cands += [e for (e, ft) in self.ref_fields(is_intish, st)]
            cands += [n for (n, lt) in env if is_intish(lt)]
        if cands and self.chance(0.7):
            return self.pick(cands)
        if t[0] == "node":
            ns = [n for (n, lt) in env if lt == NODE] + [e for (e, _) in self.ref_fields(lambda ft: ft == NODE, st)]
            return self.pick(ns) if ns else None
        return self.const(t)

    def expr(self, t, d, env, st):
        """An expression of type t (int-ish targets take any Int)."""
        if d <= 0 or self.chance(0.25):
            v = self.leaf(t, env, st)
            if v is not None:
                return v
        k = t[0]
        if k in ("range", "int"):
            return self.int_expr(d, env, st, t)
        if k == "bool":
            return self.bool_expr(d, env, st)
        if k == "phase":
            c = self.pick([0, 1])
            if c == 0:
                return f"if {self.bool_expr(d - 1, env, st)} {{ {self.expr(t, d - 1, env, st)} }} else {{ {self.expr(t, d - 1, env, st)} }}"
            return self.pick(PHASES)
        if k == "opt":
            c = self.pick([0, 1, 2])
            if c == 0:
                return f"Yes({self.int_expr(d - 1, env, st, ('range', 0, 2))})"
            if c == 1:
                return f"if {self.bool_expr(d - 1, env, st)} {{ {self.expr(t, d - 1, env, st)} }} else {{ No }}"
            return self.leaf(t, env, st)
        if k == "option":
            if self.chance(0.5):
                return f"Some({self.int_expr(d - 1, env, st, ('range', 0, t[1]))})"
            return self.leaf(t, env, st)
        if k == "pair":
            if self.chance(0.45):
                return f"Pair {{ a: {self.int_expr(d - 1, env, st, ('range', 0, 3))}, b: {self.bool_expr(d - 1, env, st)} }}"
            base = self.leaf(t, env, st)
            if base is not None and self.chance(0.5):
                if self.chance(0.5):
                    return f"Pair {{ ..{base}, a: {self.int_expr(d - 1, env, st, ('range', 0, 3))} }}"
                return f"Pair {{ ..{base}, b: {self.bool_expr(d - 1, env, st)} }}"
            return base
        if k == "tup":
            if self.chance(0.6):
                return f"({self.int_expr(d - 1, env, st, ('range', 0, 2))}, {self.bool_expr(d - 1, env, st)})"
            return self.leaf(t, env, st)
        if k == "node":
            return self.leaf(t, env, st)
        if k in ("bigq", "bigt", "bigo", "bigv"):
            if self.chance(0.6):
                i1 = self.int_expr(d - 1, env, st, ("range", 0, 4))
                i2 = self.int_expr(d - 1, env, st, ("range", 0, 4))
                clamp = lambda e, hi: f"(if ({e}) < 0 {{ 0 }} else {{ if ({e}) > {hi} {{ {hi} }} else {{ {e} }} }})"
                if k == "bigq": return f"Q {{ a: {clamp(i1, 4)}, c: {clamp(i2, 4)} }}"
                if k == "bigt": return f"({clamp(i1, 4)}, {clamp(i2, 4)})"
                if k == "bigo": return f"Some({clamp(i1 + ' * 4 + ' + i2, 20)})"
                return f"Val({clamp(i1 + ' * 4 + ' + i2, 19)})"
            return self.leaf(t, env, st)
        if k == "set":
            return self.set_expr(t, d, env, st)
        if k == "map":
            return self.map_expr(t, d, env, st)
        if k == "seq":
            return self.seq_expr(t, d, env, st)
        raise ValueError(t)

    def int_expr(self, d, env, st, hint=INT):
        if d <= 0:
            v = self.leaf(hint if hint[0] != "int" else INT, env, st)
            return v if v is not None else "0"
        if self.focus == "d6" and self.chance(0.25):
            return self.d6_int(d, env, st)
        c = self.r.random()
        a = lambda: self.int_expr(d - 1, env, st, hint)
        if c < 0.18: return f"({a()} + {a()})"
        if c < 0.30: return f"({a()} - {a()})"
        if c < 0.36: return f"({a()} * {self.pick(['2', '3', a()])})"
        if c < 0.40: return f"({a()} / {self.pick(['2', '3', a()])})"
        if c < 0.44: return f"({a()} % {self.pick(['2', '3', a()])})"
        if c < 0.47: return f"(-{a()})"
        if c < 0.55: return f"(if {self.bool_expr(d - 1, env, st)} {{ {a()} }} else {{ {a()} }})"
        if c < 0.60:
            sets = self.ref_fields(lambda ft: ft[0] == "set", st)
            if sets: return f"{self.pick(sets)[0]}.len()"
        if c < 0.65:
            sets = self.ref_fields(lambda ft: ft[0] == "set" and ft[1][0] == "range", st)
            if sets: return f"{self.pick(sets)[0]}.{self.pick(['min', 'max'])}()"
        if c < 0.72:
            maps = self.ref_fields(lambda ft: ft[0] == "map" and is_intish(ft[2]), st)
            if maps:
                m, mt = self.pick(maps)
                key = self.expr(mt[1], d - 1, env, st)
                if key is not None: return f"{m}[{key}]"
        if c < 0.76:
            opts = self.ref_fields(lambda ft: ft == OPT, st)
            if opts: return f"(match {self.pick(opts)[0]} {{ Yes(v) => v, No => {self.pick(['0', '3'])} }})"
        if c < 0.79:
            ps = self.ref_fields(lambda ft: ft == PAIR, st)
            if ps: return f"{self.pick(ps)[0]}.a"
            os_ = self.ref_fields(lambda ft: ft[0] == "option", st)
            if os_: return f"(match {self.pick(os_)[0]} {{ Some(v) => v, None => {self.pick(['0', '1'])} }})"
        if c < 0.82:
            maps = self.ref_fields(lambda ft: ft[0] == "map", st)
            if maps: return f"{self.pick(maps)[0]}.len()"
        if c < 0.835:
            seqs = self.ref_fields(lambda ft: ft[0] == "seq", st)
            if seqs:
                q, qt = self.pick(seqs)
                cc = self.r.random()
                if cc < 0.45: return f"{q}.len()"
                if is_intish(qt[1]):
                    if cc < 0.75: return f"{q}[{self.pick(['0', '1', q + '.len() - 1', self.int_expr(0, env, st, ('range', 0, 3))])}]"
                    return f"{q}.head()"
                return f"{q}.len()"
        if c < 0.86:
            # Wide constants, to stress int32/int64 kernels.
            return self.pick(["1000000", "999999", "1000001", "2147483647", "65536", "40000"])
        v = self.leaf(hint if hint[0] != "int" else INT, env, st)
        return v if v is not None else "1"

    def bool_expr(self, d, env, st):
        if d <= 0:
            v = self.leaf(BOOL, env, st)
            return v if v is not None else "true"
        if self.focus == "d6" and self.chance(0.3):
            return self.d6_bool(d, env, st)
        c = self.r.random()
        b = lambda: self.bool_expr(d - 1, env, st)
        if c < 0.10: return f"!{b()}"
        if c < 0.18: return f"({b()} && {b()})"
        if c < 0.25: return f"({b()} || {b()})"
        if c < 0.29: return f"({b()} ==> {b()})"
        if c < 0.45:
            op = self.pick(["<", "<=", ">", ">=", "==", "!="])
            return f"({self.int_expr(d - 1, env, st)} {op} {self.int_expr(d - 1, env, st)})"
        if c < 0.55:
            # Equality on a composite or enum field.
            fs = self.ref_fields(lambda ft: ft[0] in ("phase", "opt", "option", "pair", "tup", "set", "map", "node"), st)
            if fs:
                e, t = self.pick(fs)
                other = self.leaf(t, env, st) if "ctor_guard" in self.avoid else self.expr(t, d - 1, env, st)
                if other is not None:
                    return f"({e} {self.pick(['==', '!='])} {other})"
        if c < 0.66:
            sets = self.ref_fields(lambda ft: ft[0] == "set", st)
            if sets:
                s, t = self.pick(sets)
                x = self.expr(t[1], d - 1, env, st)
                if x is not None: return f"({x} in {s})"
        if c < 0.72:
            sets = self.ref_fields(lambda ft: ft[0] == "set", st)
            if sets:
                s, t = self.pick(sets)
                e = t[1]
                if e == BIGQ and self.chance(0.6):
                    body = f"x.a {self.pick(['==', '<', '>='])} {self.r.randint(0, 4)} && x.c {self.pick(['==', '!='])} {self.r.randint(0, 4)}"
                elif e == BIGT and self.chance(0.6):
                    body = f"x.0 {self.pick(['==', '<', '>='])} {self.r.randint(0, 4)} || x.1 == {self.r.randint(0, 4)}"
                elif e == BIGO and self.chance(0.6):
                    body = f"(match x {{ Some(v) => v {self.pick(['==', '>', '<'])} {self.r.randint(0, 20)}, None => {self.pick(['true', 'false'])} }})"
                elif e == BIGV and self.chance(0.6):
                    body = f"(match x {{ Val(v) => v {self.pick(['==', '>', '<'])} {self.r.randint(0, 19)}, Nil => {self.pick(['true', 'false'])} }})"
                else:
                    body = self.bool_expr(d - 1, env + [("x", e)], st)
                return f"({self.pick(['all', 'exists'])} x in {s} {{ {body} }})"
        if c < 0.76:
            maps = self.ref_fields(lambda ft: ft[0] == "map", st)
            if maps:
                m, t = self.pick(maps)
                key = self.expr(t[1], d - 1, env, st)
                if key is not None: return f"{m}.contains_key({key})"
        if c < 0.80:
            sets = self.ref_fields(lambda ft: ft[0] == "set", st)
            if sets: return f"{self.pick(sets)[0]}.is_empty()"
        if c < 0.84:
            return f"({self.pick(['all', 'exists'])} n: Node {{ {self.bool_expr(d - 1, env + [('n', NODE)], st)} }})"
        if c < 0.88:
            maps = self.ref_fields(lambda ft: ft[0] == "map" and ft[2] == BOOL, st)
            if maps:
                m, t = self.pick(maps)
                key = self.expr(t[1], d - 1, env, st)
                if key is not None: return f"{m}[{key}]"
        if c < 0.91:
            # Membership in a runtime range.
            x, lo, hi = (self.int_expr(d - 1, env, st) for _ in range(3))
            return f"({x} in {lo}{self.pick(['..=', '..'])}{hi})"
        if c < 0.94:
            seqs = self.ref_fields(lambda ft: ft[0] == "seq", st)
            if seqs:
                q, qt = self.pick(seqs)
                cc = self.r.random()
                if cc < 0.4:
                    x = self.expr(qt[1], d - 1, env, st)
                    if x is not None: return f"({x} in {q}.elements())"
                if cc < 0.7:
                    other = self.expr(qt, d - 1, env, st)
                    if other is not None: return f"({q} {self.pick(['==', '!='])} {other})"
                return f"({q}.len() {self.pick(['<', '==', '>='])} {self.pick([0, 1, 2, 3, 4])})"
        if c < 0.97 and self.enabled_ok:
            return self.pick(self.enabled_ok)
        v = self.leaf(BOOL, env, st)
        return v if v is not None else "true"

    def set_expr(self, t, d, env, st):
        e = t[1]
        c = self.r.random()
        s = lambda: self.set_expr(t, d - 1, env, st) if d > 0 else (self.leaf(t, env, st) or "{}")
        if self.focus == "d6" and self.chance(0.25):
            if self.chance(0.5):
                mk = (lambda: self.leaf(e, env, st)) if "oot_set" in self.avoid else (lambda: self.expr(e, d - 1, env, st))
                xs = [mk() for _ in range(self.pick([1, 2, 3]))]
                if all(x is not None for x in xs): return "{" + ", ".join(xs) + "}"
            # `{{}, {}}` has no type; keep a typed side (a field or a computed set).
            a, b = s(), s()
            if a != "{}" or b != "{}":
                return f"{{{a}, {b}}}.flatten()"
        if c < 0.15: return f"({s()} | {s()})"
        if c < 0.22: return f"({s()} & {s()})"
        if c < 0.30: return f"({s()} - {s()})"
        if c < 0.45:
            x = self.leaf(e, env, st) if "oot_set" in self.avoid else self.expr(e, d - 1, env, st)
            if x is not None:
                base = self.leaf(t, env, st) or "{}"
                return f"({base} | {{{x}}})"
        if c < 0.55 and e[0] == "range" and "oot_set" not in self.avoid:
            # `{}` has no type as a comprehension source; use the element range instead.
            src = self.leaf(t, env, st) or f"({e[1]}..={e[2]})"
            if src == "{}": src = f"({e[1]}..={e[2]})"
            body = self.int_expr(d - 1, env + [("x", e)], st, e)
            return f"{{ {body} for x in {src} if {self.bool_expr(d - 1, env + [('x', e)], st)} }}"
        if c < 0.62 and e[0] == "range":
            lo = self.int_expr(0, env, st, e)
            return f"({lo}..={e[2]})" if self.chance(0.5) else f"({e[1]}..={e[2]})"
        if e == ("range", 0, 3) and self.chance(0.25):
            srcs = self.ref_fields(lambda ft: ft == ("set", ("range", 0, 3)), st)
            if srcs:
                return f"{{ SUCC[v] for v in {self.pick(srcs)[0]} if {self.bool_expr(0, env + [('v', e)], st)} }}.flatten()"
        if c < 0.70 and e[0] == "node":
            return f"{{ n for n: Node if {self.bool_expr(d - 1, env + [('n', NODE)], st)} }}"
        if c < 0.75:
            return f"(if {self.bool_expr(d - 1, env, st)} {{ {s()} }} else {{ {s()} }})"
        return self.leaf(t, env, st) or "{}"

    def seq_expr(self, t, d, env, st):
        e = t[1]
        recv = [x for (x, _) in self.ref_fields(lambda ft: ft == t, st)]
        base = self.pick(recv) if recv else (self.leaf(t, env, st) or "[]")
        c = self.r.random()
        if c < 0.30:
            x = self.expr(e, d - 1, env, st)
            if x is not None: return f"{base}.push({x})"
        if c < 0.42: return f"{base}.tail()"
        if c < 0.52:
            a = self.pick(["0", "1", self.int_expr(0, env, st, ("range", 0, 3))])
            b = self.pick([f"{base}.len()", "1", "2", self.int_expr(0, env, st, ("range", 0, 3))])
            return f"{base}.slice({a}, {b})"
        if c < 0.62:
            x = self.expr(e, d - 1, env, st)
            i = self.pick(["0", "1", f"{base}.len() - 1", self.int_expr(0, env, st, ("range", 0, 3))])
            if x is not None: return f"{base}.update({i}, {x})"
        if c < 0.70:
            xs = [self.expr(e, d - 1, env, st) for _ in range(self.pick([0, 1, 2]))]
            if all(x is not None for x in xs): return "[" + ", ".join(xs) + "]"
        if c < 0.76:
            return f"(if {self.bool_expr(d - 1, env, st)} {{ {self.seq_expr(t, d - 1, env, st) if d > 0 else base} }} else {{ {base} }})"
        if c < 0.80:
            other = self.pick(recv) if recv else None
            if other is not None: return f"({base} ++ {other})"
        return base

    def map_expr(self, t, d, env, st):
        kt, vt = t[1], t[2]
        c = self.r.random()
        base = self.leaf(t, env, st)
        if base is None:
            base = f"{{ k -> {self.const(vt)} for k: {src_ty(kt)} }}"
        if self.focus == "d6" and vt in (PAIR, TUP) and base.startswith("self.") and self.chance(0.6):
            u = self.d6_map_update(base, kt, vt, d, env, st)
            if u is not None: return u
        if c < 0.40:
            key = self.expr(kt, d - 1, env, st)
            val = self.expr(vt, d - 1, env, st)
            if key is not None and val is not None:
                return f"{base}.update({key}, {val})"
        if c < 0.52:
            key = self.expr(kt, d - 1, env, st)
            if key is not None:
                return f"{base}.remove({key})"
        if c < 0.68:
            val = self.expr(vt, d - 1, env + [("k", kt)], st)
            if val is not None:
                return f"{{ k -> {val} for k: {src_ty(kt)} }}"
        if c < 0.78 and kt[0] != "node" and "partial_map" not in self.avoid:
            val = self.expr(vt, d - 1, env + [("k", kt)], st)
            if val is not None:
                return f"{{ k -> {val} for k in {self.key_subset(kt)} }}"
        return base

    def updates(self, env):
        upd = []
        for (n, t) in self.fields:
            if self.chance(0.5):
                e = self.expr(t, 3, env, ["self"])
                if e is not None:
                    upd.append(f"{n}: {e}")
        if not upd:
            (n, t) = self.fields[0]
            e = self.expr(t, 2, env, ["self"])
            upd.append(f"{n}: {e if e is not None else 'self.' + n}")
        return upd

    # --- the model ---------------------------------------------------------------------
    def model(self):
        r = self.r
        nf = r.randint(2, 5)
        for i in range(nf):
            self.fields.append((f"f{i}", self.field_type()))
        if self.focus == "wide":
            # One multi-word bitset field (65..=512 elements; RFD0010's WideSet) in every model.
            i = r.randrange(nf)
            self.fields[i] = (f"f{i}", ("set", self.pick([("range", 0, 99), ("range", 0, 127), ("range", 0, 200)])))
        uses = {t[0] for (_, t) in self.fields}
        for (_, t) in self.fields:
            if t[0] in ("set", "map"):
                uses |= {x[0] for x in t[1:]}
        out = []
        out.append("type R1 = 0..=1;")
        out.append("type R3 = 0..=3;")
        out.append("type R20 = 0..=20;")
        out.append("type V = | Nil | Val(0..=19)")
        out.append("struct Q { a: 0..=4, c: 0..=4 }")
        out.append("type Phase = | A | B | C")
        out.append("type Opt = | No | Yes(0..=2)")
        out.append("type Node;")
        out.append("struct Pair { a: 0..=3, b: Bool }")
        out.append("const SUCC: Map<0..=3, Set<0..=3>> = { 0 -> {1, 2}, 1 -> {3}, 2 -> {}, 3 -> {0, 3} };")
        out.append("")
        out.append("struct State {")
        for (n, t) in self.fields:
            out.append(f"    {n}: {src_ty(t)},")
        pads = []
        left = self.pad
        while left > 0:
            b = min(left, 30)
            pads.append((f"pad{len(pads)}", b))
            left -= b
        for (n, b) in pads:
            out.append(f"    {n}: 0..={(1 << b) - 1},")
        out.append("}")
        out.append("")
        out.append("impl State {")
        # init: constants, nondeterministic over Node for node-typed fields
        node_fields = [n for (n, t) in self.fields if t == NODE]
        init_vals = []
        for (n, t) in self.fields:
            init_vals.append(f"{n}: {'n0' if t == NODE else self.const(t)}")
        for (n, b) in pads:
            init_vals.append(f"{n}: {self.r.randint(0, (1 << b) - 1)}")
        body = "State { " + ", ".join(init_vals) + " }"
        if node_fields:
            body = f"any n0: Node {{ {body} }}"
        out.append(f"    action init() -> State {{ {body} }}")
        # actions
        nacts = r.randint(1, 4)
        calls = []
        for ai in range(nacts):
            param = self.chance(0.4)
            env = [("n", NODE)] if param else []
            lines = []
            for _ in range(r.randint(0, 2)):
                lines.append(f"        require {self.bool_expr(2, env, ['self'])};")
            if self.chance(0.25):
                lt = self.pick([INT, BOOL] + [t for (_, t) in self.fields if t[0] in ('set', 'opt', 'pair')])
                lv = self.expr(lt, 2, env, ["self"])
                if lv is not None:
                    lines.append(f"        let v = {lv};")
                    env = env + [("v", lt)]
            if self.chance(0.3) and "lazy_let" not in self.avoid:
                lines.append(f"        require {self.bool_expr(2, env, ['self'])};")
            upd = []
            for (n, t) in self.fields:
                if self.chance(0.5):
                    e = self.expr(t, 3, env, ["self"])
                    if e is not None:
                        upd.append(f"{n}: {e}")
            if not upd:
                (n, t) = self.fields[0]
                e = self.expr(t, 2, env, ["self"])
                upd.append(f"{n}: {e if e is not None else 'self.' + n}")
            succ = lambda e: "Self { ..self, " + ", ".join(self.updates(e)) + " }"
            shape = r.random()
            set_fields = [(n, t) for (n, t) in self.fields if t[0] == "set"]
            opt_fields = [(n, t) for (n, t) in self.fields if t[0] == "option"]
            small_sets = [(n, t) for (n, t) in set_fields if t[1][0] in ("range", "phase", "node") and
                          (t[1][0] != "range" or t[1][2] - t[1][1] < 5)]
            if self.focus == "d6" and self.chance(0.35):
                # Bind an element of a runtime Set<Int>: a literal of computed elements, a runtime
                # range, or a constant range minus a literal (d6c7b13's SetElems and BitRange).
                lines.append(f"        any xa in {self.int_src(env, ['self'])} {{ {succ(env + [('xa', INT)])} }}")
            elif shape < 0.15 and set_fields:
                # Bind an element of a runtime set (unrolled over the element domain on the GPU).
                n, t = self.pick(set_fields)
                lines.append(f"        any xa in self.{n} {{ {succ(env + [('xa', t[1])])} }}")
            elif shape < 0.25:
                lines.append(f"        if {self.bool_expr(2, env, ['self'])} {{ {succ(env)} }} else {{ {succ(env)} }}")
            elif shape < 0.33 and opt_fields:
                n, t = self.pick(opt_fields)
                lines.append(f"        match self.{n} {{ Some(w) => {succ(env + [('w', ('range', 0, t[1]))])}, None => {succ(env)} }}")
            elif shape < 0.40 and small_sets:
                n, t = self.pick(small_sets)
                lines.append(f"        any sub in self.{n}.subsets() {{ Self {{ ..self, {n}: sub }} }}")
            elif shape < 0.45:
                lines.append(f"        any {{ {succ(env)}, {succ(env)} }}")
            else:
                lines.append("        Self { ..self, " + ", ".join(upd) + " }")
            sig = "(self, n: Node)" if param else "(self)"
            out.append(f"    action a{ai}{sig} -> State {{")
            out.extend(lines)
            out.append("    }")
            if self.chance(0.6):
                if param:
                    q = self.pick(["exists", "all"])
                    self.enabled_ok.append(f"({q} ne: Node {{ enabled(self.a{ai}(ne)) }})")
                else:
                    self.enabled_ok.append(f"{self.pick(['', '!'])}enabled(self.a{ai}())")
            calls.append(f"any n: Node {{ self.a{ai}(n) }}" if param else f"self.a{ai}()")
        out.append("    action next(self) -> State { any { " + ", ".join(calls) + " } }")
        # invariants, step properties, constraints
        invs = []
        for ii in range(r.randint(1, 3)):
            c = r.random()
            b = lambda: self.bool_expr(2, [], ['self'])
            if c < 0.45:
                body = f"!({b()} && {b()} && {b()})"
            elif c < 0.80:
                body = f"({b()} ==> {b()})"
            else:
                body = self.bool_expr(3, [], ['self'])
            out.append(f"    fn inv{ii}(self) -> Bool {{ {body} }}")
            invs.append(f"State::inv{ii}")
        props = []
        plain = [ai for ai in range(nacts) if f"self.a{ai}()" in calls]
        if plain and self.chance(0.2):
            terms = " || ".join(f"steps_to(self.a{ai}(), next)" for ai in r.sample(plain, r.randint(1, len(plain))))
            out.append(f"    fn sp1(self, next: State) -> Bool {{ (next == self) || {terms} }}")
            props.append("State::sp1")
        if self.chance(0.35):
            body = self.bool_expr(3, [], ['self', 'next'])
            if "stutter" in self.avoid:
                body = f"(next == self) || ({body})"
            out.append(f"    fn sp0(self, next: State) -> Bool {{ {body} }}")
            props.append("State::sp0")
        cons = []
        if self.chance(0.3):
            out.append(f"    fn c0(self) -> Bool {{ {self.bool_expr(2, [], ['self'])} }}")
            cons.append("State::c0")
        # Seq fields get a length bound so the state space stays finite (sometimes past a capacity).
        for (n, t) in self.fields:
            if t[0] == "seq":
                k = self.pick([2, 3, 4, 8])
                out.append(f"    fn blen_{n}(self) -> Bool {{ self.{n}.len() <= {k} }}")
                cons.append(f"State::blen_{n}")
        # Unbounded Int fields get a bound so the state space stays finite.
        for (n, t) in self.fields:
            if t == INT:
                k = self.pick([3, 5, 12, 40, 200])
                out.append(f"    fn bound_{n}(self) -> Bool {{ self.{n} <= {k} && self.{n} >= -{k} }}")
                cons.append(f"State::bound_{n}")
        scons = []
        if self.chance(0.2):
            out.append(f"    fn sc0(self, next: State) -> Bool {{ {self.bool_expr(2, [], ['self', 'next'])} }}")
            scons.append("State::sc0")
        deadlock = self.chance(0.4)
        term = None
        if deadlock and self.chance(0.4):
            out.append(f"    fn term(self) -> Bool {{ {self.bool_expr(2, [], ['self'])} }}")
            term = "State::term"
        out.append("}")
        out.append("")
        nodes = ", ".join(f"n{i + 1}" for i in range(self.nodes))
        out.append("model m {")
        out.append(f"    type Node = {{{nodes}}};")
        out.append("    init = State::init;")
        out.append("    next = State::next;")
        out.append(f"    invariants = [{', '.join(invs)}];")
        if props: out.append(f"    step_properties = [{', '.join(props)}];")
        if cons: out.append(f"    constraints = [{', '.join(cons)}];")
        if scons: out.append(f"    step_constraints = [{', '.join(scons)}];")
        out.append(f"    deadlock = {'true' if deadlock else 'false'};")
        if term: out.append(f"    terminal = {term};")
        out.append("}")
        return "\n".join(out) + "\n"


# ---------------------------------------------------------------------------------------
VIOLATIONS = ("invariant", "property", "deadlock")


def claim(outcome):
    """(kind, name, depth) of a violation outcome, or None. A type invariant keeps only its field:
    the engine prints `invariant:State.f: 0..=3@N`, spock_gpu `invariant:f@N`."""
    kind = outcome.split(":")[0].split("@")[0]
    if kind not in VIOLATIONS or "@" not in outcome:
        return None
    head, _, depth = outcome.rpartition("@")
    name = head.partition(":")[2]
    if name.startswith("State.") and ": " in name:
        name = name[len("State."):].split(":")[0]
    return (kind, name, int(depth) if depth.isdigit() else depth)


def single_property_spec(spec, c):
    """The spec with one property only: the claimed invariant or step property, or deadlock, or
    none of them for a type invariant (those can't be switched off). The model block is last."""
    kind, name, _ = c
    drop = ("invariants = [", "step_properties = [", "deadlock = ") + (("terminal = ",) if kind != "deadlock" else ())
    lines = [l for l in spec.split("\n") if not l.strip().startswith(drop)]
    end = max(i for i, l in enumerate(lines) if l.strip() == "}")
    add = []
    if kind == "invariant" and "::" in name:
        add.append(f"    invariants = [{name}];")
    if kind == "property":
        add.append(f"    step_properties = [{name}];")
    add.append(f"    deadlock = {'true' if kind == 'deadlock' else 'false'};")
    return "\n".join(lines[:end] + add + lines[end:])


def rechecks(rows, backends):
    """Violation claims to recheck one at a time: when the engine and a GPU backend both report a
    violation but not the same (kind, property, depth), either could be the order-dependent pick
    among several real violations at one depth, or one of them is wrong (a spurious GPU violation
    hiding behind a real one, or a GPU that missed the shallower one). Alone, a property has one
    answer, and classify() judges it as usual."""
    by = {r.get("backend"): r for r in rows}
    cc = claim(by.get("cpu", {}).get("outcome", ""))
    if cc is None:
        return []
    out = []
    for b in backends:
        gc = claim(by.get(b, {}).get("outcome", ""))
        if gc is not None and gc != cc:
            for c in (cc, gc):
                if (c[0], c[1]) not in [(x[0], x[1]) for x in out]:
                    out.append(c)
    return out


SLOW_JIT_MS = 5000.0


def classify(rows, backends):
    """Findings (kind, detail) from gpucheck's JSON rows."""
    by = {r.get("backend"): r for r in rows}
    cpu = by.get("cpu")
    if not cpu or "outcome" not in cpu:
        return [], "no-cpu"
    co = cpu["outcome"]
    ckind = co.split(":")[0].split("@")[0]
    findings = []
    for b in backends:
        g = by.get(b)
        if g is None:
            continue
        if "ineligible" in g or "seed_done" in g or "pack_error" in g:
            continue
        if "run_error" in g:
            findings.append(("P2 GPU-RUN-ERROR", f"{b}: {g['run_error'][:300]}"))
            continue
        go = g.get("outcome", "")
        # All fall back to the CPU in spock_gpu::check: an Int past 32 bits, a runtime set
        # element outside its finite GPU domain (SetDomainExceeded), and a loop with runtime
        # bounds wider than the per-thread budget (LoopBudgetExceeded, fault 10).
        if go in ("overflow_32", "set_domain", "loop_budget"):
            continue
        gkind = go.split(":")[0].split("@")[0]
        jit = g.get("compile_ms")
        if SLOW_JIT_MS and isinstance(jit, (int, float)) and jit > SLOW_JIT_MS:
            findings.append(("P3 GPU-SLOW-JIT", f"{b}: compile {jit:.0f} ms (over {SLOW_JIT_MS:.0f})"))
        if gkind == "ok":
            if ckind in ("invariant", "property", "deadlock"):
                findings.append(("P0 GPU-OK-BUT-VIOLATED", f"{b}: ok; cpu: {co}"))
            elif ckind == "error":
                findings.append(("P2 GPU-OK-BUT-ERROR", f"{b}: ok; cpu: {co}"))
            elif ckind == "ok":
                gc = (g.get("distinct"), g.get("generated"), g.get("depth"))
                cc = (cpu.get("distinct"), cpu.get("generated"), cpu.get("depth"))
                if gc != cc:
                    findings.append(("P2 GPU-COUNTS", f"{b}: {gc}; cpu: {cc}"))
        else:
            if ckind == "ok":
                findings.append(("P2 GPU-SPURIOUS", f"{b}: {go}; cpu: ok"))
            elif gkind in ("invariant", "property", "deadlock") and ckind in ("invariant", "property", "deadlock"):
                gd = go.rsplit("@", 1)[-1]
                cd = co.rsplit("@", 1)[-1]
                # gpucheck prints the engine's trace length (states) and the GPU's level depth.
                if gd.isdigit() and cd.isdigit() and int(gd) != int(cd):
                    findings.append(("P3 GPU-DEPTH", f"{b}: {go}; cpu: {co}"))
    return findings, None


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    root = common.repo_root() or "."
    ap.add_argument("--gpucheck", default=os.environ.get("GPUCHECK", os.path.join(root, "target/release/examples/gpucheck")))
    ap.add_argument("--seeds", default="0:300")
    ap.add_argument("--jobs", type=int, default=3)
    ap.add_argument("--timeout", type=int, default=120)
    ap.add_argument("--backends", default="packed,metal")
    ap.add_argument("--avoid", default="", help="comma-separated known triggers to leave out, or `all`: " + ", ".join(KNOWN))
    ap.add_argument("--out", default=None)
    ap.add_argument("--max-rss-mb", type=int, default=4096,
                    help="kill a gpucheck run past this resident memory (MiB); the machine is shared")
    ap.add_argument("--focus", choices=["wide", "d6"], default=None,
                    help="bias generation: `wide` puts a multi-word Set<0..=99|127|200> field in every model; "
                         "`d6` adds runtime Set<Int> literals, runtime ranges, `.flatten()` and dynamic-key "
                         "updates of struct- and tuple-valued maps (spock_gpu d6c7b13)")
    ap.add_argument("--slow-jit-ms", type=float, default=SLOW_JIT_MS,
                    help="report a GPU compile slower than this as P3 GPU-SLOW-JIT; 0: never")
    a = ap.parse_args()
    globals()["SLOW_JIT_MS"] = a.slow_jit_ms
    a.out = common.out_dir("gpu_fuzz", a.out)
    if not os.path.exists(a.gpucheck):
        ap.error(f"no gpucheck at {a.gpucheck}: build it with `cargo gc build --release -p spock_gpu --example gpucheck` "
                 "(see redteam/README.md), or pass --gpucheck / set $GPUCHECK")
    lo, hi = (int(x) for x in a.seeds.split(":"))
    avoid = frozenset(KNOWN if a.avoid == "all" else [x for x in a.avoid.split(",") if x])
    bad = avoid - set(KNOWN)
    if bad:
        ap.error(f"--avoid: unknown {', '.join(sorted(bad))} (known: {', '.join(KNOWN)})")
    backends = a.backends.split(",")
    os.makedirs(a.out, exist_ok=True)
    work = os.path.join(a.out, "work")
    os.makedirs(work, exist_ok=True)
    tally, inel, cpu_outcomes, modes = Counter(), Counter(), Counter(), Counter()

    def one(seed):
        # Regenerate (deterministically) while the engine stops at an initial state: those
        # models never reach the GPU, since spock_engine::seed decides them.
        path = os.path.join(work, f"seed_{seed}.spock")
        for attempt in range(8):
            spec = Gen(random.Random(seed * 1000 + attempt), avoid, focus=a.focus).model()
            with open(path, "w") as f:
                f.write(spec)
            code, stdout, _ = common.run([a.gpucheck, path, "--backends", "cpu", "--workers", "1"], timeout=a.timeout,
                                         max_rss_mb=a.max_rss_mb)
            cpu_rc = code
            row = next((json.loads(l) for l in (stdout or "").splitlines() if l.startswith("{")), {})
            if row.get("backend") == "cpu" and row.get("depth", 0) > 1:
                break
        t0 = time.time()
        code, stdout, stderr = common.run([a.gpucheck, path, "--backends", "cpu," + ",".join(backends), "--workers", "2"],
                                          timeout=a.timeout, max_rss_mb=a.max_rss_mb)
        rows = [json.loads(l) for l in (stdout or "").splitlines() if l.startswith("{")]
        res = {"seed": seed, "rc": code, "cpu_rc": cpu_rc, "rows": rows, "s": round(time.time() - t0, 2), "rechecks": []}
        for c in rechecks(rows, backends):
            single = single_property_spec(spec, c)
            spath = os.path.join(work, f"seed_{seed}_{c[0]}_{c[1].replace(':', '_')}.spock")
            with open(spath, "w") as f:
                f.write(single)
            rc2, out2, _ = common.run([a.gpucheck, spath, "--backends", "cpu," + ",".join(backends), "--workers", "2"],
                                      timeout=a.timeout, max_rss_mb=a.max_rss_mb)
            res["rechecks"].append({"claim": list(c), "rc": rc2, "spec": single,
                                    "rows": [json.loads(l) for l in (out2 or "").splitlines() if l.startswith("{")]})
            os.remove(spath)
        return seed, spec, path, res, (stderr or "")[-800:]

    with open(os.path.join(a.out, "findings.jsonl"), "w") as fout, cf.ThreadPoolExecutor(a.jobs) as ex:
        for seed, spec, path, res, err in ex.map(one, range(lo, hi)):
            rows = res["rows"]
            keep = False
            if res["rc"] == "rss" and res["cpu_rc"] == "rss":
                tally["cpu-rss"] += 1  # the engine alone passed the cap: a big model, not a finding
            elif res["rc"] == "rss":
                tally["P1 GPU-RSS"] += 1
                fout.write(json.dumps({"seed": seed, "kind": "P1 GPU-RSS", "detail": err, "rows": rows, "spec": spec}) + "\n")
                keep = True
            elif res["rc"] == "timeout":
                tally["timeout"] += 1
            elif any(r.get("backend") == "load" for r in rows):
                tally["load-error"] += 1
            elif res["rc"] not in (0,) and not rows:
                tally["P1 GPU-CRASH"] += 1
                fout.write(json.dumps({"seed": seed, "kind": "P1 GPU-CRASH", "detail": err, "spec": spec}) + "\n")
                keep = True
            else:
                if res["rc"] not in (0,):
                    tally["P1 GPU-CRASH"] += 1
                    fout.write(json.dumps({"seed": seed, "kind": "P1 GPU-CRASH", "detail": err, "rows": rows, "spec": spec}) + "\n")
                    keep = True
                fs, why = classify(rows, backends)
                cpu = next((r for r in rows if r.get("backend") == "cpu"), {})
                cpu_outcomes[cpu.get("outcome", "?").split(":")[0].split("@")[0]] += 1
                for r in rows:
                    if "ineligible" in r:
                        inel[r["ineligible"][:70]] += 1
                eligible = any(r.get("backend") in backends and "outcome" in r for r in rows)
                tally["eligible" if eligible else "ineligible"] += 1
                bits = next((r.get("total_bits") for r in rows if r.get("backend") == "metal" and "total_bits" in r), None)
                if eligible and bits is not None:
                    modes["quot32" if bits <= 52 else "inline62" if bits <= 62 else "slab"] += 1
                for kind, detail in fs:
                    tally[kind] += 1
                    fout.write(json.dumps({"seed": seed, "kind": kind, "detail": detail, "rows": rows, "spec": spec}) + "\n")
                    keep = True
                for rc in res["rechecks"]:
                    tally["rechecked"] += 1
                    if rc["rc"] in ("timeout", "rss"):
                        tally[f"recheck-{rc['rc']}"] += 1
                        continue
                    cl = "{}:{}@{}".format(*rc["claim"])
                    for kind, detail in classify(rc["rows"], backends)[0]:
                        tally[kind] += 1
                        fout.write(json.dumps({"seed": seed, "kind": kind, "detail": f"{detail} (alone: {cl})",
                                               "rows": rc["rows"], "spec": rc["spec"], "original_rows": rows}) + "\n")
                        keep = True
            fout.flush()
            if not keep:
                os.remove(path)
    print(json.dumps({"tally": dict(tally), "cpu": dict(cpu_outcomes), "metal_kernels": dict(modes)}, sort_keys=True))
    print("ineligible reasons:", json.dumps(dict(inel.most_common(12)), indent=1))
    sys.exit(1 if any(k.startswith(("P0", "P1", "P2", "P3")) for k in tally) else 0)


if __name__ == "__main__":
    main()
