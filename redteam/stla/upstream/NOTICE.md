# sTLA+ test fixtures

The [sTLA+ repository at `a610e1d4e7740d89213ead9ecfcbe8edff2cb1c6`](https://github.com/vjeux/stlaplus/tree/a610e1d4e7740d89213ead9ecfcbe8edff2cb1c6/tests) supplies these inputs under its [MIT license](LICENSE). The archive contains unmodified upstream files. The pinned tree has no separate notice for these paths.

- `tests/spec/` contributes 786 configurations and 790 TLA+ modules.
- `tests/compare/lines/` contributes three configurations, seven modules and the 428 tool invocations in `lines.txt`. The invocations are test data and are never executed by this runner.
- `tests/lang/deep/` contributes one configuration and one module.
- The six text files under `tests/compare/cases/` define 1,889 inline fixtures, including negative tests.

The archive omits upstream executables, Java and C test drivers, and external corpora. A fixture count measures coverage of the input inventory. See [the runner guide](../README.md) for how to interpret exclusions and verdicts.

## Reproduce the archive

Set `UPSTREAM` to a local clone of `https://github.com/vjeux/stlaplus` containing the pinned commit. Run from `redteam/stla/upstream` with Git and XZ Utils.

```bash
set -eo pipefail
REV=a610e1d4e7740d89213ead9ecfcbe8edff2cb1c6
git -C "$UPSTREAM" -c tar.umask=0022 archive --format=tar "$REV" -- \
  'tests/*.tla' 'tests/*.cfg' 'tests/compare/cases/*.txt' 'tests/compare/lines/lines.txt' | \
  xz -6 --threads=1 > fixtures.tar.xz
git -C "$UPSTREAM" show "$REV:LICENSE" | sed '${/^$/d;}' > LICENSE
sha256sum fixtures.tar.xz
```

The expected SHA-256 is `5faf7bc59a5240a9490dbebee7984a3ea0d0d4a6519bdd7d2c0f561ad18293c4`. For a new revision, review the selected paths and licenses, refresh this notice, update the revision and digest in [the loader](__init__.py), then rerun the inventory tests.
