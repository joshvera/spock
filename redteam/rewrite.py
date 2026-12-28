"""Meaning-preserving rewrites of Spock source, at the token level.

Spock has no pretty-printer and no AST outside Rust, so these rewrites work on tokens, with
the least structure each needs: bracket matching, item boundaries, a step block's statements.
Where the tool can't tell what a word is, the site is ineligible: it is never guessed.
`docs/design/rewrite-fuzz.md` gives each rewrite's basis in RFD0001 and what it preserves.

Every rewrite takes a `Closure` (a spec and the files its `use` items name) and a
`random.Random`, and returns a `Rewrite` (new texts, the name map, what it preserves) or
None when the spec has no eligible site. `redteam/engine/rewrite_fuzz.py` runs them over the
corpus; `redteam/testgen/graph_fuzz.py` uses R2 and R9 on the specs it generates."""
import os
import re

# --- lexing, as crates/spock_syntax/src/lexer.rs does -------------------------------------

KEYWORDS = {"action", "all", "any", "as", "choose", "const", "else", "exists", "false", "fn",
            "for", "if", "impl", "in", "let", "match", "model", "require", "self", "spec",
            "struct", "trait", "true", "type", "use"}
ITEM_KEYWORDS = {"use", "const", "type", "struct", "trait", "impl", "fn", "action", "spec", "model"}
PUNCTS = sorted(["{", "}", "(", ")", "[", "]", "<", ">", ",", ";", ":", "::", ".", "..", "..=",
                 "->", "=>", "==>", "==", "!=", "<=", ">=", "=", "!", "&&", "||", "|", "&",
                 "^", "+", "++", "-", "*", "/", "%", "?", "#", "_"], key=len, reverse=True)
_SIMPLE = re.compile(
    r"(?P<ws>[ \t\n\x0C\r]+)|(?P<line>//[^\n]*)"
    r'|(?P<str>"(?:\\.|[^"\\])*")'
    r"|(?P<char>'(?:\\(?:u\{[0-9a-fA-F]+\}|.)|[^'\\])')"
    r"|(?P<float>[0-9][0-9_]*\.[0-9][0-9_]*(?:[eE][+-]?[0-9][0-9_]*)?(?:f8|f16|f32|f64)?"
    r"|[0-9][0-9_]*[eE][+-]?[0-9][0-9_]*(?:f8|f16|f32|f64)?"
    r"|[0-9][0-9_]*(?:f8|f16|f32|f64))"
    r"|(?P<bv>[0-9][0-9_]*[iu](?:8|16|32|64))"
    r"|(?P<int>[0-9][0-9_]*)|(?P<word>[A-Za-z][A-Za-z0-9_]*|_[A-Za-z0-9_]+)"
)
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
            kind = {"line": "comment", "bv": "int", "float": "int"}.get(kind, kind)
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
        parts, s, i, angle = [], lo, lo, 0
        while i < hi:
            t = self.t(i)
            if t in BINDER_KEYWORDS:
                end = binder_end(self, i, hi - 1)  # `any x: T, y: U { .. }`: binders' commas
                if end is not None and end < hi:
                    i = self.partner[end] + 1 if self.t(end) == "{" else end
                    continue
            if t == "|" and i == s:
                j = i + 1  # a closure's parameters
                while j < hi and self.t(j) != "|":
                    j += 1
                i = j + 1
                continue
            if t in OPEN:
                i = self.partner[i] + 1
                continue
            if types and t == "<":
                angle += 1
            elif types and t == ">":
                angle -= 1
            if t == "," and angle == 0:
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

    def __init__(self, rule, closure, keeps, note, names=None, touched=()):
        self.rule, self.closure, self.keeps, self.note = rule, closure, set(keeps), note
        self.names = dict(names or {})
        self.touched = set(touched)  # actions whose guard goals may change, by name

    def then(self, other):
        """This rewrite followed by `other`: the composed map and the common observables."""
        names = {k: other.names.get(v, v) for k, v in self.names.items()}
        for k, v in other.names.items():
            if k not in self.names.values():
                names.setdefault(k, v)
        assert len(set(names.values())) == len(names), "a composed rename must be a bijection"
        touched = {map_text(a, other.names) for a in self.touched} | other.touched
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
    pat = re.compile(w + r'\s*\)?\s*(?:=>|\||if\b)|[!=]= ' + w + r'|\|\s*' + w + r'|\(\s*' + w + r'\s*,[^\n]*\)\s*(?:=>|\|)')
    for crate in ("spock_types", "spock_syntax"):
        d = os.path.join(root, "crates", crate, "src")
        for dp, _, fs in os.walk(d):
            for f in fs:
                if f.endswith(".rs"):
                    for m in pat.finditer(read(os.path.join(dp, f))):
                        out.add(next(g for g in m.groups() if g))
    # Bit-vector names the front end builds from parts (lower/bitvec.rs): types `u8`..`I64`,
    # casts `to_u8`, `wrapping_add`, `saturating_mul` and so on.
    bv = {f"{s}{n}" for s in "uUiI" for n in (8, 16, 32, 64)}
    out |= bv | {f"to_{t}" for t in bv}
    out |= {f"{m}_{op}" for m in ("wrapping", "saturating") for op in ("add", "sub", "mul", "shl", "shr")}
    # `init` appears in parser.rs (contextual actor hook) and lower/traits.rs (model setting
    # key); model setting keys are skipped by position so actions named `init` stay renamable.
    out.discard("init")
    return out


