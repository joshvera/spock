"""Meaning-preserving rewrites of Spock source, at the token level.

Spock has no pretty-printer and no AST outside Rust, so these rewrites work on tokens, with
the least structure each needs: bracket matching, item boundaries, a step block's statements.
Where the tool can't tell what a word is, the site is ineligible: it is never guessed.
`docs/design/rewrite-fuzz.md` gives each rewrite's basis in RFD0001 and what it preserves.

Every rewrite takes a `Closure` (a spec and the files its `use` items name) and a
`random.Random`, and returns a `Rewrite` (new texts, the name map, what it preserves) or
None when the spec has no eligible site. `redteam/engine/rewrite_fuzz.py` runs them over the
corpus; `redteam/testgen/graph_fuzz.py` uses R2, R6 and R9 on the specs it generates."""
import os
import re

# --- lexing, as crates/spock_syntax/src/lexer.rs does -------------------------------------

KEYWORDS = {"action", "all", "any", "as", "choose", "const", "else", "false", "fn", "for",
            "if", "impl", "in", "let", "match", "model", "require", "self", "spec", "struct",
            "true", "type", "use"}
ITEM_KEYWORDS = {"use", "const", "type", "struct", "impl", "fn", "action", "spec", "model"}
PUNCTS = sorted(["{", "}", "(", ")", "[", "]", "<", ">", ",", ";", ":", "::", ".", "..", "..=",
                 "->", "=>", "==>", "==", "!=", "<=", ">=", "=", "!", "&&", "||", "|", "&",
                 "^", "+", "++", "-", "*", "/", "%", "_"], key=len, reverse=True)
_SIMPLE = re.compile(r"(?P<ws>[ \t\n\x0C\r]+)|(?P<line>//[^\n]*)"
                     r"|(?P<bv>[0-9][0-9_]*[iu](?:8|16|32|64)(?![A-Za-z0-9_]))"
                     r"|(?P<int>[0-9][0-9_]*)|(?P<word>[A-Za-z][A-Za-z0-9_]*|_[A-Za-z0-9_]+)")
OPEN = {"{": "}", "(": ")", "[": "]"}


def read(path):
    with open(path) as f:
        return f.read()


class Tok:
    __slots__ = ("kind", "text", "pos")

    def __init__(self, kind, text, pos):
        self.kind, self.text, self.pos = kind, text, pos

    @property
    def end(self):
        return self.pos + len(self.text)

    def __repr__(self):
        return f"{self.kind}:{self.text!r}@{self.pos}"


class LexError(ValueError):
    pass


def lex(src):
    """Every token, trivia included (kinds ws, comment, word, int, punct), so that the
    concatenation of their texts is `src`."""
    out, i, n = [], 0, len(src)
    while i < n:
        if src.startswith("/*", i):
            depth, j = 1, i + 2
            while depth:
                if j >= n:
                    raise LexError("comment never ends")
                if src.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif src.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            out.append(Tok("comment", src[i:j], i))
            i = j
            continue
        m = _SIMPLE.match(src, i)
        if m:
            kind = m.lastgroup
            kind = {"line": "comment", "bv": "int"}.get(kind, kind)
            out.append(Tok(kind, m.group(), i))
            i = m.end()
            continue
        for p in PUNCTS:
            if src.startswith(p, i):
                out.append(Tok("punct", p, i))
                i += len(p)
                break
        else:
            raise LexError(f"unexpected {src[i]!r} at {i}")
    return out


class Code:
    """A file's tokens, its significant tokens (`sig`, no trivia), and for each bracket of
    `sig` the index of its partner."""

    def __init__(self, src):
        self.src = src
        self.toks = lex(src)
        self.sig = [t for t in self.toks if t.kind not in ("ws", "comment")]
        self.partner = {}
        stack = []
        for i, t in enumerate(self.sig):
            if t.kind != "punct":
                continue
            if t.text in OPEN:
                stack.append(i)
            elif t.text in ("}", ")", "]"):
                if not stack or OPEN[self.sig[stack[-1]].text] != t.text:
                    raise LexError(f"unbalanced {t.text} at {t.pos}")
                j = stack.pop()
                self.partner[i], self.partner[j] = j, i
        if stack:
            raise LexError("unbalanced brackets")

    def t(self, i):
        return self.sig[i].text if 0 <= i < len(self.sig) else None

    def is_word(self, i):
        return 0 <= i < len(self.sig) and self.sig[i].kind == "word" \
            and self.sig[i].text not in KEYWORDS

    def items(self):
        """Top-level items: (keyword, name, first sig index, last sig index)."""
        starts = []
        depth = 0
        for i, t in enumerate(self.sig):
            if t.kind == "punct" and t.text in OPEN:
                depth += 1
            elif t.kind == "punct" and t.text in ("}", ")", "]"):
                depth -= 1
            elif depth == 0 and t.kind == "word" and t.text in ITEM_KEYWORDS:
                starts.append(i)
        out = []
        for k, s in enumerate(starts):
            e = (starts[k + 1] if k + 1 < len(starts) else len(self.sig)) - 1
            name = self.t(s + 1) if self.is_word(s + 1) else None
            out.append((self.t(s), name, s, e))
        return out

    def members(self, lo, hi):
        """`fn`/`action` members of the brace body sig[lo..hi] (exclusive of the braces):
        (keyword, name, first, last, params open paren, body open brace)."""
        out = []
        i = lo
        while i < hi:
            if self.t(i) in ("fn", "action") and self.is_word(i + 1) and self.t(i + 2) == "(":
                p = i + 2
                j = self.partner[p] + 1
                while j < hi and self.t(j) != "{":
                    j += 1
                if j >= hi:
                    return out
                out.append((self.t(i), self.t(i + 1), i, self.partner[j], p, j))
                i = self.partner[j] + 1
            else:
                i += 1
        return out

    def split_commas(self, lo, hi, types=False):
        """Top-level comma-separated parts of sig[lo..hi): (first, last) inclusive, empty
        trailing part dropped. With `types`, `<..>` nest too (fields and parameters)."""
        parts, s, i, angle, binder = [], lo, lo, 0, False
        while i < hi:
            t = self.t(i)
            if t in ("any", "all", "choose", "for") and self.t(i + 1) != "{":
                binder = True  # `any x: T, y: U { .. }`: its commas separate binders
            if t == "|" and i == s:
                j = i + 1  # a closure's parameters
                while j < hi and self.t(j) != "|":
                    j += 1
                i = j + 1
                continue
            if t in OPEN:
                if t == "{":
                    binder = False
                i = self.partner[i] + 1
                continue
            if types and t == "<":
                angle += 1
            elif types and t == ">":
                angle -= 1
            if t == "," and angle == 0 and not binder:
                parts.append((s, i - 1))
                s = i + 1
            i += 1
        if s < hi:
            parts.append((s, hi - 1))
        return [p for p in parts if p[0] <= p[1]]

    def statements(self, lo, hi):
        """A step block's top-level `;`-terminated statements in sig[lo..hi), then the step:
        [(first, last)], the last entry being the step (or None if there is none)."""
        out, s, i = [], lo, lo
        while i < hi:
            t = self.t(i)
            if t in OPEN:
                i = self.partner[i] + 1
                continue
            if t == ";":
                out.append((s, i))
                s = i + 1
            i += 1
        out.append((s, hi - 1) if s < hi else None)
        return out

    def chars(self, i, j):
        """Source text from sig[i] through sig[j]."""
        return self.src[self.sig[i].pos:self.sig[j].end]


