# Go DST Write-Ahead Log Example

End-to-end Deterministic Simulation Testing (DST) example compiling a real Go
CRC32-framed Write-Ahead Log to WASI (`GOOS=wasip1 GOARCH=wasm`) and checking it
under `spock-dst-wasm` via `spocktest/dst`.

Exercises:
- VFS power-loss crashes (`ctl.VFSPowerLoss`)
- VFS torn writes (`ctl.VFSInjectTornWrite`)
- VFS disk quota exhaustion / `ENOSPC` (`ctl.VFSSetMaxBytes` + `ctl.VFSStats`)
- Silent on-disk bit-rot + mid-run snapshots (`ctl.VFSCorruptFile`, `ctl.SnapshotSave`, `ctl.SnapshotRestore`)
- NTP backward wall-clock jumps vs monotonic time (`ctl.TimeAdvanceMs`, `ctl.TimeJumpWallMs`)
- Programmable spy fault injection (`dst.Spy[dstwal.Record, error]`)

## Build & Run

```sh
# 1. Native unit tests
go test -race -v ./...

# 2. Build the WASI guest binary
mkdir -p build
GOOS=wasip1 GOARCH=wasm go build -o build/dst_wal.wasm ./cmd/dst_wal

# 3. Run all multi-seed DST tests (passing strict coverage + 2 bug-catching tests)
spock test

# 4. Deterministic single-seed replay
spock test --filter go_dst_wal_bug_no_fsync --seed 0
```
