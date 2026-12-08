#!/usr/bin/env python3
"""Translate a FuzzTLA module, as Apalache's typed JSON IR, into a Spock spec.

    tla2spock.py FuzzInput.json [FuzzInput.cfg] > FuzzInput.spock

This is a test tool (the spock binary reads no TLA+). It covers the fragment FuzzTLA
generates with `properties = false` and `apalache = false`: a module with state variables,
`Init`, `Next` and an invariant `Inv`, auxiliary and action operators, LET, LAMBDA and
higher-order operator parameters. It keeps TLC's semantics where they differ from Spock's:

- Integers are TLC's: 32-bit, and an overflow, a literal outside that range, `\\div` or `%`
  by a nonpositive divisor, `^` with a negative exponent and `0^0` are errors. `\\div` floors.
- Operators, LET definitions and LAMBDAs are expanded where they are applied, so their
  arguments are evaluated only where used, as TLC evaluates them (call by name).
- `[x \\in S |-> e][a]` evaluates only `e` at `a`, as TLC's lazy functions do.
- `CASE` takes the first true guard; no true guard and no OTHER is an error.
- Strings and model values become variant constructors, ordered by their text.
- Sequences are 1-indexed in TLA+ and 0-indexed in Spock; `SubSeq` follows TLC.

What it can't translate exits 3 with `unsupported: ...` on stderr.
"""
import json
import re
import sys

sys.setrecursionlimit(100000)

INT_MIN, INT_MAX = -(2**31), 2**31 - 1  # TLC's range


# TLC evaluates a constant-level invariant once, before any state: FALSE fails the check
# ("The invariant of Inv is equal to FALSE"), even with no initial state, and an evaluation
# error there is ignored (the invariant is then checked on states as usual). The translation
# makes each one an assumption; spock_tlc.py maps a false one to 75, and on an error in one,
# checks again without them (assume_constants=False). Level is syntactic, as SANY's: LET definitions and unused arguments count.
CONSTANT_INVARIANTS = True


class Unsupported(Exception):
    pass


# --- Apalache type strings -------------------------------------------------------------

class TypeParser:
    TOKEN = re.compile(r"\s*(->|=>|<<|>>|[(){},:]|[A-Za-z_][A-Za-z0-9_]*)")

    def __init__(self, text):
        self.toks = []
        pos = 0
        text = text.strip()
        while pos < len(text):
            m = self.TOKEN.match(text, pos)
            if not m:
                raise Unsupported(f"type {text!r}")
            self.toks.append(m.group(1))
            pos = m.end()
        self.i = 0

    def peek(self):
        return self.toks[self.i] if self.i < len(self.toks) else None

    def take(self, want=None):
        t = self.peek()
        if want is not None and t != want:
            raise Unsupported(f"type: expected {want}, got {t} in {' '.join(self.toks)}")
        self.i += 1
        return t

    def parse(self):
        t = self.typ()
        if self.peek() is not None:
            raise Unsupported(f"type: trailing {' '.join(self.toks[self.i:])}")
        return t

    def typ(self):
        t = self.take()
        if t in ("Int", "Bool", "Str"):
            return (t,)
        if t in ("Set", "Seq"):
            self.take("(")
            a = self.typ()
            self.take(")")
            return (t, a)
        if t == "<<":
            items = []
            if self.peek() != ">>":
                items.append(self.typ())
                while self.peek() == ",":
                    self.take()
                    items.append(self.typ())
            self.take(">>")
            return ("Tuple", tuple(items))
        if t == "{":
            fields = []
            while self.peek() != "}":
                name = self.take()
                if self.peek() != ":":
                    raise Unsupported("row-typed record")
                self.take(":")
                fields.append((name, self.typ()))
                if self.peek() == ",":
                    self.take()
            self.take("}")
            return ("Rec", tuple(sorted(fields)))
        if t == "(":
            if self.peek() == ")":
                self.take()
                self.take("=>")
                return ("Oper", (), self.typ())
            first = self.typ()
            if self.peek() == "->":
                self.take()
                res = self.typ()
                self.take(")")
                return ("Fun", first, res)
            args = [first]
            while self.peek() == ",":
                self.take()
                args.append(self.typ())
            self.take(")")
            self.take("=>")
            return ("Oper", tuple(args), self.typ())
        if t == "Variant":
            raise Unsupported("variants")
        if re.fullmatch(r"[A-Z_][A-Z0-9_]*", t):
            return ("Atom", t)
        raise Unsupported(f"type {t}")


_type_cache = {}


def parse_type(text):
    if text not in _type_cache:
        _type_cache[text] = TypeParser(text).parse()
    return _type_cache[text]


# --- the translator --------------------------------------------------------------------