def internal_names(root):
    """Names the front end gives the locals it makes (`frame.add("step", ..)`): they show
    in `check --ir` like a spec's own names."""
    out = set()
    for dp, _, fs in os.walk(os.path.join(root, "crates", "spock_types", "src")):
        for f in fs:
            if f.endswith(".rs"):
                out |= set(re.findall(r'\.add\("([A-Za-z_][A-Za-z0-9_]*)"', read(os.path.join(dp, f))))
    return out


def settings(root):
    src = read(os.path.join(root, "crates", "spock_types", "src", "lower.rs"))
    m = re.search(r"const SETTINGS: &\[&str\] = &\[(.*?)\];", src, re.S)
    return set(re.findall(r'"([a-z_]+)"', m.group(1))) if m else set()


# --- declarations ----------------------------------------------------------------------------

def decls(closure):
    """Declared names across the closure: structs {name: [fields]}, constructors
    {name: (type, [fields] or None)}, types, impl members {struct: {name: kind}},
    `globals` (every item's and member's name; constructors apart) and `dup_ctors`
    (constructor names more than one type declares)."""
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


BINDER_KEYWORDS = {"all", "any", "choose", "exists", "for", "random"}
OPERAND_END = {")", "]", "}", ">"}  # `>` ends a type: `any s: Set<R> { .. }`


def binder_end(code, i, hi):
    """For a binder keyword at sig index i (`any x in S, y: T { body }`), the index where its
    binders end: the body's `{`, or the token that closes a comprehension (`if`, `}`).
    A binder alternates a pattern and a domain (after `in` or `:`); in a domain, a `{` after
    an operator or `in` is a set literal, after an operand it is the body. None if it isn't
    a binder (`any {`)."""
    if code.t(i + 1) == "{" or not (code.t(i) in KEYWORDS or code.t(i + 1) not in ("(", ".", "::")):
        return None
    j, domain = i + 1, False
    while j <= hi:
        t = code.t(j)
        if t in ("if", ";", "=>", "}", ")", "]") or t is None:
            return j
        if t == "{":
            prev = code.t(j - 1)
            if domain and (prev in OPERAND_END or code.sig[j - 1].kind in ("word", "int")) \
                    and prev not in KEYWORDS | {"in"}:
                return j
            j = code.partner[j] + 1
            continue
        if t in ("(", "["):
            j = code.partner[j] + 1
            continue
        if t in ("in", ":"):
            domain = True
        elif t == ",":
            domain = False
        j += 1
    return j


def patterns(code):
    """Sig ranges (first, last) of the patterns of a file: `let` and `require let`
    patterns, binders' patterns, closure parameters, and `match` arm patterns. `type`
    items are skipped (their `| A | B` isn't a closure)."""
    out = []
    skip = {i for kw, _, s, e in code.items() if kw in ("type", "struct", "use")
            for i in range(s, e + 1)}
    n = len(code.sig)
    for i in range(n):
        if i in skip:
            continue
        t = code.t(i)
        if t == "let":
            j = i + 1
            while j < n and code.t(j) not in ("=", ";"):
                j = code.partner[j] + 1 if code.t(j) in OPEN else j + 1
            out.append((i + 1, j - 1))
        elif t in BINDER_KEYWORDS:
            end = binder_end(code, i, n - 1)
            if end is None:
                continue
            j, start, pat = i + 1, i + 1, True
            while j < end:
                u = code.t(j)
                if u in OPEN:
                    j = code.partner[j] + 1
                    continue
                if pat and u in ("in", ":"):
                    out.append((start, j - 1))
                    pat = False
                elif u == ",":
                    start, pat = j + 1, True
                j += 1
        elif t == "|" and (i == 0 or not (code.t(i - 1) in OPERAND_END
                                          or code.sig[i - 1].kind in ("word", "int"))
                           or code.t(i - 1) in KEYWORDS - {"self", "true", "false"}):
            j = i + 1
            while j < n and code.t(j) != "|":
                j = code.partner[j] + 1 if code.t(j) in OPEN else j + 1
            out.append((i + 1, j - 1))
        elif t == "match":
            j = i + 1
            while j < n and code.t(j) != "{":
                j = code.partner[j] + 1 if code.t(j) in ("(", "[") else j + 1
            if j >= n:
                continue
            end = code.partner[j]
            k, start, in_pat = j + 1, j + 1, True
            while k < end:
                u = code.t(k)
                if u in OPEN:
                    after_arrow = code.t(k - 1) == "=>"
                    k = code.partner[k] + 1
                    if after_arrow and u == "{":  # a block arm ends at its `}`
                        k += code.t(k) == ","
                        start, in_pat = k, True
                    continue
                if in_pat and u == "=>":
                    out.append((start, k - 1))
                    in_pat = False
                elif not in_pat and u == ",":
                    start, in_pat = k + 1, True
                k += 1
    return out


