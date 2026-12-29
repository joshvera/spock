"""Check a narrow class of constant overrides against the original module."""
import json
import re


def configuration_text(config):
    """A license banner, comment or quoted string cannot supply bindings."""
    cfg = config.lstrip()
    if cfg.startswith("(*"):
        header, end, rest = cfg[2:].partition("*)")
        if not end or "(*" in header or not rest.startswith(("\n", "\r\n")):
            return ""
        cfg = rest
    cfg = re.sub(
        r'"(?:[^"\\\n]|\\[^\n])*"|\\\*[^\n]*',
        lambda m: "?" if m[0].startswith('"') else "",
        cfg,
    )
    if '"' in cfg or "(*" in cfg or "*)" in cfg:
        return ""
    return cfg


def _module_without_comments(source):
    # Blanking comments keeps separate tokens separate, including across lines.
    # Preserve string literals so comment syntax inside one cannot end the line.
    fragments = []
    depth = 0
    at = 0
    while at < len(source):
        if source.startswith("(*", at):
            depth += 1
            fragments.append(" ")
            at += 2
        elif depth and source.startswith("*)", at):
            depth -= 1
            at += 2
        elif depth:
            if source[at] == "\n":
                fragments.append("\n")
            at += 1
        elif source.startswith("\\*", at):
            end = source.find("\n", at)
            at = len(source) if end < 0 else end
        elif source[at] == '"':
            quoted = re.compile(r'"(?:[^"\\\n]|\\[^\n])*"').match(source, at)
            if not quoted:
                return ""
            fragments.append(quoted[0])
            at = quoted.end()
        else:
            fragments.append(source[at])
            at += 1
    return "" if depth else "".join(fragments)


def _literal(source, target):
    # Only top-level, single-line, nullary definitions. Guard against both
    # shadowing and a value continuing into the next line.
    definitions = list(re.finditer(rf"^{target}[ \t]*==", source, re.MULTILINE))
    if len(definitions) != 1:
        return None
    start = definitions[0].end()
    body, _, rest = source[start:].partition("\n")
    if not re.match(r"^(?:----|====|[A-Za-z_]\w*(?:\([^()\n]*\))?\s*==)", rest.lstrip("\n")):
        return None
    return body.strip()


def _matches(name, literal, code, model, labels):
    # Verify the exact optimized enum or the exact typed constant, including
    # the sequence order and duplicates when a tuple is stored as a sequence.
    # JSON and TLA+ escape syntaxes differ. Restrict the bridge to direct
    # literals rather than reinterpreting an escaped TLA+ expression.
    if "\\" in literal:
        return False
    try:
        if literal.startswith("{") and literal.endswith("}"):
            values = json.loads("[" + literal[1:-1] + "]")
            enum = name[0].upper() + name[1:]
            return (
                enum in labels and all(isinstance(v, str) for v in values)
                and len(values) == len(labels[enum])
                and set(values) == {json.loads(s) for s in labels[enum].values()}
            )
        if literal.startswith("<<") and literal.endswith(">>"):
            values = json.loads("[" + literal[2:-2] + "]")
            if not values:
                return False
            if all(type(v) is int for v in values):
                ty = "Seq<Int>"
            elif all(type(v) is str for v in values):
                ty = "Seq<String>"
            else:
                return False
            expected = json.dumps(values)
            if len(values) >= 2:
                # A fixed-length tuple is another exact representation of
                # the same TLA+ sequence. Check both arity and element types.
                elem = ty[4:-1]
                fixed = "(" + ", ".join([elem] * len(values)) + ")"
                if f"const {name.upper()}: {fixed};" in code:
                    ty = fixed
                    expected = "(" + expected[1:-1] + ")"
        elif re.fullmatch(r"-?(0|[1-9]\d*)", literal):
            ty, expected = "Int", literal
        else:
            return False
    except (ValueError, RecursionError):
        return False
    const = name.upper()
    return (
        re.findall(rf"^const {const}: ([^;\n]+);$", code, re.MULTILINE) == [ty]
        and re.findall(rf"^[ \t]+const {const} = ([^;\n]+);$", model, re.MULTILINE) == [expected]
    )