class Translator:
    def __init__(self, module):
        self.decls = {d["name"]: d for d in module["declarations"]}
        self.vars = [d for d in module["declarations"] if d["kind"] == "TlaVarDecl"]
        if any(d["kind"] == "TlaConstDecl" for d in module["declarations"]):
            raise Unsupported("CONSTANT declarations")
        self.structs = {}  # Tuple/Rec type -> struct name
        self.struct_order = []
        self.atoms = {}  # atom type name -> set of literal texts
        self.helpers = {}  # (kind, type) -> name
        self.helper_order = []
        self.type_ids = {}
        self.fresh = 0
        self.big_literal = False
        self.assume_constants = True

    # names
    def new_name(self, base):
        self.fresh += 1
        base = re.sub(r"[^A-Za-z0-9_]", "_", base)
        return f"{base}_{self.fresh}"

    def type_id(self, t):
        if t not in self.type_ids:
            self.type_ids[t] = len(self.type_ids)
        return self.type_ids[t]

    # types
    def sp(self, t):
        k = t[0]
        if k == "Int":
            return "Int"
        if k == "Bool":
            return "Bool"
        if k == "Str":
            self.atoms.setdefault("Str", set())
            return "Str"
        if k == "Atom":
            self.atoms.setdefault(t[1], set())
            return "U_" + t[1]
        if k == "Set":
            return f"Set<{self.sp(t[1])}>"
        if k == "Seq":
            return f"Seq<{self.sp(t[1])}>"
        if k == "Fun":
            return f"Map<{self.sp(t[1])}, {self.sp(t[2])}>"
        if k in ("Tuple", "Rec"):
            if t not in self.structs:
                name = ("Tup_" if k == "Tuple" else "Rec_") + str(len(self.structs))
                self.structs[t] = name
                # declare the field types too (and after, so their structs come first)
                for _, ft in self.fields(t):
                    self.sp(ft)
                self.struct_order.append(t)
            return self.structs[t]
        raise Unsupported(f"type {t}")

    @staticmethod
    def fields(t):
        if t[0] == "Tuple":
            return [(f"_{i + 1}", ft) for i, ft in enumerate(t[1])]
        return list(t[1])

    def atom(self, t, text):
        tname = "Str" if t[0] == "Str" else t[1]
        self.atoms.setdefault(tname, set()).add(text)
        return self.atom_name(tname, text)

    def atom_names(self):
        # Constructors in TLC's string order (Java compareTo: UTF-16 code units).
        out = {}
        for tname, texts in self.atoms.items():
            ordered = sorted(texts, key=lambda s: s.encode("utf-16-be"))
            out[tname] = {s: f"{'S' if tname == 'Str' else 'M_' + tname}_{i}" for i, s in enumerate(ordered)}
        return out

    def atom_name(self, tname, text):
        # Placeholder resolved after the whole module is seen, since the order depends on
        # every literal.
        return f"\x00ATOM:{tname}:{json.dumps(text)}\x00"

    def helper(self, kind, t):
        key = (kind, t)
        if key not in self.helpers:
            name = f"{kind}_{self.type_id(t)}"
            self.helpers[key] = name
            self.helper_order.append(key)
            self.sp(t)
        return self.helpers[key]

    def fail(self, t):
        return self.helper("fail", t) + "()"

    # --- expressions: e is an IR node, env maps IR names to bindings -----------------
    #   ("val", text): a value (bound variable, or a value parameter's argument text)
    #   ("op", params, body, env): an operator, its parameters and the env it closes over
    #   ("state", field): a state variable; ("prime", field): handled by ctx

    def expr(self, e, env, ctx):
        k = e["kind"]
        t = parse_type(e["type"]) if "type" in e else None
        if k == "ValEx":
            return self.value(e["value"], t)
        if k == "NameEx":
            return self.name(e["name"], env, ctx)
        if k == "LetInEx":
            env = dict(env)
            for d in e["decls"]:
                env[d["name"]] = ("op", d["formalParams"], d["body"], env)
            return self.expr(e["body"], env, ctx)
        if k == "OperEx":
            return self.oper(e, t, env, ctx)
        raise Unsupported(f"expression kind {k}")

    def value(self, v, t):
        k = v["kind"]
        if k == "TlaInt":
            n = v["value"]
            n = int(n["bigInt"]) if isinstance(n, dict) else int(n)
            if n <= INT_MIN or n > INT_MAX:  # FuzzTLA prints INT_MIN as -(2^31), too big for TLC
                # TLC refuses the module ("can't handle a number this big") wherever the
                # literal stands; spock_tlc.py answers so without running spock.
                self.big_literal = True
                return self.fail(("Int",))
            return str(n) if n >= 0 else f"({n})"
        if k == "TlaBool":
            return "true" if v["value"] else "false"
        if k == "TlaStr":
            if t is None or t[0] not in ("Str", "Atom"):
                raise Unsupported("string of a non-string type")
            if t[0] == "Atom" and not v["value"].endswith("_OF_" + t[1]):
                raise Unsupported("model value literal")
            return self.atom(t, v["value"])
        if k == "TlaBoolSet":
            return "{false, true}"
        if k in ("TlaIntSet", "TlaNatSet", "TlaStrSet"):
            # Only membership in these is translated (see SET_IN); TLC can't enumerate them.
            return self.fail(t)
        raise Unsupported(f"value {k}")

    def name(self, n, env, ctx):
        b = env.get(n)
        if b is None:
            d = self.decls.get(n)
            if d is None:
                raise Unsupported(f"unknown name {n}")
            if d["kind"] == "TlaVarDecl":
                return ctx.read(n)
            if d["kind"] == "TlaOperDecl":
                if d["formalParams"]:
                    raise Unsupported(f"operator {n} used as a value")
                return self.expr(d["body"], {}, ctx)
            raise Unsupported(f"name {n}")
        if b[0] == "val":
            return b[1]
        if b[0] == "op":
            if b[1]:
                raise Unsupported(f"operator {n} used as a value")
            return self.expr(b[2], b[3], ctx)
        raise Unsupported(f"binding {b[0]}")

    def lookup_op(self, n, env):
        b = env.get(n)
        if b is not None:
            if b[0] != "op":
                raise Unsupported(f"{n} applied but not an operator")
            return b
        d = self.decls.get(n)
        if d is None or d["kind"] != "TlaOperDecl":
            raise Unsupported(f"unknown operator {n}")
        return ("op", d["formalParams"], d["body"], {})

    def op_arg(self, a, env, ctx):
        """The binding of an operator argument: an operator (a LAMBDA or a name) or a value."""
        if a["kind"] == "LetInEx" and len(a["decls"]) == 1 and a["body"]["kind"] == "NameEx" \
                and a["body"]["name"] == a["decls"][0]["name"] and a["decls"][0]["formalParams"]:
            d = a["decls"][0]
            return ("op", d["formalParams"], d["body"], env)
        if a["kind"] == "NameEx" and a.get("type", "").find("=>") >= 0:
            return self.lookup_op(a["name"], env)
        return ("val", self.paren(self.expr(a, env, ctx)))

    def apply(self, op, args, env, ctx, as_action=None):
        _, params, body, cenv = op
        if len(params) != len(args):
            raise Unsupported("operator arity")
        inner = dict(cenv)
        for p, a in zip(params, args):
            inner[p["name"]] = self.op_arg(a, env, ctx)
        if as_action is not None:
            return as_action(body, inner)
        return self.expr(body, inner, ctx)

    @staticmethod
    def paren(s):
        return s if re.fullmatch(r"[A-Za-z0-9_.]+|\(.*\)", s) and s.count("(") == s.count(")") else f"({s})"

    def bind(self, name_ex, env):
        if name_ex["kind"] != "NameEx":
            raise Unsupported("tuple binder")
        sname = self.new_name("b")
        env = dict(env)
        env[name_ex["name"]] = ("val", sname)
        return sname, env

    def oper(self, e, t, env, ctx):
        o = e["oper"]
        a = e["args"]
        X = lambda i, env=env: self.expr(a[i], env, ctx)
        P = lambda i, env=env: self.paren(self.expr(a[i], env, ctx))
        ints = ("Int",)

        if o == "OPER_APP":
            head = a[0]
            if head["kind"] != "NameEx":
                raise Unsupported("application of a non-name")
            return self.apply(self.lookup_op(head["name"], env), a[1:], env, ctx)
        # logic
        if o == "AND":
            return "(" + " && ".join(P(i) for i in range(len(a))) + ")" if a else "true"
        if o == "OR":
            return "(" + " || ".join(P(i) for i in range(len(a))) + ")" if a else "false"
        if o == "NOT":
            return f"!{P(0)}"
        if o == "IMPLIES":
            return f"({P(0)} ==> {P(1)})"
        if o == "EQUIV":
            return f"({P(0)} == {P(1)})"
        if o == "EQ":
            return f"({P(0)} == {P(1)})"
        if o == "NE":
            return f"({P(0)} != {P(1)})"
        if o == "IF_THEN_ELSE":
            return f"(if {P(0)} {{ {X(1)} }} else {{ {X(2)} }})"
        if o in ("CASE", "CASE_OTHER"):
            if o == "CASE_OTHER":
                other, pairs = X(0), a[1:]
            else:
                other, pairs = self.fail(t), a
            out = other
            for i in range(len(pairs) - 2, -1, -2):
                g = self.paren(self.expr(pairs[i], env, ctx))
                v = self.expr(pairs[i + 1], env, ctx)
                out = f"(if {g} {{ {v} }} else {{ {out} }})"
            return out
        # integers
        if o in ("LT", "GT", "LE", "GE"):
            op = {"LT": "<", "GT": ">", "LE": "<=", "GE": ">="}[o]
            return f"({P(0)} {op} {P(1)})"
        if o in ("PLUS", "MINUS", "MULT", "DIV", "MOD", "POW"):
            return f"{self.helper(o.lower(), ints)}({X(0)}, {X(1)})"
        if o == "UNARY_MINUS":
            return f"{self.helper('neg', ints)}({X(0)})"
        if o == "INT_RANGE":
            return f"({P(0)}..={P(1)})"
        # sets
        if o == "SET_ENUM":
            if not a:
                return self.helper("empty_set", t) + "()"
            if any(is_infinite(e) for e in a):
                # TLC holds Int as a value; Spock's sets are finite. Membership tests in such a
                # set are translated without it (see membership).
                raise Unsupported("Int, Nat or STRING as a set element")
            return "{" + ", ".join(X(i) for i in range(len(a))) + "}"
        if o in ("SET_IN", "SET_NOT_IN"):
            if is_infinite(a[0]):
                raise Unsupported("Int, Nat or STRING as a value")
            s = self.membership(a[0], a[1], env, ctx)
            return s if o == "SET_IN" else f"!{s}"
        if o == "SET_SUBSET_EQ":
            if is_infinite(a[0]):
                raise Unsupported("Int, Nat or STRING as a value")
            if lazy_set(a[1]):
                # TLC tests each element of the left set for membership in the right one.
                x = self.new_name("e")
                test = self.membership(None, a[1], env, ctx, xs=x)
                return f"(all {x} in {P(0)} {{ {test} }})"
            return f"({P(0)} <= {P(1)})"
        if o == "SET_UNION2":
            return f"({P(0)} | {P(1)})"
        if o == "SET_INTERSECT":
            # TLC enumerates the left set (the right one if only that is enumerable) and tests
            # membership in the other, so Int, Nat and STRING are fine on either side.
            left, right = (a[1], a[0]) if is_infinite(a[0]) and not is_infinite(a[1]) else (a[0], a[1])
            if is_infinite(left):
                return self.fail(t)
            if mentions_infinite(right):
                return self.filter(left, right, env, ctx)
            return f"({P(0)} & {P(1)})"
        if o == "SET_MINUS":
            if is_infinite(a[0]):
                return self.fail(t)
            if mentions_infinite(a[1]):
                return self.filter(a[0], a[1], env, ctx, keep=False)
            return f"({P(0)} - {P(1)})"
        if o == "SET_POWERSET":
            # TLC refuses to build a set of more than 1,000,000 elements: 2^20 subsets and up.
            v = self.new_name("s")
            return f"{{ let {v} = {P(0)}; if {v}.len() >= 20 {{ {self.fail(t)} }} else {{ {v}.subsets() }} }}"
        if o == "SET_UNARY_UNION":
            sub = a[0]
            if sub["kind"] == "OperEx" and sub["oper"] == "SET_POWERSET":
                # UNION SUBSET S is S. TLC builds it, summing its members' sizes with repeats
                # (n * 2^(n-1)), and refuses more than 1,000,000: from 17 elements on.
                v = self.new_name("s")
                return (f"{{ let {v} = {self.paren(self.expr(sub['args'][0], env, ctx))}; "
                        f"if {v}.len() >= 17 {{ {self.fail(t)} }} else {{ {v} }} }}")
            return f"{self.helper('union', t)}({X(0)})"
        if o == "SET_FILTER":
            dom = X(1)
            x, env2 = self.bind(a[0], env)
            return f"{{ {x} for {x} in {self.paren(dom)} if {self.expr(a[2], env2, ctx)} }}"
        if o == "SET_MAP":
            binders, env2, lets = self.binders(a[1:], env, ctx)
            comp = f"{{ {self.expr(a[0], env2, ctx)} for {binders} }}"
            return f"{{ {lets}{comp} }}" if lets else comp
        if o == "SET_TIMES":
            st = self.sp(t[1])
            names = [self.new_name("p") for _ in a]
            fields = ", ".join(f"_{i + 1}: {n}" for i, n in enumerate(names))
            # Every factor is evaluated, as in TLC, even when an earlier one is empty.
            ds = [self.new_name("d") for _ in a]
            lets = "".join(f"let {d} = {P(i)}; " for i, d in enumerate(ds))
            bs = ", ".join(f"{n} in {d}" for n, d in zip(names, ds))
            return f"{{ {lets}{{ {st} {{ {fields} }} for {bs} }} }}"
        if o == "FUN_SET":
            return f"maps({X(0)}, {X(1)})"
        if o == "FiniteSets!Cardinality":
            return f"{P(0)}.len()"
        if o == "FiniteSets!IsFiniteSet":
            if is_infinite(a[0]):
                return "false"
            return f"({P(0)} == {P(0)})"  # evaluates its operand, as TLC does
        # quantifiers and choice
        if o in ("EXISTS3", "FORALL3", "CHOOSE3"):
            dom = X(1)
            x, env2 = self.bind(a[0], env)
            body = self.expr(a[2], env2, ctx)
            kw = {"EXISTS3": "exists", "FORALL3": "all", "CHOOSE3": "choose"}[o]
            return f"({kw} {x} in {self.paren(dom)} {{ {body} }})"
        # functions, records, tuples, sequences
        if o == "FUN_CTOR":
            return self.fun_ctor(a, t, env, ctx)
        if o == "FUN_APP":
            return self.fun_app(a[0], a[1], env, ctx)
        if o == "DOMAIN":
            ft = parse_type(a[0]["type"])
            if ft[0] == "Fun":
                # Even for [x \\in S |-> e], TLC builds the function, evaluating e at every x.
                return f"{P(0)}.keys()"
            if ft[0] == "Seq":
                return f"(1..={P(0)}.len())"
            # The operand is evaluated, though its domain is known from its type: TLC
            # evaluates it, and it can fail.
            d = self.new_name("d")
            if ft[0] == "Tuple":
                dom = "{" + ", ".join(str(i + 1) for i in range(len(ft[1]))) + "}" if ft[1] else \
                    self.helper("empty_set", ("Set", ints)) + "()"
                return f"{{ let {d} = {X(0)}; if {d} == {d} {{ {dom} }} else {{ {dom} }} }}"
            if ft[0] == "Rec":
                dom = "{" + ", ".join(self.atom(("Str",), f) for f, _ in ft[1]) + "}"
                return f"{{ let {d} = {X(0)}; if {d} == {d} {{ {dom} }} else {{ {dom} }} }}"
            raise Unsupported("DOMAIN of " + str(ft))
        if o == "EXCEPT":
            return self.except_(a, env, ctx)
        if o == "TUPLE":
            if t[0] == "Seq":
                if not a:
                    return self.helper("empty_seq", t) + "()"
                return "[" + ", ".join(X(i) for i in range(len(a))) + "]"
            if t[0] == "Tuple":
                st = self.sp(t)
                return f"{st} {{ " + ", ".join(f"_{i + 1}: {X(i)}" for i in range(len(a))) + " }"
            raise Unsupported(f"tuple of type {t}")
        if o == "RECORD":
            st = self.sp(t)
            fs = []
            for i in range(0, len(a), 2):
                fs.append(f"{a[i]['value']['value']}: {X(i + 1)}")
            return f"{st} {{ " + ", ".join(fs) + " }"
        if o == "Sequences!Len":
            return f"{P(0)}.len()"
        if o == "Sequences!Head":
            return f"{P(0)}.head()"
        if o == "Sequences!Tail":
            return f"{P(0)}.tail()"
        if o == "Sequences!Append":
            return f"{P(0)}.push({X(1)})"
        if o == "Sequences!Concat":
            return f"({P(0)} ++ {P(1)})"
        if o == "Sequences!SubSeq":
            return f"{self.helper('subseq', t)}({X(0)}, {X(1)}, {X(2)})"
        if o == "Sequences!Seq":
            return self.fail(t)  # TLC can't enumerate Seq(S); membership is translated
        if o == "PRIME":
            if a[0]["kind"] == "NameEx" and a[0]["name"] in self.var_names() and a[0]["name"] not in env:
                return ctx.read_primed(a[0]["name"])
            # (e)': e with every variable read in the next state
            return self.expr(a[0], env, Primed(ctx))
        if o == "UNCHANGED":
            # UNCHANGED e is e' = e, for any state expression e
            return f"({self.paren(self.expr(a[0], env, Primed(ctx)))} == {self.paren(X(0))})"
        raise Unsupported(f"operator {o}")

    def mentions_variable(self, e, seen=None):
        """TLC's level, syntactically: whether `e` names a variable anywhere, LET definitions
        and unused operator arguments included, or through the definitions it applies."""
        seen = set() if seen is None else seen
        stack = [e]
        names = set(self.var_names())
        while stack:
            x = stack.pop()
            if isinstance(x, dict):
                if x.get("kind") == "NameEx":
                    n = x["name"]
                    if n in names:
                        return True
                    d = self.decls.get(n)
                    if d is not None and d["kind"] == "TlaOperDecl" and n not in seen:
                        seen.add(n)
                        stack.append(d["body"])
                stack.extend(v for k, v in x.items() if k != "type")
            elif isinstance(x, list):
                stack.extend(x)
        return False

    def var_names(self):
        return [v["name"] for v in self.vars]

    def only_variables(self, e):
        try:
            return all(v in self.var_names() for v in self.unchanged_vars(e))
        except Unsupported:
            return False

    def unchanged_vars(self, e):
        if e["kind"] == "NameEx":
            return [e["name"]]
        if e["kind"] == "OperEx" and e["oper"] == "TUPLE":
            out = []
            for x in e["args"]:
                out += self.unchanged_vars(x)
            return out
        raise Unsupported("UNCHANGED of an expression")

    def binders(self, pairs, env, ctx):
        """Binders `x in S, y in T`, and the lets that evaluate every domain first, as TLC does
        (an empty S does not spare T's errors)."""
        doms = [self.paren(self.expr(pairs[i + 1], env, ctx)) for i in range(0, len(pairs), 2)]
        if len(doms) > 1:
            ds = [self.new_name("d") for _ in doms]
            lets = "".join(f"let {d} = {x}; " for d, x in zip(ds, doms))
            doms = ds
        else:
            lets = ""
        env2 = dict(env)
        names = []
        for i in range(0, len(pairs), 2):
            n, env2 = self.bind(pairs[i], env2)
            names.append(n)
        return ", ".join(f"{n} in {d}" for n, d in zip(names, doms)), env2, lets

    def lazy_tuple_app(self, args, xs, ft, env, ctx):
        """<<e1, ..., en>>[i] where some ei is [x \\in S |-> b]: TLC builds that function lazily, so
        only its domain is evaluated unless i picks it. The other elements are evaluated as usual."""
        i = self.new_name("i")
        lets = [f"let {i} = {xs}; "]
        arms = []
        for k, e in enumerate(args):
            if is_fun_ctor(e):
                d = self.new_name("d")
                lets.append(f"let {d} = {self.paren(self.expr(e['args'][2], env, ctx))}; ")
                arms.append(f"if {i} == {k + 1} {{ {self.expr(e, env, ctx)} }}")
            else:
                v = self.new_name("v")
                lets.append(f"let {v} = {self.expr(e, env, ctx)}; ")
                arms.append(f"if {i} == {k + 1} {{ {v} }}")
        chain = " else { ".join(arms) + f" else {{ {self.fail(ft[1])} }}" + " }" * (len(arms) - 1)
        return "{ " + "".join(lets) + chain + " }"

    def filter(self, dom, s, env, ctx, keep=True):
        """{x \\in dom : x \\in s} (or \\notin): membership in s is tested per element, as TLC does."""
        x = self.new_name("e")
        d = self.paren(self.expr(dom, env, ctx))
        if lazy_set(s):
            test = self.membership(None, s, env, ctx, xs=x)
            lets = ""
            if s["kind"] == "OperEx" and s["oper"] == "SET_ENUM":
                # TLC evaluates the enumeration's elements even when dom is empty.
                finite = [e for e in s["args"] if not is_infinite(e)]
                if finite:
                    v = self.new_name("t")
                    lets = f"let {v} = {{{', '.join(self.expr(e, env, ctx) for e in finite)}}}; "
                    test = f"({x} in {v})"
        else:
            # TLC evaluates both operands, so an error in s shows even when dom is empty.
            v = self.new_name("t")
            lets = f"let {v} = {self.paren(self.expr(s, env, ctx))}; "
            test = f"({x} in {v})"
        comp = f"{{ {x} for {x} in {d} if {test if keep else '!' + test} }}"
        return f"{{ {lets}{comp} }}" if lets else comp

    def membership(self, x, s, env, ctx, xs=None):
        xs = self.paren(self.expr(x, env, ctx)) if xs is None else xs
        if s["kind"] == "ValEx":
            k = s["value"]["kind"]
            if k == "TlaIntSet" or k == "TlaStrSet" or k == "TlaBoolSet":
                return f"({xs} == {xs})"
            if k == "TlaNatSet":
                return f"({xs} >= 0)"
        if s["kind"] == "OperEx" and s["oper"] == "SET_ENUM" and any(is_infinite(e) for e in s["args"]):
            # x is a finite set here (an element of a set Spock can build), so it is none of the
            # infinite elements.
            finite = [e for e in s["args"] if not is_infinite(e)]
            if not finite:
                return f"({xs} != {xs})"
            return f"({xs} in {{{', '.join(self.expr(e, env, ctx) for e in finite)}}})"
        if s["kind"] == "OperEx" and s["oper"] == "SET_POWERSET":
            # TLC tests x \in SUBSET S as x \subseteq S, without building SUBSET S.
            return f"({xs} <= {self.paren(self.expr(s['args'][0], env, ctx))})"
        if s["kind"] == "OperEx" and s["oper"] == "Sequences!Seq":
            inner = self.paren(self.expr(s["args"][0], env, ctx))
            i = self.new_name("i")
            v = self.new_name("s")
            return f"{{ let {v} = {xs}; all {i} in 0..{v}.len() {{ {v}[{i}] in {inner} }} }}"
        return f"({xs} in {self.paren(self.expr(s, env, ctx))})"

    def fun_ctor(self, a, t, env, ctx):
        body = a[0]
        pairs = a[1:]
        if any(is_infinite(pairs[i]) for i in range(1, len(pairs), 2)):
            # TLC keeps [x \in Int |-> e] as a lazy function; Spock's maps are finite.
            raise Unsupported("function over Int, Nat or STRING as a value")
        if len(pairs) == 2:
            dom = self.paren(self.expr(pairs[1], env, ctx))
            x, env2 = self.bind(pairs[0], env)
            return f"{{ {x} -> {self.expr(body, env2, ctx)} for {x} in {dom} }}"
        # [x \in S, y \in T |-> e]: keys are tuples, our structs; bind the key whole.
        kt = t[1]
        st = self.sp(kt)
        names = [self.new_name("p") for _ in range(0, len(pairs), 2)]
        fields = ", ".join(f"_{i + 1}: {n}" for i, n in enumerate(names))
        ds = [self.new_name("d") for _ in names]
        lets = "".join(f"let {d} = {self.paren(self.expr(pairs[2 * i + 1], env, ctx))}; " for i, d in enumerate(ds))
        bs = ", ".join(f"{n} in {d}" for n, d in zip(names, ds))
        k = self.new_name("k")
        env2 = dict(env)
        for i in range(0, len(pairs), 2):
            if pairs[i]["kind"] != "NameEx":
                raise Unsupported("tuple binder")
            env2[pairs[i]["name"]] = ("val", f"{k}._{i // 2 + 1}")
        return f"{{ {lets}{{ {k} -> {self.expr(body, env2, ctx)} for {k} in {{ {st} {{ {fields} }} for {bs} }} }} }}"

    def fun_app(self, f, x, env, ctx):
        ft = parse_type(f["type"])
        if ft[0] == "Rec":
            return f"{self.paren(self.expr(f, env, ctx))}.{x['value']['value']}"
        if ft[0] == "Tuple":
            if x["kind"] != "ValEx":
                raise Unsupported("tuple index not a literal")
            return f"{self.paren(self.expr(f, env, ctx))}._{x['value']['value']}"
        xs = self.expr(x, env, ctx)
        if ft[0] == "Seq":
            if f["kind"] == "OperEx" and f["oper"] == "TUPLE" and any(is_fun_ctor(e) for e in f["args"]):
                return self.lazy_tuple_app(f["args"], xs, ft, env, ctx)
            return f"{self.paren(self.expr(f, env, ctx))}[{self.paren(xs)} - 1]"
        if ft[0] == "Fun":
            # TLC's [x \in S |-> e] is lazy: applying it evaluates e at one point only.
            if f["kind"] == "OperEx" and f["oper"] == "FUN_CTOR" and len(f["args"]) == 3 \
                    and f["args"][1]["kind"] == "NameEx":
                v = self.new_name("a")
                inside = self.membership(None, f["args"][2], env, ctx, xs=v)
                env2 = dict(env)
                env2[f["args"][1]["name"]] = ("val", v)
                body = self.expr(f["args"][0], env2, ctx)
                return f"{{ let {v} = {xs}; if {inside} {{ {body} }} else {{ {self.fail(ft[2])} }} }}"
            return f"{self.paren(self.expr(f, env, ctx))}[{xs}]"
        raise Unsupported(f"application of {ft}")

    def except_(self, a, env, ctx):
        base = self.expr(a[0], env, ctx)
        bt = parse_type(a[0]["type"])
        out = base
        for i in range(1, len(a), 2):
            acc = a[i]
            if not (acc["kind"] == "OperEx" and acc["oper"] == "TUPLE"):
                raise Unsupported("EXCEPT accessor")
            keys = acc["args"]
            v = self.new_name("e")
            newval = self.expr(a[i + 1], env, ctx)
            out = f"{{ let {v} = {out}; {self.update(v, bt, keys, newval, env, ctx)} }}"
        return out

    def update(self, cur, t, keys, newval, env, ctx):
        """`cur` (a name of type t) with the path `keys` set to `newval`; TLC leaves a value
        unchanged when a key is outside its domain."""
        if not keys:
            return newval
        k0, rest = keys[0], keys[1:]
        if t[0] == "Rec":
            f = k0["value"]["value"]
            ft = dict(t[1])[f]
            inner = self.new_name("e")
            return f"{{ let {inner} = {cur}.{f}; {self.sp(t)} {{ ..{cur}, {f}: {self.update(inner, ft, rest, newval, env, ctx)} }} }}"
        if t[0] == "Tuple":
            i = k0["value"]["value"]
            ft = t[1][i - 1]
            inner = self.new_name("e")
            return f"{{ let {inner} = {cur}._{i}; {self.sp(t)} {{ ..{cur}, _{i}: {self.update(inner, ft, rest, newval, env, ctx)} }} }}"
        ks = self.new_name("k")
        inner = self.new_name("e")
        kx = self.expr(k0, env, ctx)
        if t[0] == "Fun":
            sub = self.update(inner, t[2], rest, newval, env, ctx)
            return (f"{{ let {ks} = {kx}; if {ks} in {cur}.keys() {{ let {inner} = {cur}[{ks}]; "
                    f"{cur}.update({ks}, {sub}) }} else {{ {cur} }} }}")
        if t[0] == "Seq":
            sub = self.update(inner, t[1], rest, newval, env, ctx)
            return (f"{{ let {ks} = {kx}; if 1 <= {ks} && {ks} <= {cur}.len() {{ let {inner} = {cur}[{ks} - 1]; "
                    f"{cur}.update({ks} - 1, {sub}) }} else {{ {cur} }} }}")
        raise Unsupported(f"EXCEPT on {t}")

    # --- actions: continuation-passing over a conjunct list ---------------------------

    def action(self, conjuncts, env, st):
        """A Spock step block for the conjunction `conjuncts` followed by what `st` has
        left to do. `st` is the state of the branch: the variables assigned so far."""
        while conjuncts:
            c, env_c = conjuncts[0]
            rest = conjuncts[1:]
            k = c["kind"]
            if k == "LetInEx":
                env2 = dict(env_c)
                for d in c["decls"]:
                    env2[d["name"]] = ("op", d["formalParams"], d["body"], env2)
                conjuncts = [(c["body"], env2)] + rest
                continue
            if k == "OperEx":
                o, a = c["oper"], c["args"]
                if o == "AND":
                    conjuncts = [(x, env_c) for x in a] + rest
                    continue
                if o == "OR" and self.is_action(c, env_c):
                    arms = [self.action([(x, env_c)] + rest, env, st.copy()) for x in a]
                    return st.prefix() + "any { " + ", ".join(arms) + " }" + st.suffix()
                if o == "IF_THEN_ELSE" and self.is_action(c, env_c):
                    g = self.expr(a[0], env_c, st)
                    th = self.action([(a[1], env_c)] + rest, env, st.copy())
                    el = self.action([(a[2], env_c)] + rest, env, st.copy())
                    return st.prefix() + f"if {self.paren(g)} {th} else {el}" + st.suffix()
                if o == "EXISTS3" and self.is_action(c, env_c):
                    dom = self.expr(a[1], env_c, st)
                    x, env2 = self.bind(a[0], env_c)
                    st.stmts.append(f"let {x} = one_of({dom});")
                    conjuncts = [(a[2], env2)] + rest
                    continue
                if o == "OPER_APP" and self.is_action(c, env_c):
                    op = self.lookup_op(a[0]["name"], env_c)
                    body, inner = self.apply(op, a[1:], env_c, st, as_action=lambda b, i: (b, i))
                    conjuncts = [(body, inner)] + rest
                    continue
                if o == "UNCHANGED" and self.only_variables(a[0]):
                    for v in self.unchanged_vars(a[0]):
                        st.assign(v, st.read(v)) if v not in st.assigned else \
                            st.stmts.append(f"require {st.assigned[v]} == {st.read(v)};")
                    conjuncts = rest
                    continue
                if o in ("EQ", "SET_IN") and self.assigns(a[0], st):
                    if o == "EQ" and is_infinite(a[1]):
                        # TLC holds Int as a value until a state with it is built.
                        raise Unsupported("Int, Nat or STRING as a value")
                    v = self.target(a[0])
                    rhs = self.expr(a[1], env_c, st)
                    if o == "EQ":
                        st.assign(v, rhs)
                    else:
                        st.assign(v, f"one_of({rhs})")
                    conjuncts = rest
                    continue
            # a guard
            g = self.expr(c, env_c, st)
            st.stmts.append(f"require {g};")
            conjuncts = rest
        return st.finish()

    def target(self, lhs):
        if lhs["kind"] == "OperEx" and lhs["oper"] == "PRIME":
            return lhs["args"][0]["name"]
        return lhs["name"]

    def assigns(self, lhs, st):
        """Whether `lhs` is an unassigned variable that this conjunct assigns."""
        if st.init:
            ok = lhs["kind"] == "NameEx" and lhs["name"] in self.var_names()
        else:
            ok = lhs["kind"] == "OperEx" and lhs["oper"] == "PRIME" and lhs["args"][0]["kind"] == "NameEx"
        return ok and self.target(lhs) not in st.assigned

    def is_action(self, e, env, depth=0):
        """Whether `e` primes a variable or uses UNCHANGED (then it is an action shape)."""
        k = e["kind"]
        if k == "OperEx":
            if e["oper"] in ("PRIME", "UNCHANGED"):
                return True
            if e["oper"] == "OPER_APP" and e["args"][0]["kind"] == "NameEx":
                try:
                    op = self.lookup_op(e["args"][0]["name"], env)
                except Unsupported:
                    return False
                if depth < 50 and self.is_action(op[2], op[3], depth + 1):
                    return True
            return any(self.is_action(x, env, depth) for x in e["args"])
        if k == "LetInEx":
            return self.is_action(e["body"], env, depth) or any(self.is_action(d["body"], env, depth) for d in e["decls"])
        return False

    # --- the whole module -------------------------------------------------------------

    def translate(self, cfg):
        inv_names = cfg.get("INVARIANT", [])
        if cfg.get("PROPERTY") or cfg.get("CONSTRAINT") or cfg.get("ACTION_CONSTRAINT"):
            raise Unsupported("properties or constraints in the configuration")
        init_name = cfg.get("INIT", ["Init"])[0]
        next_name = cfg.get("NEXT", ["Next"])[0]
        if cfg.get("SPECIFICATION"):
            spec = self.decls[cfg["SPECIFICATION"][0]]["body"]
            init_name, next_name = self.spec_parts(spec)
        fields = [(v["name"], self.sp(parse_type(v["type"]))) for v in self.vars]

        init = self.action([(self.decls[init_name]["body"], {})], {}, Branch(self, init=True))
        nxt = self.action([(self.decls[next_name]["body"], {})], {}, Branch(self, init=False))
        invs = []
        consts = []
        for i, n in enumerate(inv_names):
            body = self.expr(self.decls[n]["body"], {}, Branch(self, init=False))
            invs.append((f"inv_{i}", body))
            if CONSTANT_INVARIANTS and not self.mentions_variable(self.decls[n]["body"]):
                consts.append((f"const_inv_{i}", body))

        out = []
        names = self.atom_names()
        for tname in sorted(self.atoms):
            cons = list(names[tname].values()) or [f"{'S' if tname == 'Str' else 'M_' + tname}_none"]
            out.append(f"type {'Str' if tname == 'Str' else 'U_' + tname} = | " + " | ".join(cons))
        for t in self.struct_order:
            fs = ", ".join(f"{f}: {self.sp(ft)}" for f, ft in self.fields(t))
            out.append(f"struct {self.structs[t]} {{ {fs} }}")
        out.append("struct State { " + ", ".join(f"{n}: {ty}" for n, ty in fields) + " }")
        out += self.helper_defs()
        out.append("impl State {")
        out.append(f"    action init() -> State {init}")
        out.append(f"    action next(self) -> State {nxt}")
        for n, body in invs:
            out.append(f"    fn {n}(self) -> Bool {{ {body} }}")
        out.append("}")
        if self.assume_constants:
            for n, body in consts:
                out.append(f"fn {n}() -> Bool {{ {body} }}")
        out.append("model fuzz {")
        out.append("    init = State::init;")
        out.append("    next = State::next;")
        out.append("    invariants = [" + ", ".join(f"State::{n}" for n, _ in invs) + "];")
        if consts and self.assume_constants:
            out.append("    assumptions = [" + ", ".join(n for n, _ in consts) + "];")
        out.append("    deadlock = false;")
        out.append("}")
        text = "\n".join(out) + "\n"

        def resolve(m):
            tname, s = m.group(1), json.loads(m.group(2))
            return names[tname][s]
        self.constant_invariants = [n for n, _ in consts]
        return re.sub(r"\x00ATOM:([^:]+):(\".*?(?<!\\)\")\x00", resolve, text)

    def spec_parts(self, spec):
        # Spec == Init /\ [][Next]_vars /\ Fairness, as FuzzInputModule writes it.
        init = nxt = None
        for c in spec["args"] if spec.get("oper") == "AND" else [spec]:
            if c.get("oper") == "OPER_APP" and c["args"][0]["name"] not in ("Fairness",):
                if init is None:
                    init = c["args"][0]["name"]
            elif c.get("oper") == "GLOBALLY":
                stut = c["args"][0]
                nxt = stut["args"][0]["args"][0]["name"]
        if init is None or nxt is None:
            raise Unsupported("SPECIFICATION shape")
        return init, nxt

    def helper_defs(self):
        out = []
        done = set()
        # Helpers can ask for more helpers while being defined; loop to a fixpoint.
        while True:
            todo = [k for k in self.helper_order if k not in done]
            if not todo:
                break
            for key in todo:
                done.add(key)
                out.append(self.helper_def(*key))
        return out

    def helper_def(self, kind, t):
        name = self.helpers[(kind, t)]
        ty = self.sp(t)
        if kind == "fail":
            es = self.helper("empty_set", ("Set", t))
            return f"fn {name}() -> {ty} {{ choose x in {es}() {{ true }} }}"
        if kind == "empty_set":
            return f"fn {name}() -> {ty} {{ {{}} }}"
        if kind == "empty_seq":
            return f"fn {name}() -> {ty} {{ [] }}"
        fi = self.fail(("Int",))
        if kind == "plus":
            return f"fn {name}(a: Int, b: Int) -> Int {{ {self.helper('chk', t)}(a + b) }}"
        if kind == "minus":
            return f"fn {name}(a: Int, b: Int) -> Int {{ {self.helper('chk', t)}(a - b) }}"
        if kind == "mult":
            return f"fn {name}(a: Int, b: Int) -> Int {{ {self.helper('chk', t)}(a * b) }}"
        if kind == "neg":
            return f"fn {name}(a: Int) -> Int {{ {self.helper('chk', t)}(0 - a) }}"
        if kind == "chk":
            return (f"fn {name}(x: Int) -> Int {{ if x < {INT_MIN} || x > {INT_MAX} {{ {fi} }} else {{ x }} }}")
        if kind == "div":
            # TLC: floor division; the divisor must not be 0.
            return (f"fn {name}(a: Int, b: Int) -> Int {{ if b == 0 {{ {fi} }} else {{ let q = a / b; "
                    f"{self.helper('chk', t)}(if a % b != 0 && ((a < 0) != (b < 0)) {{ q - 1 }} else {{ q }}) }} }}")
        if kind == "mod":
            # TLC: the divisor must be positive; the result is in 0..b-1.
            return (f"fn {name}(a: Int, b: Int) -> Int {{ if b <= 0 {{ {fi} }} else {{ let r = a % b; "
                    f"if r < 0 {{ r + b }} else {{ r }} }} }}")
        if kind == "pow":
            # TLC: the exponent must be natural, 0^0 is undefined, and overflow is an error.
            return (f"fn {name}(a: Int, b: Int) -> Int {{ if b < 0 || (a == 0 && b == 0) {{ {fi} }} "
                    f"else {{ {self.helper('powr', t)}(a, b) }} }}")
        if kind == "powr":
            # |a| <= 1 has a closed form; otherwise b > 31 overflows, so the recursion stays shallow.
            return (f"fn {name}(a: Int, b: Int) -> Int {{ if b == 0 {{ 1 }} "
                    f"else {{ if a == 0 || a == 1 {{ a }} else {{ if a == 0 - 1 {{ if b % 2 == 0 {{ 1 }} else {{ a }} }} "
                    f"else {{ {self.helper('mult', t)}(a, {name}(a, b - 1)) }} }} }} }}")
        if kind == "union":
            # UNION of a set of sets. A comprehension, not recursion, so a large set of sets
            # does not overflow the call stack.
            et = self.sp(t[1])
            return f"fn {name}(ss: Set<Set<{et}>>) -> Set<{et}> {{ {{ e for s in ss, e in s }} }}"
        if kind == "subseq":
            et = self.sp(t[1])
            return (f"fn {name}(s: Seq<{et}>, m: Int, n: Int) -> Seq<{et}> {{ if n < m {{ {self.helper('empty_seq', t)}() }} "
                    f"else {{ if m < 1 || n > s.len() {{ {self.fail(t)} }} else {{ s.slice(m - 1, n) }} }} }}")
        raise Unsupported(f"helper {kind}")


