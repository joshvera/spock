# Checking real runs from your test runner

Each directory is a small, unpublished example in one language. A real warehouse reserves and cancels a unit. The test reads the warehouse's state after every call and pipes those observations to `spock trace`:

```sh
spock trace stock_ledger.spock - --model conserved --json
```

Every example shows the same loop. The healthy run matches. A cancel that drops the returned credit fails the same positive test (exit 14, divergence at line 3). The repaired code passes again. A model's `expect` never turns a bad observation into a pass.

| Runner | Directory |
|---|---|
| Go `go test` | [`go/`](go/) |
| pytest | [`pytest/`](pytest/) |
| Jest | [`jest/`](jest/) |
| Ruby minitest | [`ruby/`](ruby/) |
| Elixir ExUnit | [`elixir/`](elixir/) |
| Erlang EUnit | [`erlang/`](erlang/) |
| Gleam gleeunit | [`gleam/`](gleam/) |
| Kotlin JUnit | [`kotlin/`](kotlin/) |
| C# xUnit | [`csharp/`](csharp/) |
| Swift XCTest | [`swift/`](swift/) |

Use the Spock 0.14.0 CLI with these ten demos from `v0.14.0`. Set `SPOCK_BIN` to that binary; each README has the exact command. `spock trace` has no `--no-cache` flag, and exit 2 is a usage error, not a verdict. A match covers one finite observed run. It is not proof about every run, and not a liveness proof.

For Vitest, Node, and Bun, use the published [`vitest-spock`](../npm/vitest-spock/) package instead.