def _module_body(source):
    if not source or "\ufffd" in source:
        return None
    src = _module_without_comments(source)
    modules = list(re.finditer(r"^-{4,}\s*MODULE\s+\w+\s*-{4,}", src, re.MULTILINE))
    ends = list(re.finditer(r"^={4,}\s*$", src, re.MULTILINE))
    if len(modules) != 1 or len(ends) != 1:
        return None
    return src[modules[0].end():ends[0].end()]


def atom_unions(source):
    """Recognize V \\cup {"s"} map values with a matching literal initializer."""
    body = _module_body(source)
    if not body:
        return []
    ident = r"[A-Za-z_][A-Za-z_0-9]*"
    unions = []
    for field, keys, domain, label in re.findall(
        rf'^[ \t]*/\\\s+({ident})\s+\\in\s+\[({ident})\s*->\s*({ident})'
        rf'\s+\\cup\s+\{{"([a-z][a-z0-9_]*)"\}}\][ \t]*$', body, re.MULTILINE
    ):
        initial = rf'^[ \t]*/\\\s+{field}\s*=\s*\[{ident}\s+\\in\s+{keys}\s*\|->\s*"{label}"\][ \t]*$'
        if len(re.findall(initial, body, re.MULTILINE)) != 1:
            return []
        unions.append((field, keys, domain, label))
    return unions


def conditional_fields(source):
    """Recognize direct record fields guarded by a simple Boolean operator.

    The absent branch is only provenance. This does not assign an encoding to
    None, or interpret an arbitrary sentinel as an empty tuple.
    """
    body = _module_body(source)
    if not body:
        return {}
    body = re.sub(r'"(?:[^"\\\n]|\\.)*"', '""', body)
    ident = r"[A-Za-z_][A-Za-z_0-9]*"
    fields = {}
    for match in re.finditer(
        rf"\b({ident})\s*\|->\s*IF\s+({ident})\s+THEN\s+"
        rf"(?:({ident})\([^;\n]*?\)\s+ELSE\s+FALSE|"
        rf"<<([^<>\n]+)>>\s+ELSE\s+<<\s*>>)\s*(?=,|\])", body
    ):
        key, guard, helper, items = match.groups()
        if key in fields or len(re.findall(rf"\b{key}\s*\|->", body)) != 1:
            fields[key] = None
            continue
        if items is not None:
            items = items.split(",")
            if not all(re.fullmatch(rf"\s*{ident}(?:\.{ident})*\s*", x) for x in items):
                continue
        fields[key] = (guard, helper, len(items) if items else 0)
    return fields


def named_literal(source, name):
    """Read a simple domain from the body of exactly one top-level module."""
    src = _module_body(source)
    if not src:
        return None
    # A record set may start immediately below the definition line.
    src = re.sub(r"^[ \t]+$", "", src, flags=re.MULTILINE)
    src = re.sub(rf"^({name}[ \t]*==)[ \t]*\n[ \t]+(?=\[)", r"\1 ", src, flags=re.MULTILINE)
    return _literal(src, name)


def literal_overrides(cfg, source, code, labels):
    """Refuse operator overrides, module-qualified aliases and computed values."""
    src = _module_body(source)
    models = re.findall(r"^model probe \{\n(.*?)^\}", code, re.MULTILINE | re.DOTALL)
    if not src or len(models) != 1:
        return False
    overrides = list(re.finditer(
        r"^[ \t]*([A-Za-z]\w*)[ \t]*<-[ \t]*([A-Za-z]\w*)[ \t]*$", cfg, re.MULTILINE
    ))
    if len(overrides) != cfg.count("<-"):
        return False
    for binding in overrides:
        name, target = binding.groups()
        directives = re.findall(
            r"^[ \t]*(CONSTANTS?|INIT|NEXT|SPECIFICATION|INVARIANTS?|PROPERT(?:Y|IES)|"
            r"(?:ACTION_)?CONSTRAINTS?|CHECK_DEADLOCK)\b", cfg[:binding.start()], re.MULTILINE
        )
        if not directives or directives[-1] not in ("CONSTANT", "CONSTANTS"):
            return False
        if len(re.findall(rf"\b{name}\s*(?:<-|=)", cfg)) != 1:
            return False
        if re.search(rf"\b{target}\s*(?:<-|=)", cfg):
            return False
        if re.search(rf"^\s*{name}\s*==", src, re.MULTILINE):
            return False
        literal = _literal(src, target)
        if literal is None or not _matches(name, literal, code, models[0], labels):
            return False
    return True
