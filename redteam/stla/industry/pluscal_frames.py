"""Match PlusCal call-stack records against the generated procedure variants."""

from dataclasses import dataclass
import re

if __package__:
    from .witness_constants import _module_body
else:
    from witness_constants import _module_body

ID = r"[A-Za-z_][A-Za-z0-9_]*"
PUSH = re.compile(
    rf'<<\s*\[\s*procedure\s*\|->\s*"({ID})"\s*,\s*pc\s*\|->\s*"({ID})"'
    rf'((?:\s*,\s*{ID}\s*\|->\s*{ID}\[(?:{ID}|"[A-Za-z0-9_]+")\])*)\s*\]\s*>>'
)
LOCAL = re.compile(rf",\s*({ID})\s*\|->\s*({ID})\[")
MEMBER = re.compile(rf", ({ID}): (String|Bool|Atom|Set<Atom>|Option<(?:String|Bool|Atom)>)")
DEFAULT = "defaultInitValue"


@dataclass
class Frames:
    variants: dict
    addresses: dict
    labels: dict
    types: dict
    defaults: set


def _default_map(code, key, declared):
    """Check an inline or let-bound default in the returned State."""
    actions = re.findall(r"^    action init\(\) -> State \{\n(.*?)^    \}$", code, re.M | re.S)
    if len(actions) != 1:
        return False
    body = actions[0]
    value = (
        rf"\{{\s*p -> \{{\s*let _none: {declared} = None;\s*_none\s*\}}"
        r" for p(?:: ProcSet| in proc_set\(\))\s*\}"
    )
    if re.search(rf"^ +{key}:\s*{value},", body, re.M):
        return True
    # A binder elsewhere or an unused initializer does not establish this field.
    types = re.findall(rf"^    {key}: (Map<\w+, {declared}>),$", code, re.M)
    if len(types) != 1 or len(re.findall(rf"\blet\s+{key}\b", body)) != 1:
        return False
    result = re.search(rf"^        State \{{\s*({ID}(?:,\s*{ID})*,?)\s*\}}\s*\Z", body, re.M)
    if not result or re.findall(ID, result[1]).count(key) != 1:
        return False
    binding = rf"^        let {key}: {types[0]} = {value};$"
    return bool(re.search(binding, body[:result.start()], re.M))


def frames(source, code, snake, atoms):
    """Recover a procedure's saved locals and possible return addresses."""
    body = _module_body(source)
    if not body or not snake:
        raise ValueError("missing PlusCal module")
    if len(re.findall(r"^CONSTANT defaultInitValue\s*$", body, re.MULTILINE)) != 1:
        raise ValueError("ambiguous default")
    stack = r"stack\s*=\s*\[self\s+\\in\s+ProcSet\s*\|->\s*<<\s*>>\s*\]"
    if not re.search(stack, body) or not re.search(r"^    stack: Map<\w+, Seq<Msg>>,$", code, re.MULTILINE):
        raise ValueError("unrecognized stack")
    defaults = re.findall(
        rf"\b({ID})\s*=\s*\[\s*self\s+\\in\s+ProcSet\s*\|->\s*{DEFAULT}\s*\]", body
    )
    pushes = PUSH.findall(body)
    if not pushes or len(pushes) != len(re.findall(r"\bprocedure\s*\|->", body)):
        raise ValueError("unsupported return record")
    fields, addresses = {}, {}
    labels = {"pc": "pc", "procedure": "procedure"}
    for name, pc, saved in pushes:
        locals_ = []
        for local, origin in LOCAL.findall(saved):
            key = snake(local)
            if (origin != local or key in ("pc", "procedure") or key in locals_
                    or labels.setdefault(key, local) != local):
                raise ValueError("ambiguous local name")
            locals_.append(key)
        if fields.setdefault(name, locals_) != locals_:
            raise ValueError("inconsistent procedure shape")
        addresses.setdefault(name, set()).add(pc)
    if not defaults or len(set(defaults)) != len(defaults) or not set(defaults) <= set(labels.values()):
        raise ValueError("unsupported default binding")

    declarations = re.findall(r"^type Msg =\n((?:    \|[^\n]+\n)+)\n", code, re.MULTILINE)
    if len(declarations) != 1 or len(re.findall(r"^(?:type|struct) Msg\b", code, re.MULTILINE)) != 1:
        raise ValueError("ambiguous stack schema")
    variants = {}
    types = {"pc": ("String",), "procedure": ("String",)}
    for line in declarations[0].splitlines():
        arm = re.fullmatch(rf"    \| ({ID}) \{{ pc: String(.*) \}}", line)
        if not arm or arm[1] in variants or arm[1] not in fields:
            raise ValueError("unexpected variant")
        entries = MEMBER.findall(arm[2])
        if ("".join(f", {k}: {t}" for k, t in entries) != arm[2]
                or [key for key, _ in entries] != fields[arm[1]]):
            raise ValueError("variant differs from source procedure")
        payload = {"pc": ("String",)}
        for key, declared in entries:
            if declared.startswith("Option<") != (labels[key] in defaults):
                raise ValueError("incorrect default representation")
            if not re.search(rf"^    {key}: Map<\w+, {declared}>,$", code, re.MULTILINE):
                raise ValueError("local and stack types disagree")
            if "Atom" in declared:
                domain = atoms("Atom")
                if not isinstance(domain, frozenset) or DEFAULT in domain:
                    raise ValueError("ambiguous model value")
                ty = ("atom", domain)
                if declared == "Set<Atom>":
                    ty = ("Set", ty)
            else:
                ty = (declared.removeprefix("Option<").removesuffix(">"),)
            if declared.startswith("Option<"):
                ty = ("pcal-option", ty)
                if not _default_map(code, key, declared):
                    raise ValueError("missing default initialization")
            if types.setdefault(key, ty) != ty:
                raise ValueError("ambiguous procedure field type")
            payload[key] = ty
        variants[arm[1]] = payload
    if variants.keys() != fields.keys():
        raise ValueError("incomplete stack schema")
    return Frames(variants, addresses, labels, types, {snake(n) for n in defaults})