def apply_edits(src, edits):
    """edits: (start, end, text) character ranges, non-overlapping."""
    edits = sorted(edits, key=lambda e: (e[0], e[1]))
    for a, b in zip(edits, edits[1:]):
        if a[1] > b[0]:
            raise ValueError(f"overlapping edits {a} {b}")
    out, at = [], 0
    for s, e, t in edits:
        out.append(src[at:s])
        out.append(t)
        at = e
    out.append(src[at:])
    return "".join(out)


# --- the closure of a spec -----------------------------------------------------------------

class Closure:
    """A spec file and the files its `use` items name, transitively: {relative name: text}.
    `main` is the spec's relative name."""

    def __init__(self, files, main):
        self.files, self.main = dict(files), main

    @staticmethod
    def load(path):
        root = os.path.dirname(os.path.abspath(path))
        files, todo = {}, [os.path.basename(path)]
        while todo:
            f = todo.pop()
            if f in files:
                continue
            text = read(os.path.join(root, f))
            files[f] = text
            for m in re.finditer(r"^\s*use\s+([A-Za-z_][A-Za-z0-9_]*)", text, re.M):
                g = m.group(1) + ".spock"
                if os.path.exists(os.path.join(root, g)):
                    todo.append(g)
        return Closure(files, os.path.basename(path))

    def write(self, d):
        os.makedirs(d, exist_ok=True)
        for f, t in self.files.items():
            with open(os.path.join(d, f), "w") as h:
                h.write(t)
        return os.path.join(d, self.main)

    def codes(self):
        return {f: Code(t) for f, t in self.files.items()}

    def words(self):
        out = set()
        for c in self.codes().values():
            out |= {t.text for t in c.sig if t.kind == "word"}
        return out


class Rewrite:
    """A rewritten closure. `names` maps old spellings to new ones (R1); `keeps` names the
    observables the rewrite preserves (see rewrite_fuzz.py); `note` says what was done."""

    def __init__(self, rule, closure, keeps, note, names=None, model_map=None, touched=()):
        self.rule, self.closure, self.keeps, self.note = rule, closure, set(keeps), note
        self.names = dict(names or {})
        self.touched = set(touched)  # actions whose guard goals may change, by name

    def then(self, other):
        """This rewrite followed by `other`: the composed map and the common observables."""
        names = {k: other.names.get(v, v) for k, v in self.names.items()}
        for k, v in other.names.items():
            if k not in self.names.values():
                names.setdefault(k, v)
        touched = {other.names.get(a, a) for a in self.touched} | other.touched
        return Rewrite(f"{self.rule}+{other.rule}", other.closure, self.keeps & other.keeps,
                       f"{self.note}; {other.note}", names, touched=touched)


def map_text(s, names):
    """Maps every word of a string (an output name such as `State::init`, or `N - 1`)."""
    if not names:
        return s
    return re.sub(r"(?<![A-Za-z0-9_])[A-Za-z_][A-Za-z0-9_]*",
                  lambda m: names.get(m.group(), m.group()), s)


# --- reserved spellings -------------------------------------------------------------------

CORE_BUILTINS = {"Int", "Bool", "Set", "Map", "Seq", "Option", "Some", "None", "Self", "len",
                 "update", "maps", "enabled", "steps_to", "one_of", "always", "eventually",
                 "leads_to", "weakly_fair", "strongly_fair", "invariant", "ok"}


