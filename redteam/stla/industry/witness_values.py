"""Compare TLC's printed values and Spock JSON using the generated State types.

TLC prints a function as a tuple or record when its domain permits it.
Spock reports maps as lists of pairs and sets, sequences and tuples as lists.
Only the field type tells us where order matters and where keys must be unique.
"""
import re


IDENT = r"[A-Za-z_][A-Za-z_0-9]*"
RANGE = r"[-+\w ]+\.\.=?[-+\w ]+"
STRING = r'"[^"\\\x00-\x1f]*"'
INTEGER = r"-?(?:0|[1-9][0-9]*)"


class Unsupported(ValueError):
    """The representation cannot confirm this witness."""


class Reader:
    def __init__(self, text):
        self.text = text
        self.at = 0

    def skip(self):
        self.at = re.compile(r"[ \t\n]*").match(self.text, self.at).end()

    def take(self, token):
        self.skip()
        if self.text.startswith(token, self.at):
            self.at += len(token)
            return True
        return False

    def require(self, token):
        if not self.take(token):
            raise Unsupported

    def read(self, pattern):
        self.skip()
        match = re.compile(pattern).match(self.text, self.at)
        if not match:
            raise Unsupported
        self.at = match.end()
        return match[0]

    def done(self):
        self.skip()
        if self.at != len(self.text):
            raise Unsupported

    def items(self, end, read, separator=","):
        if self.take(end):
            return []
        result = [read()]
        while self.take(separator):
            result.append(read())
        self.require(end)
        return result


class Schema:
    def __init__(self, code):
        self.code = code
        self.records = {}
        self.active = set()

    def fields(self, name):
        if name in self.active:
            raise Unsupported
        if name in self.records:
            return self.records[name]
        if re.search(rf"^type {name}\b", self.code, re.MULTILINE):
            raise Unsupported
        declarations = re.findall(rf"^struct {name}\s*\{{([^{{}}]*)\}}", self.code, re.MULTILINE)
        if len(declarations) != 1:
            raise Unsupported
        self.active.add(name)
        fields = {}
        src = Reader(declarations[0].strip().removesuffix(","))
        while True:
            key = src.read(IDENT)
            if key in fields:
                raise Unsupported
            src.require(":")
            fields[key] = self.type(src)
            if not src.take(","):
                break
        src.done()
        self.active.remove(name)
        self.records[name] = fields
        return fields

    def type(self, src):
        if src.take("("):
            types = src.items(")", lambda: self.type(src))
            if len(types) < 2:
                raise Unsupported
            return ("tuple", *types)
        if re.compile(RANGE).match(src.text, src.at):
            src.read(RANGE)
            return ("Int",)
        name = src.read(IDENT)
        if name in ("String", "Int", "Bool", "Nat"):
            return (name,)
        if name in ("Set", "Seq", "Map"):
            src.require("<")
            args = src.items(">", lambda: self.type(src))
            if len(args) != (2 if name == "Map" else 1):
                raise Unsupported
            return (name, *args)
        # Named integer ranges retain their underlying numeric representation.
        aliases = re.findall(rf"^type {name}\s*=\s*([^;\n]+);", self.code, re.MULTILINE)
        if aliases:
            if (
                len(aliases) != 1 or not re.fullmatch(RANGE, aliases[0])
                or re.search(rf"^struct {name}\b", self.code, re.MULTILINE)
            ):
                raise Unsupported
            return ("Int",)
        return ("record", name, self.fields(name))


def unique(items):
    values = frozenset(items)
    if len(values) != len(items):
        raise Unsupported
    return values


def mapping(pairs):
    unique([key for key, _ in pairs])
    return frozenset(pairs)