def bound_words(code, lo, hi):
    """Words bound in sig[lo..hi]: every word of a pattern (see `patterns`) that lies in
    the range. Parameters are not included (see `params`)."""
    out = set()
    for a, b in patterns(code):
        for m in range(max(a, lo), min(b, hi) + 1):
            if code.is_word(m):
                out.add(code.t(m))
    return out


def in_pattern(code, i, pats=None):
    return any(a <= i <= b for a, b in (pats if pats is not None else patterns(code)))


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


def literal_sites(code, d):
    """Struct and constructor literals in expressions: (name, open brace, close brace).
    The word must name a declared struct or constructor with fields (or be `Self`), must
    not be a binder's type (after `:`, `in`, `->`), and must not lie in a pattern or in a
    `struct`/`type`/`use`/`model` item."""
    out = []
    skip = [(s, e) for kw, _, s, e in code.items() if kw in ("struct", "type", "use", "model")]
    pats = patterns(code)
    for i in range(len(code.sig) - 1):
        if code.t(i + 1) != "{" or not (code.is_word(i) or code.t(i) == "Self"):
            continue
        w = code.t(i)
        if w != "Self" and w not in d["structs"] and not (w in d["ctors"] and d["ctors"][w][1] is not None):
            continue
        if any(s <= i <= e for s, e in skip) or in_pattern(code, i, pats):
            continue
        prev = code.t(i - 1)
        if prev in (":", "in", "->", "impl", "struct", "model", "spec", "let"):
            continue
        if prev == "::" and code.t(i - 3) in (":", "in", "->"):
            continue
        close = code.partner[i + 1]
        if any(a == b and code.t(a) == ".." for a, b in code.split_commas(i + 2, close)):
            continue  # a bare `..`: the rest of a pattern
        out.append((w, i + 1, close))
    return out


def enclosing_impl(code, i):
    for kw, name, s, e in code.items():
        if kw == "impl" and s <= i <= e:
            return name
    return None


# --- helpers for the rules ---------------------------------------------------------------

def impl_members(code):
    """Every member of every `impl` of a file: (impl name, member, (open, close) of the
    impl's body), a member being (keyword, name, first, last, params paren, body brace)."""
    for kw, name, s, e in code.items():
        if kw == "impl" and code.t(s + 2) == "{":
            body = (s + 2, code.partner[s + 2])
            for m in code.members(body[0] + 1, body[1]):
                yield name, m, body


def member_at(code, i):
    """(impl name, member) of the impl member holding sig index i, or None."""
    for name, m, _ in impl_members(code):
        if m[2] <= i <= m[3]:
            return name, m
    return None


def require_conditions(code):
    """(first, last) sig ranges of every `require` condition, `require let` included: from
    the word after `require` to the token before its `;`, nested blocks skipped."""
    out = []
    for i, t in enumerate(code.sig):
        if t.text != "require" or t.kind != "word":
            continue
        j = i + 1
        while j < len(code.sig) and code.t(j) != ";":
            j = code.partner[j] + 1 if code.t(j) in OPEN else j + 1
        out.append((i + 1, j - 1))
    return out


def touched_actions(code, idxs):
    """Actions whose guard goals an edit at these sig indices can change: those with the
    edit inside a `require` condition (a goal's id digests its condition's text)."""
    conds = require_conditions(code)
    out = set()
    for i in idxs:
        if any(a <= i <= b for a, b in conds):
            m = member_at(code, i)
            if m and m[1][0] == "action":
                out.add(f"{m[0]}::{m[1][1]}")
    return out


def free_words(code, lo, hi):
    """Word occurrences in sig[lo..hi] that resolve by scope: not after `.` or `::`, not
    a path's head (before `::`), not a field name or binder before `:` (after `{`, `,`)."""
    out = []
    for i in range(lo, hi + 1):
        if not code.is_word(i):
            continue
        if code.t(i - 1) in (".", "::") or code.t(i + 1) == "::":
            continue
        if code.t(i + 1) == ":" and code.t(i - 1) in ("{", ","):
            continue
        out.append(i)
    return out