class Branch:
    """One branch of an action: its statements and the variables it has assigned."""

    def __init__(self, tr, init):
        self.tr = tr
        self.init = init
        self.stmts = []
        self.assigned = {}

    def copy(self):
        b = Branch(self.tr, self.init)
        b.assigned = dict(self.assigned)
        return b

    def read(self, v):
        if self.init:
            if v in self.assigned:
                return self.assigned[v]
            raise Unsupported(f"Init reads {v} before assigning it")
        return f"self.{v}"

    def read_primed(self, v):
        if v in self.assigned:
            return self.assigned[v]
        raise Unsupported(f"{v}' read before it is assigned")

    def assign(self, v, rhs):
        n = self.tr.new_name(v + "_p")
        self.stmts.append(f"let {n} = {rhs};")
        self.assigned[v] = n

    def prefix(self):
        s = "{ " + " ".join(self.stmts) + (" " if self.stmts else "")
        self.stmts = []
        return s

    def suffix(self):
        return " }"

    def finish(self):
        missing = [v for v in self.tr.var_names() if v not in self.assigned]
        if missing:
            raise Unsupported(f"a branch leaves {', '.join(missing)} unspecified")
        fields = ", ".join(f"{v}: {self.assigned[v]}" for v in self.tr.var_names())
        return "{ " + " ".join(self.stmts) + f" State {{ {fields} }} }}"


