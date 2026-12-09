# Ruby / minitest

Check an implementation's observed run with the existing `spock trace` CLI. Requires Ruby 2.6 and its standard-library minitest, JSON and Open3; no gems or package publishing.

From the repository root, with `spock` on PATH or `SPOCK_BIN` set to an executable path:

```sh
/usr/bin/ruby integrations/ruby/test/warehouse_trace_test.rb
/usr/bin/ruby integrations/ruby/verify.rb
```

`verify.rb` requires normal minitest exits **0 → 1 → 0**: healthy, dropped-credit cancel, repaired. The middle run uses the same positive conformance assertion and must fail specifically with CLI divergence at line 3 (2/3 observations matched, exit 14), not an infrastructure error or skip. To inspect that red test directly:

```sh
DROP_CREDIT=1 /usr/bin/ruby integrations/ruby/test/warehouse_trace_test.rb \
  --name test_reserve_cancel_conforms
```

`Warehouse` maintains real free/held counters. Each attempt creates a warehouse and recorder, reads `snapshot` after each operation, and serializes observations immediately. No expected post-state is computed from the model. Tests also interleave independent recorders, reject reuse after checking, preserve snapshots before mutation, and show that `lost_unit`'s `expect` does not turn a trace violation into a pass. Repair means restoring the credit and starting a fresh attempt, not repairing old observations.

The spec is an unchanged copy of `examples/stock_ledger.spock`. Normal conformance checks always select `conserved`:

```sh
spock trace integrations/ruby/stock_ledger.spock - --model conserved --json
```

The first NDJSON record is `{"state":{...}}`; later records have `action`, `args: []`, and the observed `state`. The helper directly spawns the executable without a shell, drains stdout/stderr, and requires version-1 JSON with the matching model and exit/outcome pair. Missing binaries, invalid reports, signals and timeouts fail tests. Only `0/matches` passes conformance; exits 12, 13, 14, 16 and 150 remain failures.

**Frozen CLI finding:** the supplied main binary reports 0.13.0 but `trace` rejects `--no-cache` with usage exit 2 and no JSON. Putting it before `trace` is misparsed too. The working command above omits it; trace does not use the suite cache. A bare initial state object is rejected (150); it needs the `state` envelope. Never count exit 2 or 150 as evidence of a model mismatch.

A finite match explains this observed run. It is not an all-runs or liveness proof. This is a small synchronous fixture, not RFD0013's proposed runner-neutral core.
