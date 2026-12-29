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
    rf'(?:\s*,\s*({ID})\s*\|->\s*\3\[(?:{ID}|"[A-Za-z0-9_]+")\])?\s*\]\s*>>'
)
DEFAULT = "defaultInitValue"


@dataclass
class Frames:
    variants: dict
    addresses: dict
    labels: dict
    types: dict
    defaults: set


def frames(source, code, snake):
    """Recognize frames saving a return address and up to one local."""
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
    for name, pc, local in pushes:
        local = local or None
        if fields.setdefault(name, local) != local:
            raise ValueError("inconsistent procedure shape")
        addresses.setdefault(name, set()).add(pc)
        if local:
            key = snake(local)
            if key in ("pc", "procedure") or labels.setdefault(key, local) != local:
                raise ValueError("ambiguous local name")
    if not defaults or len(set(defaults)) != len(defaults) or not set(defaults) <= set(fields.values()):
        raise ValueError("unsupported default binding")

    declarations = re.findall(r"^type Msg =\n((?:    \|[^\n]+\n)+)\n", code, re.MULTILINE)
    if len(declarations) != 1 or len(re.findall(r"^(?:type|struct) Msg\b", code, re.MULTILINE)) != 1:
        raise ValueError("ambiguous stack schema")
    variants = {}
    types = {"pc": ("String",), "procedure": ("String",)}
    for line in declarations[0].splitlines():
        arm = re.fullmatch(
            rf"    \| ({ID}) \{{ pc: String(?:, ({ID}): (String|Bool|Option<String>|Option<Bool>))? \}}",
            line,
        )
        if (not arm or arm[1] in variants or arm[1] not in fields
                or (arm[2] and arm[2] not in labels) or fields[arm[1]] != labels.get(arm[2])):
            raise ValueError("variant differs from source procedure")
        payload = {"pc": ("String",)}
        if arm[2]:
            key, declared = arm[2], arm[3]
            if declared.startswith("Option<") != (labels[key] in defaults):
                raise ValueError("incorrect default representation")
            if not re.search(rf"^    {key}: Map<\w+, {declared}>,$", code, re.MULTILINE):
                raise ValueError("local and stack types disagree")
            ty = (declared,)
            if declared.startswith("Option<"):
                ty = ("pcal-option", (declared[7:-1],))
                init = (
                    rf"^ +{key}:\s*\{{\s*p -> \{{\s*let _none: {declared} = None;\s*_none\s*\}}"
                    r" for p(?:: ProcSet| in proc_set\(\))\s*\},"
                )
                if not re.search(init, code, re.MULTILINE):
                    raise ValueError("missing default initialization")
            if types.setdefault(key, ty) != ty:
                raise ValueError("ambiguous procedure field type")
            payload[key] = ty
        variants[arm[1]] = payload
    if variants.keys() != fields.keys():
        raise ValueError("incomplete stack schema")
    return Frames(variants, addresses, labels, types, {snake(n) for n in defaults})