class Primed:
    """The context of a primed expression: variables read their next-state values."""

    def __init__(self, ctx):
        self.ctx = ctx
        self.init = ctx.init

    def read(self, v):
        return self.ctx.read_primed(v)

    def read_primed(self, v):
        raise Unsupported("double prime")


def read_cfg(text):
    cfg = {}
    key = None
    for tok in re.findall(r"\S+", re.sub(r"\\\*.*", "", text)):
        if tok.isupper() and tok in ("SPECIFICATION", "INIT", "NEXT", "INVARIANT", "INVARIANTS", "PROPERTY",
                                     "PROPERTIES", "CONSTANT", "CONSTANTS", "CONSTRAINT", "CONSTRAINTS",
                                     "ACTION_CONSTRAINT", "CHECK_DEADLOCK", "SYMMETRY", "VIEW"):
            key = tok.rstrip("S") if tok in ("INVARIANTS", "PROPERTIES", "CONSTANTS", "CONSTRAINTS") else tok
            cfg.setdefault(key, [])
        elif key:
            cfg[key].append(tok)
    if cfg.get("CONSTANT") or cfg.get("SYMMETRY") or cfg.get("VIEW"):
        raise Unsupported("CONSTANT, SYMMETRY or VIEW in the configuration")
    return cfg