def reserved(root):
    """Spellings a rewrite never renames or produces: keywords, every identifier-shaped
    string the front end compares a name against (`"len" =>`, `(_, "update") =>`,
    `== "via"`), and the model setting keys (`SETTINGS` in lower.rs)."""
    out = set(KEYWORDS) | {"Self", "_"}
    w = r'"([A-Za-z_][A-Za-z0-9_]*)"'
    pat = re.compile(w + r'\s*\)?\s*(?:=>|\||if\b)|[!=]= ' + w + r'|\|\s*' + w + r'|\(\s*' + w + r'\s*,')
    for crate in ("spock_types", "spock_syntax"):
        d = os.path.join(root, "crates", crate, "src")
        for dp, _, fs in os.walk(d):
            for f in fs:
                if f.endswith(".rs"):
                    for m in pat.finditer(read(os.path.join(dp, f))):
                        out.add(next(g for g in m.groups() if g))
    out |= settings(root)
    # Bit-vector names the front end builds from parts (lower/bitvec.rs): types `u8`..`I64`,
    # casts `to_u8`, `wrapping_add`, `saturating_mul` and so on.
    bv = {f"{s}{n}" for s in "uUiI" for n in (8, 16, 32, 64)}
    out |= bv | {f"to_{t}" for t in bv}
    out |= {f"{m}_{op}" for m in ("wrapping", "saturating") for op in ("add", "sub", "mul", "shl", "shr")}
    return out


def settings(root):
    src = read(os.path.join(root, "crates", "spock_types", "src", "lower.rs"))
    m = re.search(r"const SETTINGS: &\[&str\] = &\[(.*?)\];", src, re.S)
    return set(re.findall(r'"([a-z_]+)"', m.group(1))) if m else set()


# --- declarations ----------------------------------------------------------------------------

def model_key_positions(code):
    """sig indices of the words that are model setting keys (first word of a model item,
    before `=`): those are never renamed."""
    out = set()
    for kw, _, s, e in code.items():
        if kw != "model":
            continue
        i = s
        while i <= e and code.t(i) != "{":
            i += 1
        if i > e:
            continue
        end = code.partner[i]
        j = i + 1
        start = True
        while j < end:
            t = code.t(j)
            if t in OPEN:
                j = code.partner[j] + 1
                start = False
                continue
            if start and code.is_word(j) and code.t(j + 1) == "=":
                out.add(j)
            start = t == ";"
            j += 1
    return out


def decls(closure):
    """Declared names across the closure: structs {name: [fields]}, constructors
    {name: (type, [fields] or None)}, types, and impl members {struct: {name: kind}}."""
    structs, ctors, types, impls, globals_, dup = {}, {}, set(), {}, set(), set()
    for code in closure.codes().values():
        for kw, name, s, e in code.items():
            if not name:
                continue
            globals_.add(name)
            if kw == "struct" and code.t(s + 2) == "{":
                b = s + 2
                structs[name] = [code.t(a) for a, _ in
                                 code.split_commas(b + 1, code.partner[b], True)]
            elif kw == "type":
                types.add(name)
                if code.t(s + 2) == "=" and code.t(s + 3) != "{":
                    i = s + 3
                    while i <= e:
                        if code.t(i) == "|" or i == s + 3:
                            j = i + 1 if code.t(i) == "|" else i
                            if code.is_word(j):
                                fields = None
                                if code.t(j + 1) == "{":
                                    b = j + 1
                                    fields = [code.t(a) for a, _ in
                                              code.split_commas(b + 1, code.partner[b], True)]
                                if code.t(j) in ctors:
                                    dup.add(code.t(j))
                                ctors[code.t(j)] = (name, fields)
                                globals_.add(code.t(j))
                            i = j + 1
                            continue
                        if code.t(i) in OPEN:
                            i = code.partner[i] + 1
                            continue
                        i += 1
            elif kw == "impl" and code.t(s + 2) == "{":
                b = s + 2
                ms = impls.setdefault(name, {})
                for mk, mn, *_ in code.members(b + 1, code.partner[b]):
                    ms[mn] = mk
                    globals_.add(mn)
    return {"structs": structs, "ctors": ctors, "types": types, "impls": impls,
            "globals": globals_, "dup_ctors": dup}


def bound_words(code, lo, hi):
    """Words in a binding position in sig[lo..hi]: parameters, `let`/`require let`
    patterns, binders of all/any/choose/for (`x: T`, `x in S`), closure parameters, and
    every word of a `match` arm's pattern."""
    out = set()
    i = lo
    while i <= hi:
        t = code.t(i)
        if t == "let":
            j = i + 1
            while j <= hi and code.t(j) not in ("=", ";"):
                if code.is_word(j):
                    out.add(code.t(j))
                j += 1
            i += 1
            continue
        if t in ("all", "any", "choose", "for") and code.t(i + 1) != "{":
            j = i + 1
            while j <= hi and code.t(j) not in ("{", "|", "}", ";", "if", "=>", "=="):
                if code.is_word(j) and code.t(j + 1) in (":", "in", ",", ")"):
                    out.add(code.t(j))
                j += 1
            i += 1
            continue
        if t == "|" and code.is_word(i + 1) and code.t(i + 2) in (":", ",", "|"):
            j = i + 1
            while j <= hi and code.t(j) != "|":
                if code.is_word(j) and code.t(j + 1) in (":", ",", "|"):
                    out.add(code.t(j))
                j += 1
            i += 1
            continue
        if t == "match":
            j = i + 1
            while j <= hi and code.t(j) != "{":
                j = code.partner[j] + 1 if code.t(j) in ("(", "[") else j + 1
            if j > hi:
                break
            end = code.partner[j]
            k, in_pat = j + 1, True
            while k < end:
                u = code.t(k)
                if u in OPEN:
                    if in_pat:
                        out |= {code.t(m) for m in range(k, code.partner[k]) if code.is_word(m)}
                    after_arrow = code.t(k - 1) == "=>"
                    k = code.partner[k] + 1
                    if after_arrow and u == "{":
                        in_pat = True
                    continue
                if in_pat and code.is_word(k):
                    out.add(code.t(k))
                if u == "=>":
                    in_pat = False
                elif u == "," and not in_pat:
                    in_pat = True
                k += 1
            i += 1
            continue
        i += 1
    return out