def model_items(code, s):
    """The `;`-terminated items of the model item starting at sig s: (first, last) with
    last the `;`, after a leading `..base;` (returned apart), and the body's (open, close)."""
    b = s + 2
    if code.t(b) != "{":
        return None, [], None
    end = code.partner[b]
    base, i = None, b + 1
    if code.t(i) == ".." and code.is_word(i + 1):
        base = code.t(i + 1)
        while i < end and code.t(i) != ";":
            i += 1
        i += 1
    items, start = [], i
    while i < end:
        if code.t(i) in OPEN:
            i = code.partner[i] + 1
            continue
        if code.t(i) == ";":
            items.append((start, i))
            start = i + 1
        i += 1
    return base, items, (b, end) if start == end else None


def model_key_positions(code):
    """sig indices of model setting keys (the first word of a model item, before `=`):
    renaming leaves them as they are."""
    out = set()
    for kw, _, s, e in code.items():
        if kw in ("model", "spec"):
            for a, _ in model_items(code, s)[1]:
                if code.is_word(a) and code.t(a + 1) == "=":
                    out.add(a)
    return out


def model_settings(code, model, seen=frozenset()):
    """{key: (first, last)} sig ranges of a model's (or spec item's) settings, following
    `..base` and `spec = name;`. An item already being followed is not followed again: a
    model may share its name with the spec item it names (`model main { spec = main; }`),
    which would otherwise recurse without end."""
    for kw, name, s, e in code.items():
        if kw in ("model", "spec") and name == model and s not in seen:
            seen = seen | {s}
            base, items, _ = model_items(code, s)
            out = model_settings(code, base, seen) if base else {}
            for a, semi in items:
                if code.t(a) == "spec" and code.t(a + 1) == "=":  # `spec = main;`
                    out.update(model_settings(code, code.t(a + 2), seen))
                elif code.is_word(a) and code.t(a + 1) == "=":
                    out[code.t(a)] = (a + 2, semi - 1)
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
    """(file, code, member, impl body) of `struct`'s member `name` in the closure."""
    for f, code in closure.codes().items():
        for iname, m, body in impl_members(code):
            if iname == struct and m[1] == name:
                return f, code, m, body
    return None


def fresh_namer(taken):
    """Plain fresh spellings zq1, zq2, .. not in `taken` (which it extends)."""
    n = [0]

    def plain():
        while True:
            n[0] += 1
            w = f"zq{n[0]}"
            if w not in taken:
                taken.add(w)
                return w
    return plain


# Spellings special in a code generator's target language (Rust, TypeScript, the driver).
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
#
# Each rule is `(closure, rng, ctx) -> Rewrite | None`; ctx holds `reserved` (spellings never
# renamed), `keys` (model setting keys, renamed by position only, never produced) and
# `model`. What a rule keeps is checked by rewrite_fuzz.py: `verdict`, `counts`,
# `actions` and `guards` (--cover goals), `cases` (case inputs), `replay` (base cases
# replayed), `ir` (check --ir equal modulo names), `types` (spock types equal), `weak` (R9).

KEEP_ALL = {"verdict", "counts", "actions", "guards", "cases", "replay"}
WORD = re.compile(r"[A-Za-z][A-Za-z0-9_]*|_[A-Za-z0-9_]+")


def r1_rename(closure, rng, ctx):
    """A bijection from spellings to fresh ones, on every word of the closure except
    reserved spellings and model setting keys; a renamed module's file is renamed too."""
    renamable = set()  # words with an occurrence a rename reaches (not a setting key)
    for code in closure.codes().values():
        keys = model_key_positions(code)
        renamable |= {t.text for i, t in enumerate(code.sig) if t.kind == "word" and i not in keys}
    cands = sorted(renamable - ctx["reserved"])
    if not cands:
        return None
    mode = rng.random()
    if mode < 0.3:
        chosen = cands
    elif mode < 0.7:
        chosen = [w for w in cands if rng.random() < 0.3] or [rng.choice(cands)]
    else:
        chosen = [rng.choice(cands)]
    taken = closure.words() | ctx["reserved"] | ctx["keys"]
    plain = fresh_namer(taken)
    names = {}
    for w in chosen:
        r = rng.random()
        if r < 0.3:  # special in a code generator's target language
            # Not one that equals a taken spelling but for case: the Rust driver's fields are
            # snake_case, so `default` beside `Default` is a refusal ("rename one"), not a bug.
            folded = {x.lower() for x in taken}
            opts = [t for t in TARGET_WORDS if t.lower() not in folded]
            new = rng.choice(opts) if opts else None
        elif r < 0.45:  # differs only in case
            new = w[0].swapcase() + w[1:]
        elif r < 0.55:  # differs only by a leading underscore
            new = w.lstrip("_") if w.startswith("_") else "_" + w
        elif r < 0.6:
            new = (w + "_" + "x" * 200)[:240]
        else:
            new = None
        if not new or new in taken or not WORD.fullmatch(new):
            new = plain()
        taken.add(new)
        names[w] = new

    def per_file(f, code):
        keys = model_key_positions(code)
        return apply_edits(code.src, [(t.pos, t.end, names[t.text]) for i, t in enumerate(code.sig)
                                      if t.kind == "word" and t.text in names and i not in keys])
    out = rewrite_files(closure, per_file)
    files = {}
    for f, t in out.files.items():
        stem = f[:-len(".spock")]
        files[f if f == closure.main else names.get(stem, stem) + ".spock"] = t
    return Rewrite("R1", Closure(files, closure.main), KEEP_ALL | {"ir", "codegen"},
                   f"rename {len(names)} of {len(cands)}", names)


