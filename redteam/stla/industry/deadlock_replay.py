"""Replay a deadlock without suppressing any successor at a possible terminal."""

from dataclasses import dataclass
import re

if __package__:
    from .witness_constants import _module_without_comments, configuration_text
else:
    from witness_constants import _module_without_comments, configuration_text


@dataclass(frozen=True)
class DeadlockPath:
    allowed: str
    terminal: str


IDENT = r"[A-Za-z][A-Za-z_0-9]*"
SPEC = re.compile(
    rf"^Spec[ \t]*==[ \t]*Init +/\\ +\[\]\[({IDENT}(?: +\\/ +{IDENT})*)\]_vars"
    r"( +/\\ +Fairness)?[ \t]*$",
    re.MULTILINE,
)
CONFIG = re.compile(r"^([ \t]*SPECIFICATION[ \t]+)Spec[ \t]*$", re.MULTILINE)
RESERVED = re.compile(
    r"\b(?:SpockWitness\w*|TLCGet|TLCSet|RandomElement|RandomSubset|"
    r"INSTANCE|LOCAL|VIEW|SYMMETRY|ALIAS|(?:ACTION_)?CONSTRAINTS?)\b"
)


def parse_spec(source, config, *, invariant=False):
    """Only the direct, single-module Init /\\ [][Next]_vars form."""
    src = _module_without_comments(source)
    cfg = configuration_text(config)
    if not src or not cfg or "<-" in cfg or RESERVED.search(src) or RESERVED.search(cfg):
        return None
    # Only finite invariant replays may retain a CHOOSE inside the
    # original definitions. They restrict existing edges and recheck the
    # full path. Keep the stricter deadlock policy for terminal enabledness.
    if not invariant and re.search(r"\bCHOOSE\b", src + "\n" + cfg):
        return None
    if (len(CONFIG.findall(cfg)) != 1 or len(CONFIG.findall(config)) != 1
            or len(re.findall(r"\b(?:SPECIFICATION|INIT|NEXT)\b", cfg)) != 1
            or len(re.findall(r"\bMODULE\b", src)) != 1):
        return None
    # An imported user module could bring in more state or change the
    # meaning of an unqualified identifier in the wrapper.
    dependencies = re.findall(r"^EXTENDS\s+([^\n]+)$", src, re.MULTILINE)
    if len(dependencies) != 1 or len(re.findall(r"\bEXTENDS\b", src)) != 1:
        return None
    if any(module.strip() not in {"Naturals", "Integers", "Sequences", "FiniteSets", "TLC"}
           for module in dependencies[0].split(",")):
        return None
    matches = list(SPEC.finditer(src))
    if len(matches) != 1 or len(re.findall(r"\bSpec[ \t\n]*==", src)) != 1:
        return None
    spec = matches[0]
    # Do not silently drop a continuation of a definition.
    boundary = rf"(?:----|====|{IDENT}(?:\([^\n()]*\))?\s*==)"
    if not re.match(boundary, src[spec.end():].lstrip()):
        return None
    # An added stuttering edge must not change any original state variable.
    names = rf"{IDENT}(?:\s*,\s*{IDENT})*"
    variables = re.findall(rf"^VARIABLES?\s+({names})\s*$", src, re.MULTILINE)
    tuples = list(re.finditer(rf"^vars\s*==\s*<<\s*({names})\s*>>\s*$", src, re.MULTILINE))
    if len(variables) != 1 or len(tuples) != 1 or len(re.findall(r"\bVARIABLES?\b", src)) != 1:
        return None
    if not re.match(boundary, src[tuples[0].end():].lstrip()):
        return None
    if re.findall(IDENT, variables[0]) != re.findall(IDENT, tuples[0][1]):
        return None
    return spec[1], spec[2] or ""


def wrapper(source, config, path):
    """Keep the existing constants, fairness and original terminal actions.

    Filtering Next alone can make a live state appear deadlocked. Outside
    the terminal projection leave a self-loop enabled unconditionally. At
    any state satisfying it, use every original successor, unfiltered.
    A projection may be incomplete. Require the full typed path afterwards.
    """
    parsed = parse_spec(source, config)
    if parsed is None:
        return None
    actions, fairness = parsed
    module = (
        "SpockWitnessFilter ==\n  \\/ " + path.allowed + "\n"
        "SpockWitnessTerminal == " + path.terminal + "\n"
        "SpockWitnessInit == Init /\\ SpockWitnessFilter\n"
        f"SpockWitnessStep == IF SpockWitnessTerminal THEN ({actions})\n"
        f"    ELSE ((({actions}) /\\ SpockWitnessFilter') \\/ UNCHANGED vars)\n"
        f"SpockWitnessSpec == SpockWitnessInit /\\ [][SpockWitnessStep]_vars{fairness}\n"
    )
    return module, CONFIG.sub(r"\1SpockWitnessSpec", config)


def restrict_initial(config, path):
    """Narrow only the set of starts, leaving the entire step relation intact.

    Conjoining a state predicate with a temporal specification restricts
    its first state. This needs no reconstruction of Next or of the frame
    tuple. The complete typed trace still has to match on replay.
    """
    if not isinstance(path, DeadlockPath):
        return None
    cfg = configuration_text(config)
    if (not cfg or re.search(r"\b(?:SpockWitness\w*|ALIAS|VIEW|SYMMETRY|(?:ACTION_)?CONSTRAINTS?)\b", cfg)
            or len(re.findall(r"\b(?:INIT|SPECIFICATION)\b", cfg)) != 1):
        return None
    entry = re.compile(rf"^[ \t]*(INIT|SPECIFICATION)\s+({IDENT})[ \t]*$", re.MULTILINE)
    matches = list(entry.finditer(config))
    if len(matches) != 1 or entry.findall(cfg) != [matches[0].groups()]:
        return None
    match = matches[0]
    if len(re.findall(r"\bNEXT\b", cfg)) != int(match[1] == "INIT"):
        return None
    first = path.allowed.splitlines()[0]
    body = f"SpockWitnessStart == {match[2]} /\\ {first}\n"
    return body, config[:match.start(2)] + "SpockWitnessStart" + config[match.end(2):]
