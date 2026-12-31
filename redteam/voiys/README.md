# Migrating the voiys TLA+ corpus

The runner checks the [pinned corpus](https://github.com/voiys/tla-corpus/tree/bf93a8933c864b8631233b84d83744c3acf5b354) with the Spock CLI. Each input is a root TLA+ module and one TLC configuration. Different bindings, mutants and inductive checks of the same module are separate inputs.

See the [latest results](SECOND.md) for coverage, examples and remaining gaps. The [first comparison](RESULTS.md) records the original baseline.

## Reproduce the comparison

Use Linux with Python 3.11 or newer, bubblewrap and prlimit. Build the release CLI from the Spock root. Keep the corpus in a separate checkout. The pinned files stay upstream under their respective licenses.

    git clone --no-checkout https://github.com/voiys/tla-corpus.git ../tla-corpus
    git -C ../tla-corpus checkout --detach bf93a8933c864b8631233b84d83744c3acf5b354
    cargo gc build --release --locked -p spock-cli
    python3 -m unittest discover -s redteam/voiys
    python3 redteam/voiys/run.py --spock target/release/spock \
        --corpus ../tla-corpus --suite sanity_public --suite blind_negative \
        --output /tmp/voiys-small

Omit the suite arguments to run all 11,293 distinct pairs. Use a new output directory for every run. The suite names are `sanity_public`, `blind_core`, `blind_proofs`, `blind_scale` and `blind_negative`. Add `--pair` with a manifest ID to select one case. A combined run checks each pair once and retains all suite memberships. Two scale entries also appear in proofs and one appears in public sanity.

The runner checks a combined SHA-256 digest of the manifests, ledgers, TLA+ sources, configurations and the shared TLAPS module. It validates each ledger row against the selected files. It copies only TLA+ modules, TLAPS and the selected configuration into the isolated migration directory. The exact single-worker check gets only the emitted Spock program. No upstream scripts or checker plugins are run.

## Read the results

`results.jsonl` has one result per pair. The ID identifies the directory containing its migration log, generated program and checker log when available. `run.json` records the revision, CLI hash, input count and resource settings. A failed import can still write a partial program. Check the migration exit code before using that file.

| Status | Meaning |
| --- | --- |
| clean-counts | Nonempty complete search with matching generated and distinct counts and depth |
| failure-counts | Same failure class and named target where applicable, with a trace and matching counts |
| failure-target | Same named failure or deadlock, with a trace and different search counts |
| early-failure | Matching failure while additional obligations remain unchecked |
| target-review | Same class, but the exact name is unconfirmed, including TLC source locations and multiple reported properties |
| different-counts | Successful verdict on both sides with different counts or depth |
| negative-import or negative-check | A must-reject input stopped at import, evaluation or an assumption |
| import, diagnostics, incomplete, different-verdict or unexpected-accept | Requires investigation |

Exit status 1 identifies a run with at least one category outside the first three rows and the two negative rejection categories. See the individual rows for details. Capture times are excluded from grading. A timeout, malformed report or resource error cannot count as a successful rejection.

The positive ledger includes intentionally broken models. Matching the first failed check does not establish trace equality. A matching count does not establish graph isomorphism. A successful finite configuration from a proof bundle does not certify its TLAPS proof. The imported input is the supplied TLA+ module, including the TLA+ versions of other formalisms.

## Detect regressions

Keep the output directory from each run. Run the two builds against the same corpus and select the same pairs. For example, compare a baseline and a candidate with the following command.

    python3 redteam/voiys/regressions.py /tmp/voiys-before /tmp/voiys-after

The command lists losses by pair. An additional successful import cannot cancel a lost import, weaker evidence for an exact match, a lost match, an unexpected acceptance or a newly incomplete or different verdict. New diagnostics on an already imported pair also count as a loss. The comparison rejects partial runs, duplicate rows, different input selections and changed references.

Exit status 0 means this comparison found no regressions under those rules. Inspect both results for unresolved cases, warnings and changes within a category. Use the full runner's exit status for the stricter corpus check.