def _shuffled(rng, xs):
    order = xs[:]
    rng.shuffle(order)
    return order if order != xs else None


def r2_reorder_items(closure, rng, ctx):
    """Shuffles a file's top-level items, or an impl's members, or a model's items."""
    changed = [False]

    def per_file(f, code):
        items = code.items()
        if len(items) > 1 and rng.random() < 0.5:
            starts = [s for _, _, s, _ in items]
            ends = [code.sig[x].pos for x in starts[1:]] + [len(code.src)]
            segs = [code.src[code.sig[a].pos:b] for a, b in zip(starts, ends)]
            segs = [x if x.endswith("\n") else x + "\n" for x in segs]
            order = _shuffled(rng, segs)
            if order:
                changed[0] = True
                return apply_edits(code.src, [(code.sig[starts[0]].pos, len(code.src), "".join(order))])
        edits = []
        for kw, name, s, e in items:
            if kw == "impl" and code.t(s + 2) == "{" and rng.random() < 0.7:
                ms = code.members(s + 3, code.partner[s + 2])
                texts = [code.chars(m[2], m[3]) for m in ms]
                order = _shuffled(rng, texts) if len(ms) > 1 else None
                if order:
                    edits += [(code.sig[m[2]].pos, code.sig[m[3]].end, t) for m, t in zip(ms, order)]
            elif kw == "model" and rng.random() < 0.5:
                _, its, whole = model_items(code, s)
                texts = [code.chars(x, y) for x, y in its]
                order = _shuffled(rng, texts) if whole and len(its) > 1 else None
                if order:
                    edits += [(code.sig[x].pos, code.sig[y].end, t) for (x, y), t in zip(its, order)]
        changed[0] |= bool(edits)
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    return Rewrite("R2", out, KEEP_ALL, "reorder items") if changed[0] else None


def r3_reorder_literal_fields(closure, rng, ctx):
    """Permutes the `name: expr` entries of a literal (`..base` stays first)."""
    d = decls(closure)
    touched, n = set(), [0]

    def per_file(f, code):
        edits, done = [], []
        for w, ob, cb in literal_sites(code, d):
            if any(a <= ob <= b for a, b in done) or rng.random() < 0.5:
                continue
            parts = code.split_commas(ob + 1, cb)
            rest = parts[1:] if parts and code.t(parts[0][0]) == ".." else parts
            texts = [code.chars(a, b) for a, b in rest]
            order = _shuffled(rng, texts) if len(rest) > 1 else None
            if order:
                edits.append((code.sig[rest[0][0]].pos, code.sig[rest[-1][1]].end, ", ".join(order)))
                done.append((ob, cb))
                touched.update(touched_actions(code, [ob]))
                n[0] += 1
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    return Rewrite("R3", out, KEEP_ALL, f"reorder fields of {n[0]} literals",
                   touched=touched) if n[0] else None


STEP_ONLY = {"one_of", "random"}


def _next_member(closure, ctx):
    sn = state_and_next(closure, ctx["model"])
    found = find_member(closure, *sn) if sn else None
    if not found:
        return None
    f, code, m, body = found
    if params(code, m[4]) != [("self", None)]:
        return None
    if any(code.t(i) in STEP_ONLY for i in range(m[5], code.partner[m[5]])):
        return None  # a random next is its arms (RFD0012): nothing may wrap or join them
    step = code.statements(m[5] + 1, code.partner[m[5]])[-1]
    return (sn[0], f, code, m, body, step) if step else None