def is_fun_ctor(e):
    return e["kind"] == "OperEx" and e["oper"] == "FUN_CTOR" and len(e["args"]) == 3


INFINITE_SETS = ("TlaIntSet", "TlaNatSet", "TlaStrSet")


def is_infinite(e):
    """Int, Nat or STRING: sets TLC can test membership in but not enumerate."""
    return e["kind"] == "ValEx" and e["value"]["kind"] in INFINITE_SETS


def lazy_set(e):
    """Sets TLC tests membership in without building them: Int, Nat, STRING, Seq(S), and
    enumerations holding one of them."""
    if is_infinite(e):
        return True
    if e["kind"] != "OperEx":
        return False
    if e["oper"] == "Sequences!Seq":
        return True
    return e["oper"] == "SET_ENUM" and any(is_infinite(x) for x in e["args"])


def mentions_infinite(e):
    stack = [e]
    while stack:
        x = stack.pop()
        if isinstance(x, dict):
            if x.get("kind") == "ValEx" and isinstance(x.get("value"), dict) \
                    and x["value"].get("kind") in INFINITE_SETS:
                return True
            stack.extend(v for k, v in x.items() if k != "type")
        elif isinstance(x, list):
            stack.extend(x)
    return False


def has_big_literal(node):
    stack = [node]
    while stack:
        e = stack.pop()
        if isinstance(e, dict):
            if e.get("kind") == "TlaInt":
                n = e["value"]
                n = int(n["bigInt"]) if isinstance(n, dict) else int(n)
                if n <= INT_MIN or n > INT_MAX:
                    return True
            stack.extend(e.values())
        elif isinstance(e, list):
            stack.extend(e)
    return False


def translate(ir, cfg_text, info=None, assume_constants=True):
    """The Spock text of a module. `info`, a dict if given, receives what TLC would refuse
    before checking: `big_literal` and `constant_invariants`."""
    mods = ir["modules"]
    if len(mods) != 1:
        raise Unsupported("more than one module")
    tr = Translator(mods[0])
    tr.assume_constants = CONSTANT_INVARIANTS and assume_constants
    text = tr.translate(read_cfg(cfg_text))
    # Expanding operators skips arguments they never use; TLC refuses the literal anyway.
    tr.big_literal = tr.big_literal or has_big_literal(mods[0])
    if info is not None:
        info["big_literal"] = tr.big_literal
        info["constant_invariants"] = tr.constant_invariants
    return text


def main():
    ir = json.load(open(sys.argv[1]))
    cfg = open(sys.argv[2]).read() if len(sys.argv) > 2 else "SPECIFICATION Spec\nINVARIANT Inv\n"
    try:
        sys.stdout.write(translate(ir, cfg))
    except Unsupported as e:
        print(f"unsupported: {e}", file=sys.stderr)
        sys.exit(3)


if __name__ == "__main__":
    main()
