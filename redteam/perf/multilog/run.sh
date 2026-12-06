#!/bin/bash
# run.sh SPEC MODEL DIR [extra args]: checks every DIR/*.jsonl as one log, breadth first and depth
# first, timed without --stats and then measured with it. SPOCK names the binary (copy it to
# ~/.cache/spock first if another session may rebuild target/release).
B=${SPOCK:-target/release/spock}
spec=$1; model=$2; dir=$3; shift 3
args=()
for f in "$dir"/*.jsonl; do args+=(--log "$(basename "$f" .jsonl)=$f"); done
now() { python3 -c 'import time; print(time.time())'; }
for mode in breadth depth; do
  extra=(); [ $mode = depth ] && extra=(--depth-first)
  t0=$(now)
  out=$("$B" trace "$spec" --model "$model" "${args[@]}" "${extra[@]}" "$@" 2>&1 | tail -1)
  echo "$mode $(python3 -c "print(round($(now) - $t0, 3))")s: $out"
  "$B" trace "$spec" --model "$model" "${args[@]}" "${extra[@]}" --stats "$@" 2>&1 | tail -1
done