def r4_dead_action(closure, rng, ctx):
    """Adds `action zq_dead(self) -> S { require false; self }` as a branch of next."""
    found = _next_member(closure, ctx)
    name = "zq_dead"
    if not found or name in closure.words():
        return None
    st, f, code, m, body, (a, b) = found
    if code.t(a) == "any" and code.t(a + 1) == "{" and code.partner[a + 1] == b:
        sep = "" if code.t(b - 1) == "," else ","
        edits = [(code.sig[b].pos, code.sig[b].pos, f"{sep} self.{name}() ")]
    else:
        edits = [(code.sig[a].pos, code.sig[b].end, f"any {{ {{ {code.chars(a, b)} }}, self.{name}() }}")]
    edits.append((code.sig[body[1]].pos, code.sig[body[1]].pos,
                  f"\n    action {name}(self) -> {st} {{ require false; self }}\n"))
    files = dict(closure.files)
    files[f] = apply_edits(code.src, edits)
    return Rewrite("R4", Closure(files, closure.main), KEEP_ALL, "dead action in next",
                   touched={f"{st}::{name}"})


def r5_constant_field(closure, rng, ctx):
    """Adds `zq_k: 0..=0` to the state struct and `zq_k: 0` to its literals."""
    sn = state_and_next(closure, ctx["model"])
    if not sn:
        return None
    st = sn[0]
    d = decls(closure)
    if st not in d["structs"] or "zq_k" in closure.words():
        return None
    touched, ok, found = set(), [True], [False]

    def per_file(f, code):
        edits = []
        for kw, name, s, e in code.items():
            if f == closure.main and kw == "struct" and name == st and code.t(s + 2) == "{":
                found[0] = True
                c = code.partner[s + 2]
                sep = " " if code.t(c - 1) in (",", "{") else ", "
                edits.append((code.sig[c].pos, code.sig[c].pos, f"{sep}zq_k: 0..=0 "))
        pats = patterns(code)
        for i in range(len(code.sig) - 1):
            if code.t(i) in (st, "Self") and code.t(i + 1) == "{" and in_pattern(code, i, pats):
                ok[0] = False  # a pattern of the struct would need the field too
        for w, ob, cb in literal_sites(code, d):
            if f != closure.main or code.t(ob - 2) == "::":
                continue  # another module's struct of the same name
            if (w == st or (w == "Self" and enclosing_impl(code, ob) == st)) and code.t(ob + 1) != "..":
                edits.append((code.sig[ob].end, code.sig[ob].end, " zq_k: 0,"))
                touched.update(touched_actions(code, [ob]))
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    if not ok[0] or not found[0]:
        return None
    return Rewrite("R5", out, KEEP_ALL, "constant field zq_k", touched=touched)


def r6_require_true(closure, rng, ctx):
    """Inserts `require true;` before a statement or the step of an action's body."""
    sites = []
    for f, code in closure.codes().items():
        for iname, m, _ in impl_members(code):
            if m[0] != "action" or any(code.t(i) == "random" for i in range(m[5], m[3])):
                continue  # a random next's top must be its arms (RFD0012)
            for st in code.statements(m[5] + 1, code.partner[m[5]]):
                if st is not None:
                    sites.append((f, code, st[0], f"{iname}::{m[1]}"))
    if not sites:
        return None
    f, code, i, act = rng.choice(sites)
    files = dict(closure.files)
    files[f] = apply_edits(code.src, [(code.sig[i].pos, code.sig[i].pos, "require true; ")])
    return Rewrite("R6", Closure(files, closure.main), KEEP_ALL | {"grow"},
                   f"require true in {act}", touched={act})


def _fresh(closure, base):
    name = base
    while name in closure.words():
        name += "_"
    return name


def r7_extract_guard(closure, rng, ctx):
    """`require E;` becomes `require self.zq_g(p, ..);` with `fn zq_g(self, p: T, ..) -> Bool
    { E }` in the same impl. E's free words must be parameters of the action, words bound
    in E (and not elsewhere in the action), or globals no pattern of the action binds."""
    sites = []
    for f, code in closure.codes().items():
        for iname, m, body in impl_members(code):
            ps = params(code, m[4]) if m[0] == "action" else None
            if ps is None:
                continue
            for st in code.statements(m[5] + 1, code.partner[m[5]])[:-1]:
                if code.t(st[0]) == "require" and code.t(st[0] + 1) != "let":
                    sites.append((f, code, iname, m, ps, st, body))
    rng.shuffle(sites)
    for f, code, iname, m, ps, (a, semi), body in sites:
        lo, hi = a + 1, semi - 1
        pn = {p for p, _ in ps if p != "self"}
        inner = bound_words(code, lo, hi)
        outside = bound_words(code, m[2], lo - 1) | bound_words(code, hi + 1, m[3])
        words = {code.t(i) for i in free_words(code, lo, hi)}
        # A word both bound inside E and bound or a parameter outside it may name both:
        # the tool can't tell which occurrence is which, so the site is ineligible.
        if words & STEP_ONLY or inner & (outside | pn) or (words - pn) & outside:
            continue
        used = [p for p, _ in ps if p in words]
        fname = _fresh(closure, "zq_g")
        has_self = ("self", None) in ps
        sig = ", ".join((["self"] if has_self else []) + [f"{p}: {t}" for p, t in ps if p in used])
        call = (f"self.{fname}({', '.join(used)})" if has_self
                else f"{iname}::{fname}({', '.join(used)})")
        files = dict(closure.files)
        files[f] = apply_edits(code.src, [
            (code.sig[lo].pos, code.sig[hi].end, call),
            (code.sig[body[1]].pos, code.sig[body[1]].pos,
             f"\n    fn {fname}({sig}) -> Bool {{ {code.chars(lo, hi)} }}\n")])
        return Rewrite("R7", Closure(files, closure.main), KEEP_ALL,
                       f"extract a require of {iname}::{m[1]}", touched={f"{iname}::{m[1]}"})
    return None