def params(code, p):
    """Parameters of the paren at sig index p: [(name, type text)], 'self' as (self, None)."""
    out = []
    for a, b in code.split_commas(p + 1, code.partner[p], True):
        if code.t(a) == "self":
            out.append(("self", None))
        elif code.is_word(a) and code.t(a + 1) == ":":
            out.append((code.t(a), code.chars(a + 2, b)))
        else:
            return None
    return out


def literal_sites(code, d, file_items):
    """Struct and constructor literals in expressions: (name, open brace, close brace).
    The word must name a declared struct or constructor with fields (or be `Self`), must
    not follow `:` or `in` (a binder's type) or `->`, and the literal must not be a
    pattern (followed by `=>` or `|`, or after `let`)."""
    out = []
    skip = [(s, e) for kw, _, s, e in file_items if kw in ("struct", "type", "use", "model")]
    for i in range(len(code.sig) - 1):
        if code.t(i + 1) != "{" or not (code.is_word(i) or code.t(i) == "Self"):
            continue
        w = code.t(i)
        if w != "Self" and w not in d["structs"] and not (w in d["ctors"] and d["ctors"][w][1] is not None):
            continue
        if any(s <= i <= e for s, e in skip):
            continue
        prev = code.t(i - 1)
        if prev in (":", "in", "->", "impl", "struct", "model", "spec", "let"):
            continue
        if prev == "::" and code.t(i - 3) in (":", "in", "->"):
            continue
        close = code.partner[i + 1]
        if code.t(close + 1) in ("=>", "|", "="):
            continue
        out.append((w, i + 1, close))
    return out


def enclosing_impl(code, i):
    for kw, name, s, e in code.items():
        if kw == "impl" and s <= i <= e:
            return name
    return None


# --- helpers for the rules ---------------------------------------------------------------

def member_at(code, i):
    """(impl name, member keyword, member name, first, last, params paren, body brace) of the
    impl member holding sig index i, or None."""
    for kw, name, s, e in code.items():
        if kw == "impl" and s <= i <= e and code.t(s + 2) == "{":
            b = s + 2
            for m in code.members(b + 1, code.partner[b]):
                if m[2] <= i <= m[3]:
                    return (name,) + m
    return None


def touched_actions(code, idxs):
    out = set()
    for i in idxs:
        m = member_at(code, i)
        if m and m[1] == "action":
            out.add(f"{m[0]}::{m[2]}")
    return out


def free_words(code, lo, hi):
    """Word occurrences in sig[lo..hi] that resolve by scope: not after `.` or `::`, not
    before `::` (a path's head), not a field name in a literal (`f:` after `{` or `,`)."""
    out = []
    for i in range(lo, hi + 1):
        if not code.is_word(i):
            continue
        if code.t(i - 1) in (".", "::") or code.t(i + 1) == "::":
            continue
        out.append(i)
    return out


def model_settings(code, model):
    """{key: (first, last)} sig ranges of a model's settings, following `..base`."""
    for kw, name, s, e in code.items():
        if kw != "model" or name != model:
            continue
        b = s + 2
        if code.t(b) != "{":
            return {}
        end = code.partner[b]
        out, base = {}, None
        if code.t(b + 1) == ".." and code.is_word(b + 2):
            base = code.t(b + 2)
        i, start = b + 1, b + 1
        while i < end:
            t = code.t(i)
            if t in OPEN:
                i = code.partner[i] + 1
                continue
            if t == ";":
                if code.is_word(start) and code.t(start + 1) == "=":
                    out[code.t(start)] = (start + 2, i - 1)
                start = i + 1
            i += 1
        if base:
            inherited = model_settings(code, base)
            inherited.update(out)
            out = inherited
        return out
    return {}


def state_and_next(closure, model):
    """(struct name, next action name, file) from the model's `next = S::a;`."""
    code = Code(closure.files[closure.main])
    st = model_settings(code, model)
    if "next" not in st:
        return None
    a, b = st["next"]
    if b - a != 2 or code.t(a + 1) != "::":
        return None
    return code.t(a), code.t(b)


def find_member(closure, struct, name):
    for f, code in closure.codes().items():
        for kw, iname, s, e in code.items():
            if kw == "impl" and iname == struct and code.t(s + 2) == "{":
                for m in code.members(s + 3, code.partner[s + 2]):
                    if m[1] == name:
                        return f, code, m, (s + 2, code.partner[s + 2])
    return None


def fresh_namer(closure, reserved_set, rng):
    taken = set(closure.words()) | reserved_set
    n = [0]

    def plain():
        while True:
            n[0] += 1
            w = f"zq{n[0]}"
            if w not in taken:
                taken.add(w)
                return w
    return plain, taken


TARGET_WORDS = ["loop", "move", "crate", "super", "mut", "ref", "dyn", "async", "await",
                "yield", "unsafe", "where", "Vec", "String", "Box", "Result", "Ok", "Err",
                "Default", "Clone", "new", "default", "from", "into", "clone", "function",
                "interface", "typeof", "delete", "number", "string", "undefined", "Driver",
                "Action", "Applied", "DriverError", "dispatch", "state", "args", "inputs",
                "Some_", "f64", "usize", "Object", "Array", "Promise", "this",
                "class", "enum", "trait", "pub", "mod", "extern", "static", "box", "abstract",
                "Fn", "FnMut", "Iterator", "Sized", "Copy", "Eq", "Hash", "Ord", "PartialEq"]


def rewrite_files(closure, per_file):
    files = {f: per_file(f, Code(t)) for f, t in closure.files.items()}
    return Closure({f: t if t is not None else closure.files[f] for f, t in files.items()},
                   closure.main)


