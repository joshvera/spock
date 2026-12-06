#!/bin/bash
# b6.sh [--spock PATH] [--depth-first] [--write]: the Paxos "ballots to 6" rows of README.md.
#
# 1. Regenerates the seed-7 logs (paxos_logs.py 5 6 7, with `ids` and with `ids seen`) and fails
#    if they differ from the ones checked in under paxos_b6/. --write rewrites those instead.
# 2. Builds each rejecting log from the checked-in one with reject_log.py (the leader's last
#    phase2a logged twice).
# 3. Runs `spock trace` on the matching and the rejecting logs, breadth first (and depth first
#    with --depth-first), and fails if a verdict is not the expected one (0 matching, 14
#    rejecting). The `ids` runs take about 2 minutes each on a 4 vCPU box; depth first keeps
#    every (state, position) it visits, over 3 million on `ids`, so the runs raise --max-states.
# --spock names the binary (default target/release/spock; copy it to ~/.cache/spock first if
# another session may rebuild target/release).
set -euo pipefail
M=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$M/../../.." && pwd)
B=$ROOT/target/release/spock; write=0; modes=(breadth)
while [ $# -gt 0 ]; do
  case $1 in
    --spock) B=$2; shift 2 ;;
    --write) write=1; shift ;;
    --depth-first) modes=(breadth depth); shift ;;
    *) echo "b6.sh: unknown argument $1" >&2; exit 2 ;;
  esac
done
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
cp "$ROOT"/specs/{paxos,voting,consensus}.spock "$t"
cat "$M/paxos_models.spock" >> "$t/paxos.spock"

drift=0
for v in ids seen; do
  words=(ids); [ $v = seen ] && words+=(seen)
  python3 -I "$M/paxos_logs.py" 5 6 7 "$t/gen-$v" "${words[@]}" > /dev/null
  if [ $write = 1 ]; then
    rm -rf "$M/paxos_b6/$v"; mkdir -p "$M/paxos_b6"; cp -r "$t/gen-$v" "$M/paxos_b6/$v"
  elif ! diff -r "$t/gen-$v" "$M/paxos_b6/$v" > "$t/diff-$v"; then
    echo "b6.sh: paxos_logs.py 5 6 7 ${words[*]} no longer writes paxos_b6/$v:" >&2
    cat "$t/diff-$v" >&2; drift=1
  fi
done
[ $drift = 1 ] && { echo "b6.sh: logs drifted; rerun with --write if the change is intended" >&2; exit 1; }

now() { python3 -c 'import time; print(time.time())'; }
bad=0
for v in ids seen; do
  python3 -I "$M/reject_log.py" "$M/paxos_b6/$v" "$t/reject-$v"
  for kind in match reject; do
    dir=$M/paxos_b6/$v; want=0
    [ $kind = reject ] && { dir=$t/reject-$v; want=14; }
    logs=()
    for f in "$dir"/*.jsonl; do logs+=(--log "$(basename "$f" .jsonl)=$f"); done
    for mode in "${modes[@]}"; do
      extra=(); [ $mode = depth ] && extra=(--depth-first)
      t0=$(now)
      set +e
      out=$("$B" trace "$t/paxos.spock" --model five_acceptors_b6 "${logs[@]}" --at-least-once --max-states 4000000 "${extra[@]}" 2>&1)
      code=$?
      set -e
      secs=$(python3 -c "print(round($(now) - $t0, 2))")
      echo "$v $kind $mode: exit $code, ${secs}s: $(echo "$out" | grep -v '^ ' | tail -1)"
      [ $code = $want ] || { echo "b6.sh: expected exit $want" >&2; bad=1; }
    done
  done
done
exit $bad