def r8_inline_fn(closure, rng, ctx):
    """`self.f()` of a non-recursive `fn f(self) -> T` of the same impl becomes `(E)`, or
    `({ LETS; E })` when the body has lets, where no free word of the body is bound in the
    caller."""
    cands = []
    for f, code in closure.codes().items():
        for iname, m, _ in impl_members(code):
            if m[0] != "fn" or params(code, m[4]) != [("self", None)]:
                continue
            bl, bh = m[5] + 1, code.partner[m[5]] - 1
            if bl > bh or any(code.t(i) == m[1] for i in range(bl, bh + 1)):
                continue
            stmts = code.statements(bl, bh + 1)
            if stmts[-1] is None or any(code.t(x) != "let" for x, _ in stmts[:-1]):
                continue
            text = code.chars(bl, bh)
            free = {code.t(i) for i in free_words(code, bl, bh)} - bound_words(code, bl, bh)
            cands.append((f, iname, m[1], f"({text})" if len(stmts) == 1 else f"({{ {text} }})", free))
    rng.shuffle(cands)
    for home, iname, fname, repl, free in cands:
        touched, n = set(), [0]

        def per_file(f, code):
            edits = []
            if f != home:  # an impl of another file's struct of the same name
                return code.src
            for name, m, _ in impl_members(code):
                caller = bound_words(code, m[2], m[3]) | {p for p, _ in (params(code, m[4]) or [])}
                if name != iname or free & caller:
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
    """Shuffles the branches of next's top-level `any { .. }`."""
    found = _next_member(closure, ctx)
    if not found:
        return None
    st, f, code, m, body, (a, b) = found
    if not (code.t(a) == "any" and code.t(a + 1) == "{" and code.partner[a + 1] == b):
        return None
    parts = code.split_commas(a + 2, b)
    texts = [code.chars(x, y) for x, y in parts]
    order = _shuffled(rng, texts) if len(parts) > 1 else None
    if not order:
        return None
    files = dict(closure.files)
    files[f] = apply_edits(code.src, [(code.sig[x].pos, code.sig[y].end, t)
                                      for (x, y), t in zip(parts, order)])
    return Rewrite("R9", Closure(files, closure.main), {"weak", "actions", "guards", "replay"},
                   "reorder next's branches")


LAYOUT = ["  ", "\n", "\n\n    ", " /* zq */ ", " // zq\n", "\t", " /* a /* nested */ b */ "]


def r10_layout(closure, rng, ctx):
    """Whitespace and comments between tokens, require conditions included: goal ids digest a
    condition's syntax tree, not its text (issue #71)."""
    def per_file(f, code):
        out, at = [], 0
        for i, t in enumerate(code.sig):
            gap = code.src[at:t.pos]
            if i and rng.random() >= 0.75:
                gap += rng.choice(LAYOUT)
            out += [gap, t.text]
            at = t.end
        out.append(code.src[at:])
        return "".join(out)
    return Rewrite("R10", rewrite_files(closure, per_file), KEEP_ALL | {"ir", "types"}, "layout")


DECL_HEADS = {"const", "fn", "action", "type", "struct", "model", "impl", "spec", "use"}