# --- the rules -------------------------------------------------------------------------------

KEEP_ALL = {"verdict", "counts", "actions", "guards", "cases", "replay"}


def r1_rename(closure, rng, ctx):
    res = ctx["reserved"]
    cands = sorted(closure.words() - res)
    if not cands:
        return None
    mode = rng.random()
    if mode < 0.3:
        chosen = cands
    elif mode < 0.7:
        chosen = [w for w in cands if rng.random() < 0.3] or [rng.choice(cands)]
    else:
        chosen = [rng.choice(cands)]
    plain, taken = fresh_namer(closure, res, rng)
    names = {}
    for w in chosen:
        r = rng.random()
        new = None
        if r < 0.3:
            opts = [t for t in TARGET_WORDS if t not in taken and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", t)]
            new = rng.choice(opts) if opts else None
        elif r < 0.45:
            v = w[0].swapcase() + w[1:]
            new = v if v not in taken and v != w else None
        elif r < 0.55:
            v = "_" + w if not w.startswith("_") else w.lstrip("_") or None
            new = v if v and v not in taken and re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*|_[A-Za-z0-9_]+", v) else None
        elif r < 0.6:
            v = (w + "_" + "x" * 200)[:240]
            new = v if v not in taken else None
        new = new or plain()
        taken.add(new)
        names[w] = new

    def per_file(f, code):
        keys = model_key_positions(code)
        edits = []
        for i, t in enumerate(code.sig):
            if t.kind == "word" and t.text in names and i not in keys:
                edits.append((t.pos, t.end, names[t.text]))
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    files = {}
    for f, t in out.files.items():
        stem = f[:-len(".spock")]
        files[names.get(stem, stem) + ".spock" if f != closure.main else f] = t
    out = Closure(files, closure.main)
    return Rewrite("R1", out, KEEP_ALL | {"ir", "codegen"},
                   f"rename {len(names)} of {len(cands)}", names)


def _segments(code, starts, lo_char, hi_char):
    """Text pieces from each start (sig index) to the next, the last up to hi_char."""
    segs = []
    for k, s in enumerate(starts):
        a = code.sig[s].pos
        b = code.sig[starts[k + 1]].pos if k + 1 < len(starts) else hi_char
        seg = code.src[a:b]
        segs.append(seg if seg.endswith("\n") else seg + "\n")
    return segs


def r2_reorder_items(closure, rng, ctx):
    changed = [False]

    def per_file(f, code):
        edits = []
        items = code.items()
        if len(items) > 1 and rng.random() < 0.6:
            starts = [s for _, _, s, _ in items]
            segs = _segments(code, starts, None, len(code.src))
            order = segs[:]
            rng.shuffle(order)
            if order != segs:
                changed[0] = True
                edits.append((code.sig[starts[0]].pos, len(code.src), "".join(order)))
                return apply_edits(code.src, edits)
        for kw, name, s, e in items:
            if kw == "impl" and code.t(s + 2) == "{" and rng.random() < 0.7:
                b, c = s + 2, code.partner[s + 2]
                ms = code.members(b + 1, c)
                if len(ms) < 2:
                    continue
                starts = [m[2] for m in ms]
                segs = _segments(code, starts, None, code.sig[ms[-1][3]].end)
                segs[-1] = code.src[code.sig[starts[-1]].pos:code.sig[ms[-1][3]].end] + "\n"
                order = segs[:]
                rng.shuffle(order)
                if order != segs:
                    changed[0] = True
                    edits.append((code.sig[starts[0]].pos, code.sig[ms[-1][3]].end,
                                  "    ".join(order).rstrip("\n")))
            elif kw == "model" and code.t(s + 2) == "{" and rng.random() < 0.5:
                b, c = s + 2, code.partner[s + 2]
                parts, i, start = [], b + 1, b + 1
                if code.t(b + 1) == "..":
                    while code.t(i) != ";":
                        i += 1
                    i += 1
                    start = i
                first = start
                while i < c:
                    if code.t(i) in OPEN:
                        i = code.partner[i] + 1
                        continue
                    if code.t(i) == ";":
                        parts.append(code.chars(start, i))
                        start = i + 1
                    i += 1
                if len(parts) < 2 or start != c:
                    continue
                order = parts[:]
                rng.shuffle(order)
                if order != parts:
                    changed[0] = True
                    edits.append((code.sig[first].pos, code.sig[c - 1].end,
                                  "\n    ".join(order)))
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    if not changed[0]:
        return None
    return Rewrite("R2", out, KEEP_ALL, "reorder items")


def r3_reorder_literal_fields(closure, rng, ctx):
    d = decls(closure)
    touched = set()
    n = [0]

    def per_file(f, code):
        edits = []
        done = []
        for w, ob, cb in literal_sites(code, d, code.items()):
            if any(a <= ob <= b for a, b in done):
                continue
            parts = code.split_commas(ob + 1, cb)
            head = [p for p in parts[:1] if code.t(p[0]) == ".."]
            rest = parts[len(head):]
            if len(rest) < 2 or rng.random() < 0.5:
                continue
            texts = [code.chars(a, b) for a, b in rest]
            order = texts[:]
            rng.shuffle(order)
            if order == texts:
                continue
            edits.append((code.sig[rest[0][0]].pos, code.sig[rest[-1][1]].end, ", ".join(order)))
            done.append((ob, cb))
            touched.update(touched_actions(code, [ob]))
            n[0] += 1
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    if not n[0]:
        return None
    return Rewrite("R3", out, KEEP_ALL, f"reorder fields of {n[0]} literals", touched=touched)


def r4_dead_action(closure, rng, ctx):
    sn = state_and_next(closure, ctx["model"])
    if not sn:
        return None
    st, nx = sn
    found = find_member(closure, st, nx)
    if not found:
        return None
    f, code, m, (ib, ic) = found
    ps = params(code, m[4])
    if ps != [("self", None)]:
        return None
    name = "zq_dead"
    if name in closure.words():
        return None
    body = m[5]
    if any(code.t(i) in STEP_ONLY for i in range(body, code.partner[body])):
        return None  # a random next: each arm is one draw, so no branch can be added
    stmts = code.statements(body + 1, code.partner[body])
    step = stmts[-1]
    if step is None:
        return None
    a, b = step
    edits = []
    if code.t(a) == "any" and code.t(a + 1) == "{" and code.partner[a + 1] == b:
        close = b
        sep = "" if code.t(close - 1) == "," else ","
        edits.append((code.sig[close].pos, code.sig[close].pos, f"{sep} self.{name}() "))
    else:
        edits.append((code.sig[a].pos, code.sig[b].end,
                      f"any {{ {{ {code.chars(a, b)} }}, self.{name}() }}"))
    edits.append((code.sig[ic].pos, code.sig[ic].pos,
                  f"\n    action {name}(self) -> {st} {{ require false; self }}\n"))
    files = dict(closure.files)
    files[f] = apply_edits(code.src, edits)
    return Rewrite("R4", Closure(files, closure.main), KEEP_ALL, "dead action in next",
                   touched={f"{st}::{name}"})


def r5_constant_field(closure, rng, ctx):
    sn = state_and_next(closure, ctx["model"])
    if not sn:
        return None
    st = sn[0]
    d = decls(closure)
    if st not in d["structs"] or "zq_k" in closure.words():
        return None
    touched = set()
    ok = [True]
    found = [False]

    def per_file(f, code):
        edits = []
        for kw, name, s, e in code.items():
            if kw == "struct" and name == st and code.t(s + 2) == "{":
                found[0] = True
                c = code.partner[s + 2]
                sep = " " if code.t(c - 1) == "," else ", "
                edits.append((code.sig[c].pos, code.sig[c].pos, f"{sep}zq_k: 0..=0 "))
        # a pattern of the struct would need the new field: ineligible
        for i in range(len(code.sig) - 1):
            if code.t(i) in (st, "Self") and code.t(i + 1) == "{":
                close = code.partner[i + 1]
                if code.t(close + 1) in ("=>", "|", "=") or code.t(i - 1) == "let":
                    ok[0] = False
        for w, ob, cb in literal_sites(code, d, code.items()):
            if w == "Self" and enclosing_impl(code, ob) != st:
                continue
            if w not in (st, "Self"):
                continue
            if code.t(ob + 1) == "..":
                continue
            edits.append((code.sig[ob].end, code.sig[ob].end, " zq_k: 0,"))
            touched.update(touched_actions(code, [ob]))
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    if not ok[0] or not found[0]:
        return None
    return Rewrite("R5", out, KEEP_ALL, "constant field zq_k", touched=touched)


def r6_require_true(closure, rng, ctx):
    sites = []
    for f, code in closure.codes().items():
        for kw, name, s, e in code.items():
            if kw == "impl" and code.t(s + 2) == "{":
                for m in code.members(s + 3, code.partner[s + 2]):
                    if m[0] != "action":
                        continue
                    body = m[5]
                    if any(code.t(i) == "random" for i in range(body, code.partner[body])):
                        continue  # a random next's top must be its arms (RFD0012)
                    for st in code.statements(body + 1, code.partner[body]):
                        if st is not None:
                            sites.append((f, code, st[0], f"{name}::{m[1]}"))
    if not sites:
        return None
    f, code, i, act = rng.choice(sites)
    files = dict(closure.files)
    files[f] = apply_edits(code.src, [(code.sig[i].pos, code.sig[i].pos, "require true; ")])
    return Rewrite("R6", Closure(files, closure.main), KEEP_ALL | {"grow"},
                   f"require true in {act}", touched={act})


STEP_ONLY = {"one_of", "random"}


def r7_extract_guard(closure, rng, ctx):
    sites = []
    for f, code in closure.codes().items():
        for kw, iname, s, e in code.items():
            if kw != "impl" or code.t(s + 2) != "{":
                continue
            for m in code.members(s + 3, code.partner[s + 2]):
                if m[0] != "action":
                    continue
                ps = params(code, m[4])
                if ps is None:
                    continue
                body = m[5]
                for st in code.statements(body + 1, code.partner[body])[:-1]:
                    if code.t(st[0]) == "require" and code.t(st[0] + 1) != "let":
                        sites.append((f, code, iname, m, ps, st, (s + 2, code.partner[s + 2])))
    rng.shuffle(sites)
    for f, code, iname, m, ps, (a, semi), (ib, ic) in sites:
        lo, hi = a + 1, semi - 1
        body = m[5]
        pn = {p for p, _ in ps if p != "self"}
        inner = bound_words(code, lo, hi)
        outside = bound_words(code, m[2], lo - 1) | bound_words(code, hi + 1, m[3])
        words = [code.t(i) for i in free_words(code, lo, hi)]
        if set(words) & STEP_ONLY:
            continue
        used, okay = [], True
        for w in words:
            if w in inner and w not in pn:
                continue
            if w in pn:
                if w in outside:
                    okay = False
                    break
                if w not in used:
                    used.append(w)
            elif w in outside:
                okay = False
                break
        if not okay:
            continue
        has_self = ("self", None) in ps
        fname = "zq_g"
        while fname in closure.words():
            fname += "_"
        used = [p for p, _ in ps if p in used]
        sig = ", ".join((["self"] if has_self else []) + [f"{p}: {t}" for p, t in ps if p in used])
        call = (f"self.{fname}({', '.join(used)})" if has_self
                else f"{iname}::{fname}({', '.join(used)})")
        edits = [(code.sig[lo].pos, code.sig[hi].end, call),
                 (code.sig[ic].pos, code.sig[ic].pos,
                  f"\n    fn {fname}({sig}) -> Bool {{ {code.chars(lo, hi)} }}\n")]
        files = dict(closure.files)
        files[f] = apply_edits(code.src, edits)
        return Rewrite("R7", Closure(files, closure.main), KEEP_ALL,
                       f"extract a require of {iname}::{m[1]}", touched={f"{iname}::{m[1]}"})
    return None


def r8_inline_fn(closure, rng, ctx):
    cands = []
    for f, code in closure.codes().items():
        for kw, iname, s, e in code.items():
            if kw != "impl" or code.t(s + 2) != "{":
                continue
            ms = code.members(s + 3, code.partner[s + 2])
            for m in ms:
                if m[0] != "fn" or params(code, m[4]) != [("self", None)]:
                    continue
                body = m[5]
                bl, bh = body + 1, code.partner[body] - 1
                if bl > bh or any(code.t(i) == m[1] for i in range(bl, bh + 1)):
                    continue
                stmts = code.statements(bl, bh + 1)
                if stmts[-1] is None:
                    continue
                if any(code.t(st[0]) != "let" for st in stmts[:-1]):
                    continue
                text = code.chars(bl, bh)
                repl = f"({text})" if len(stmts) == 1 else f"({{ {text} }})"
                free = {code.t(i) for i in free_words(code, bl, bh)} - bound_words(code, bl, bh)
                cands.append((iname, m[1], repl, free))
    rng.shuffle(cands)
    for iname, fname, repl, free in cands:
        touched = set()
        n = [0]

        def per_file(f, code):
            edits = []
            for kw, name, s, e in code.items():
                if kw != "impl" or name != iname or code.t(s + 2) != "{":
                    continue
                for m in code.members(s + 3, code.partner[s + 2]):
                    caller_bound = bound_words(code, m[2], m[3]) | \
                        {p for p, _ in (params(code, m[4]) or [])}
                    if free & caller_bound:
                        continue
                    for i in range(m[5], m[3] - 3):
                        if (code.t(i) == "self" and code.t(i + 1) == "." and code.t(i + 2) == fname
                                and code.t(i + 3) == "(" and code.t(i + 4) == ")"
                                and code.t(i - 1) != "." and rng.random() < 0.7):
                            edits.append((code.sig[i].pos, code.sig[i + 4].end, repl))
                            n[0] += 1
                            if m[0] == "action":
                                touched.add(f"{iname}::{m[1]}")
            return apply_edits(code.src, edits)
        out = rewrite_files(closure, per_file)
        if n[0]:
            return Rewrite("R8", out, KEEP_ALL, f"inline {iname}::{fname} at {n[0]} calls",
                           touched=touched)
    return None


def r9_reorder_next(closure, rng, ctx):
    sn = state_and_next(closure, ctx["model"])
    if not sn:
        return None
    found = find_member(closure, *sn)
    if not found:
        return None
    f, code, m, _ = found
    body = m[5]
    step = code.statements(body + 1, code.partner[body])[-1]
    if step is None:
        return None
    a, b = step
    if not (code.t(a) == "any" and code.t(a + 1) == "{" and code.partner[a + 1] == b):
        return None
    parts = code.split_commas(a + 2, b)
    if len(parts) < 2:
        return None
    texts = [code.chars(x, y) for x, y in parts]
    order = texts[:]
    while order == texts:
        rng.shuffle(order)
    files = dict(closure.files)
    files[f] = apply_edits(code.src, [(code.sig[parts[0][0]].pos, code.sig[parts[-1][1]].end,
                                       ", ".join(order))])
    return Rewrite("R9", Closure(files, closure.main),
                   {"weak", "actions", "guards", "replay"}, "reorder next's branches")


LAYOUT = ["  ", "\n", "\n\n    ", " /* zq */ ", " // zq\n", "\t", " /* a /* nested */ b */ "]


def r10_layout(closure, rng, ctx):
    def per_file(f, code):
        inside = set()  # boundaries (i, i+1) within a require's condition
        for i, t in enumerate(code.sig):
            if t.text == "require" and t.kind == "word":
                j = i + 1
                while j < len(code.sig) and code.t(j) != ";":
                    j += 1
                inside.update(range(i + 1, j - 1))
        out, at = [], 0
        for i in range(len(code.sig)):
            t = code.sig[i]
            gap = code.src[at:t.pos]
            boundary_inside = (i - 1) in inside
            if i == 0 or rng.random() < 0.75:
                out.append(gap)
            elif boundary_inside:
                if gap and gap.isspace():
                    gap = rng.choice([" ", "   ", "\n        "])
                out.append(gap)
            else:
                out.append(gap + rng.choice(LAYOUT) if gap else rng.choice(LAYOUT))
            out.append(t.text)
            at = t.end
        out.append(code.src[at:])
        return "".join(out)
    return Rewrite("R10", rewrite_files(closure, per_file), KEEP_ALL | {"ir", "types"}, "layout")


def r12_qualify(closure, rng, ctx):
    d = decls(closure)
    others = d["types"] | set(d["structs"]) | {m for ms in d["impls"].values() for m in ms} \
        | d["dup_ctors"]
    n = [0]
    touched = set()

    def per_file(f, code):
        mine = decls(Closure({f: code.src}, f))["ctors"]
        local_ctors = {c for c in mine if c not in d["dup_ctors"]}
        bound = bound_words(code, 0, len(code.sig) - 1)
        skip = [(s, e) for kw, _, s, e in code.items() if kw in ("type", "struct", "use", "model")]
        edits = []
        for i in range(len(code.sig)):
            if any(s <= i <= e for s, e in skip) or rng.random() < 0.5:
                continue
            w = code.t(i)
            if w in ctx["reserved"]:
                continue
            if (code.is_word(i) and w in local_ctors and w not in bound and w not in others
                    and code.t(i - 1) not in (".", "::") and code.t(i + 1) != "::"):
                edits.append((code.sig[i].pos, code.sig[i].pos, f"{mine[w][0]}::"))
            elif (code.is_word(i) and code.t(i + 1) == "::" and code.is_word(i + 2)
                  and code.t(i + 2) in local_ctors and mine[code.t(i + 2)][0] == w
                  and code.t(i + 2) not in bound and code.t(i + 2) not in others
                  and code.t(i - 1) != "::"):
                edits.append((code.sig[i].pos, code.sig[i + 2].pos, ""))
            else:
                continue
            n[0] += 1
            touched.update(touched_actions(code, [i]))
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    if not n[0]:
        return None
    return Rewrite("R12", out, KEEP_ALL | {"ir"}, f"(un)qualify {n[0]} constructors",
                   touched=touched)


def r13_shorthand(closure, rng, ctx):
    d = decls(closure)
    n = [0]
    touched = set()

    def per_file(f, code):
        edits = []
        for w, ob, cb in literal_sites(code, d, code.items()):
            for a, b in code.split_commas(ob + 1, cb):
                if rng.random() < 0.5:
                    continue
                if a == b and code.is_word(a):
                    edits.append((code.sig[a].end, code.sig[a].end, f": {code.t(a)}"))
                elif b == a + 2 and code.is_word(a) and code.t(a + 1) == ":" and code.t(b) == code.t(a):
                    edits.append((code.sig[a].end, code.sig[b].end, ""))
                else:
                    continue
                n[0] += 1
                touched.update(touched_actions(code, [a]))
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    if not n[0]:
        return None
    return Rewrite("R13", out, KEEP_ALL | {"ir"}, f"shorthand at {n[0]} fields", touched=touched)


def r14_self(closure, rng, ctx):
    d = decls(closure)
    n = [0]
    touched = set()

    def per_file(f, code):
        edits = []
        for w, ob, cb in literal_sites(code, d, code.items()):
            st = enclosing_impl(code, ob)
            if st is None or st not in d["structs"] or rng.random() < 0.5:
                continue
            i = ob - 1
            if w == "Self":
                edits.append((code.sig[i].pos, code.sig[i].end, st))
            elif w == st and code.t(i - 1) != "::":
                edits.append((code.sig[i].pos, code.sig[i].end, "Self"))
            else:
                continue
            n[0] += 1
            touched.update(touched_actions(code, [i]))
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    if not n[0]:
        return None
    return Rewrite("R14", out, KEEP_ALL | {"ir"}, f"Self/struct name at {n[0]} literals",
                   touched=touched)


def r15_call_form(closure, rng, ctx):
    d = decls(closure)
    n = [0]
    touched = set()

    def per_file(f, code):
        edits = []
        for i in range(len(code.sig) - 4):
            if rng.random() < 0.5:
                continue
            st = None
            if (code.t(i) == "self" and code.t(i + 1) == "." and code.is_word(i + 2)
                    and code.t(i + 3) == "(" and code.t(i - 1) not in (".", "::")):
                st = enclosing_impl(code, i)
                if not st or code.t(i + 2) not in d["impls"].get(st, {}):
                    continue
                close = code.partner[i + 3]
                empty = close == i + 4
                edits.append((code.sig[i].pos, code.sig[i + 3].end,
                              f"{st}::{code.t(i + 2)}(self{'' if empty else ', '}"))
            elif (code.is_word(i) and code.t(i + 1) == "::" and code.is_word(i + 2)
                  and code.t(i + 3) == "(" and code.t(i + 4) == "self"
                  and code.t(i + 5) in (",", ")") and code.t(i - 1) != "::"):
                st = enclosing_impl(code, i)
                if st != code.t(i) or code.t(i + 2) not in d["impls"].get(st, {}):
                    continue
                end = i + 6 if code.t(i + 5) == "," else i + 5
                edits.append((code.sig[i].pos, code.sig[end - 1].end if end == i + 6
                              else code.sig[i + 4].end, f"self.{code.t(i + 2)}("))
            else:
                continue
            n[0] += 1
            touched.update(touched_actions(code, [i]))
        # drop overlapping edits (nested calls): keep the outermost-first
        edits.sort()
        kept, last = [], -1
        for e in edits:
            if e[0] >= last:
                kept.append(e)
                last = e[1]
        return apply_edits(code.src, kept)
    out = rewrite_files(closure, per_file)
    if not n[0]:
        return None
    return Rewrite("R15", out, KEEP_ALL | {"ir"}, f"call form at {n[0]} calls", touched=touched)


RULES = {"R1": r1_rename, "R2": r2_reorder_items, "R3": r3_reorder_literal_fields,
         "R4": r4_dead_action, "R5": r5_constant_field, "R6": r6_require_true,
         "R7": r7_extract_guard, "R8": r8_inline_fn, "R9": r9_reorder_next,
         "R10": r10_layout, "R12": r12_qualify, "R13": r13_shorthand, "R14": r14_self,
         "R15": r15_call_form}


def compose(closure, rng, ctx, rules):
    """Applies the rules in order; rules with no site are skipped. None if none applied."""
    out = None
    cur = closure
    for name in rules:
        c = dict(ctx)
        if out is not None and out.names:
            c["model"] = out.names.get(ctx["model"], ctx["model"])
        r = RULES[name](cur, rng, c)
        if r is None:
            continue
        out = r if out is None else out.then(r)
        cur = r.closure
    return out
