# Semantic Diff (`spock diff`)

`spock diff` compares two specifications structurally and behaviourally, using exact
state-space exploration (COI and POR disabled) so state counts, depths, deadlocks, and
transition graphs are directly comparable.

## Usage

### Pair mode

```sh
# Compare two .spock specs
spock diff old.spock new.spock

# Compare a TLA+ spec + .cfg against a .spock port (or migrated output)
spock diff DieHard.tla DieHard.cfg specs/die_hard.spock

# Auto-discover sibling .cfg when omitted
spock diff DieHard.tla specs/die_hard.spock

# Machine-readable NDJSON output (one JSON object per model pair per line)
spock diff --json old.spock new.spock
```

### Git mode (default)

Running `spock diff` with no positional arguments inspects all `.spock` and `.tla` files
changed in your branch and working tree (commits since base, staged, unstaged, and untracked)
against `--base` (defaulting to `origin/main`, or `HEAD` when `origin/main` does not exist):

```sh
spock diff
spock diff --base HEAD~1 --json
```

### Common flags

- `--json` — emit one JSON object per model pair per line on stdout.
- `--base <REV>` — base revision for git mode (default `origin/main` else `HEAD`).
- `--model <NAME>` — compare only the named model.
- `--max-states <N>` — per-side state exploration limit (default `1_000_000`).
- `--depth <K>` — maximum BFS depth per side.
- `--structural` — report only structural changes (fields, actions, guards, properties,
  constants) without running behavioural exploration.
- `--quiet` — suppress human output and report only via exit code.

## Verdicts and exit codes

| Verdict | Exit code | Meaning |
|---|---|---|
| `identical` | `0` | Proven bijection between explored transition systems (up to renaming of fields/values). |
| `bisimilar` | `1` | Proven observable bisimulation over shared state fields (different state counts, identical observable behaviour). |
| `refines_a_b` / `refines_b_a` | `2` | Proven one-directional deadlock-preserving simulation over shared state fields. |
| `differs` | `3` | Provably different, accompanied by a verified trace, shared-property, or HML modal-formula witness. |
| `unknown` | `15` | Exploration hit a cap (`--max-states` / `--depth`), `--structural` was requested, or no witness could be constructed. |
| `error` | `150` | Parse, typecheck, TLA+ migration, or runtime evaluation error. |

CLI usage errors exit with code `2`.

### Note on `identical` and value renaming

`identical` proves a bijection between the two explored transition systems **up to renaming of
both fields and values**. As a consequence, changing a constant or guard can still report
`identical` when the reachable state graphs remain isomorphic — for example, `0 → 1 → 2 → 0`
versus `0 → 1 → 3 → 0` (via `2 ↦ 3`). Those edits still appear in the `structural` diff
(`guard_changed`, `consts.changed`).

The isomorphism bijection strictly forbids:

- mapping an initial state to a non-initial state (or vice versa),
- merging or splitting distinct states,
- reversing or dropping directed edges or self-loops (each side's transition relation
  `R ⊆ S × S` is a set of directed pairs matching TLA+ semantics; parallel arms producing the
  exact same `(u, v)` edge deduplicate to one edge),
- disagreeing on any shared named property (a shared property passing on one side and failing
  on the other always reports `differs`).

## MCP tool (`spock_diff`)

When running `spock mcp`, agents can call `spock_diff` with either:

- Pair mode: `{ "a": "old.spock", "b": "new.spock" }` (plus optional `a_cfg`, `b_cfg`,
  `model`, `max_states`, `depth`, `structural`), or
- Git mode: `{}` (plus optional `base`, `model`, `max_states`, `depth`, `structural`).

For the complete formal contract and JSON schema, see
[RFD0028](rfds/RFD0028-diff.md).