def r12_qualify(closure, rng, ctx):
    """`Read` to `Pc::Read`, and back where `Read` names nothing else: only for
    constructors declared in the same file, declared once, never bound by a pattern of the
    file, and spelled unlike any other global (a const or fn wins over a constructor)."""
    d = decls(closure)
    others = d["globals"] | d["dup_ctors"] | ctx["reserved"]
    touched, n = set(), [0]

    def per_file(f, code):
        mine = decls(Closure({f: code.src}, f))["ctors"]
        bound = bound_words(code, 0, len(code.sig) - 1)
        ok = {c for c in mine if c not in others and c not in bound}
        skip = [(s, e) for kw, _, s, e in code.items() if kw in ("type", "struct", "use", "model")]
        edits = []
        for i in range(len(code.sig)):
            if any(s <= i <= e for s, e in skip) or code.t(i - 1) in DECL_HEADS or rng.random() < 0.5:
                continue
            w = code.t(i)
            if code.is_word(i) and w in ok and code.t(i - 1) not in (".", "::") and code.t(i + 1) != "::":
                edits.append((code.sig[i].pos, code.sig[i].pos, f"{mine[w][0]}::"))
            elif (code.is_word(i) and code.t(i + 1) == "::" and code.t(i + 2) in ok
                  and mine[code.t(i + 2)][0] == w and code.t(i - 1) != "::"):
                edits.append((code.sig[i].pos, code.sig[i + 2].pos, ""))
            else:
                continue
            n[0] += 1
            touched.update(touched_actions(code, [i]))
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    return Rewrite("R12", out, KEEP_ALL | {"ir"}, f"(un)qualify {n[0]} constructors",
                   touched=touched) if n[0] else None


def r13_shorthand(closure, rng, ctx):
    """`S { x }` to `S { x: x }` and back, in literals (not patterns)."""
    d = decls(closure)
    touched, n = set(), [0]

    def per_file(f, code):
        edits = []
        for w, ob, cb in literal_sites(code, d):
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
    return Rewrite("R13", out, KEEP_ALL | {"ir"}, f"shorthand at {n[0]} fields",
                   touched=touched) if n[0] else None


def r14_self(closure, rng, ctx):
    """`Self { .. }` to `S { .. }` and back inside `impl S`, S a struct of the same file."""
    d = decls(closure)
    touched, n = set(), [0]

    def per_file(f, code):
        edits = []
        mine = decls(Closure({f: code.src}, f))["structs"]
        for w, ob, cb in literal_sites(code, d):
            st, i = enclosing_impl(code, ob), ob - 1
            if st not in mine or rng.random() < 0.5:
                continue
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
    return Rewrite("R14", out, KEEP_ALL | {"ir"}, f"Self/struct name at {n[0]} literals",
                   touched=touched) if n[0] else None


def r15_call_form(closure, rng, ctx):
    """`self.f(a)` to `S::f(self, a)` and back, for members `f` of the enclosing `impl S`
    of the same file."""
    touched, n = set(), [0]

    def per_file(f, code):
        d = decls(Closure({f: code.src}, f))
        edits, last = [], -1
        for i in range(len(code.sig) - 4):
            if code.sig[i].pos < last or rng.random() < 0.5:
                continue
            st = enclosing_impl(code, i)
            members = d["impls"].get(st, {})
            if (code.t(i) == "self" and code.t(i + 1) == "." and code.t(i + 2) in members
                    and code.t(i + 3) == "(" and code.t(i - 1) not in (".", "::")):
                empty = code.partner[i + 3] == i + 4
                edits.append((code.sig[i].pos, code.sig[i + 3].end,
                              f"{st}::{code.t(i + 2)}(self{'' if empty else ', '}"))
            elif (code.t(i) == st and code.t(i + 1) == "::" and code.t(i + 2) in members
                  and code.t(i + 3) == "(" and code.t(i + 4) == "self"
                  and code.t(i + 5) in (",", ")") and code.t(i - 1) != "::"):
                end = i + 5 if code.t(i + 5) == "," else i + 4
                edits.append((code.sig[i].pos, code.sig[end].end, f"self.{code.t(i + 2)}("))
            else:
                continue
            last = edits[-1][1]
            n[0] += 1
            touched.update(touched_actions(code, [i]))
        return apply_edits(code.src, edits)
    out = rewrite_files(closure, per_file)
    return Rewrite("R15", out, KEEP_ALL | {"ir"}, f"call form at {n[0]} calls",
                   touched=touched) if n[0] else None


RULES = {"R1": r1_rename, "R2": r2_reorder_items, "R3": r3_reorder_literal_fields,
         "R4": r4_dead_action, "R5": r5_constant_field, "R6": r6_require_true,
         "R7": r7_extract_guard, "R8": r8_inline_fn, "R9": r9_reorder_next,
         "R10": r10_layout, "R12": r12_qualify, "R13": r13_shorthand, "R14": r14_self,
         "R15": r15_call_form}


def compose(closure, rng, ctx, rules, k):
    """Applies k rules in sequence, each drawn from `rules` among those with a site in the
    spec as rewritten so far. None if no rule has a site."""
    out, cur = None, closure
    for _ in range(k):
        c = dict(ctx, model=out.names.get(ctx["model"], ctx["model"]) if out else ctx["model"])
        for name in rng.sample(rules, len(rules)):
            r = RULES[name](cur, rng, c)
            if r is not None:
                out = r if out is None else out.then(r)
                cur = r.closure
                break
    return out
