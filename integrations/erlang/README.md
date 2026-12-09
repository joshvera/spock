# Erlang / EUnit: check an observed run

A dependency-free OTP 27+ recipe (stdlib `json` and EUnit), tested with OTP
29.0.1 and Spock 0.13.0. No Rebar, Hex package, or second checker.

From the repository root:

```sh
export SPOCK_BIN=/absolute/path/to/spock
./integrations/erlang/test.sh
# Intentionally red: the implementation drops the cancellation credit.
LEDGER_CANCEL=drop_credit ./integrations/erlang/test.sh
# Repair: a fresh implementation and fresh observations.
LEDGER_CANCEL=return_unit ./integrations/erlang/test.sh
```

Set `ERL` and `ERLC` if they are not on PATH; set `TMPDIR` to choose where
temporary build/trace files go. The script removes its private directory.
The expected runner exits are **0, 1, 0**, respectively. The negative test
inside the normal suite additionally requires **14/diverges at line 3**;
a missing executable, invalid report, or checker error cannot satisfy it.

`warehouse.erl` implements reserve/cancel independently of Spock. Each attempt
creates a new ledger and immutable list of observations. Both state fields
come from `warehouse:snapshot/1` after the actual operation, not from the
model's expected transition. The spec is copied unchanged from
`examples/stock_ledger.spock`; application conformance uses `conserved`.

The local helper runs:

```sh
spock trace /absolute/path/to/stock_ledger.spock - --model conserved --json
```

On the frozen binary, adding `--no-cache` exits **2** without a JSON report.
It is a suite flag, not a trace flag; trace does not use the suite cache.
Exit 2 is an invocation failure, never model evidence.

Erlang ports cannot half-close stdin while keeping stdout/exit status.
The helper writes per-call NDJSON to a private file, then uses a fixed
`/bin/sh` script to redirect that file into the CLI's stdin and `exec` it.
Paths and model names are positional arguments, not interpolated shell
source. Stdout is collected separately from stderr, with a 256 KiB output
limit and a three-second receive deadline. This is a small POSIX-only local
test recipe, not a general subprocess service or the proposed RFD0013 core.

Tests check version/model/counters and status/outcome agreement:
0/matches, 12/invariant, 13/step_property, 14/diverges, 16/coverage,
150/error. A separate test checks that `lost_unit`'s `expect` does not
convert its observed invariant failure into a successful trace.

A finite match says only that this observed run conforms. It is not an
all-runs guarantee, an induction proof, or a liveness proof.