def from_json(value, ty):
    kind = ty[0]
    if kind == "Bool" and type(value) is bool:
        return "TRUE" if value else "FALSE"
    if kind == "String" and isinstance(value, str) and re.fullmatch(STRING, '"' + value + '"'):
        return '"' + value + '"'
    if type(value) is int and (kind == "Int" or (kind == "Nat" and value >= 0)):
        return str(value)
    if kind == "record" and isinstance(value, dict) and value.keys() == ty[2].keys():
        return frozenset((k, from_json(v, ty[2][k])) for k, v in value.items())
    if not isinstance(value, list):
        raise Unsupported
    if kind == "tuple" and len(value) == len(ty) - 1:
        return tuple(from_json(v, t) for v, t in zip(value, ty[1:]))
    if kind in ("Set", "Seq"):
        entries = [from_json(v, ty[1]) for v in value]
        return unique(entries) if kind == "Set" else tuple(entries)
    if kind == "Map":
        pairs = []
        for entry in value:
            if not isinstance(entry, list) or len(entry) != 2:
                raise Unsupported
            pairs.append((from_json(entry[0], ty[1]), from_json(entry[1], ty[2])))
        return mapping(pairs)
    raise Unsupported


class PrintedValue(Reader):
    def __init__(self, text, names, snake, budget):
        super().__init__(text)
        self.names = names
        self.snake = snake
        self.budget = budget

    def parse(self, ty):
        kind = ty[0]
        if kind == "Bool":
            return self.read("TRUE|FALSE")
        if kind == "String":
            return self.read(STRING)
        if kind in ("Int", "Nat"):
            return self.read(INTEGER)
        if kind == "Set":
            if self.take("{"):
                return unique(self.items("}", lambda: self.parse(ty[1])))
            if ty[1][0] not in ("Int", "Nat"):
                raise Unsupported
            lo = int(self.read(INTEGER))
            self.require("..")
            hi = int(self.read(INTEGER))
            # Do not expand a printed range beyond the number of values
            # available to match it in the report.
            self.budget -= hi - lo + 1
            if lo > hi or self.budget < 0:
                raise Unsupported
            return frozenset(str(i) for i in range(lo, hi + 1))
        if kind == "Seq":
            self.require("<<")
            return tuple(self.items(">>", lambda: self.parse(ty[1])))
        if kind == "tuple":
            self.require("<<")
            values = []
            for t in ty[1:]:
                if values:
                    self.require(",")
                values.append(self.parse(t))
            self.require(">>")
            return tuple(values)
        if kind == "record":
            self.require("[")
            names = self.names.setdefault(ty[1], {})

            def field():
                label = self.read(IDENT)
                key = self.snake(label)
                if key not in ty[2] or names.setdefault(key, label) != label:
                    raise Unsupported
                self.require("|->")
                return key, self.parse(ty[2][key])

            return mapping(self.items("]", field))
        if kind == "Map":
            return self.function(ty[1], ty[2])
        raise Unsupported

    def function(self, key, value):
        if self.take("<<"):
            if key[0] not in ("Int", "Nat"):
                raise Unsupported
            elems = self.items(">>", lambda: self.parse(value))
            return frozenset((str(i), v) for i, v in enumerate(elems, start=1))
        if self.take("["):
            def field():
                k = from_json(self.read(IDENT), key)
                self.require("|->")
                return k, self.parse(value)
            entries = self.items("]", field)
            if not entries:
                raise Unsupported
            return mapping(entries)

        self.require("(")

        def pair():
            k = self.parse(key)
            self.require(":>")
            return k, self.parse(value)

        entries = self.items(")", pair, "@@")
        if not entries:
            raise Unsupported
        return mapping(entries)


def _size(value):
    if isinstance(value, dict):
        return sum(_size(v) for v in value.values())
    if isinstance(value, list):
        return sum(_size(v) for v in value)
    return 1


def same_value(text, value, ty, names, snake):
    try:
        actual = from_json(value, ty)
        printed = PrintedValue(text, names, snake, _size(value) if ".." in text else 0)
        expected = printed.parse(ty)
        printed.done()
        return actual == expected
    except (ValueError, RecursionError):
        return False
