#!/bin/bash
# run.sh SPEC MODEL DIR: checks every DIR/*.jsonl as one log, breadth first and depth first, timed
# with `spock trace` and then measured with the multilog_stats bench (crates/spock_engine/bench).
# SPOCK names the binary (copy it to ~/.cache/spock first if another session may rebuild
# target/release); STATS names the bench, built with
# `cargo build --release -p spock_engine --example multilog_stats`.
B=${SPOCK:-target/release/spock}
S=${STATS:-target/release/examples/multilog_stats}
spec=$1; model=$2; dir=$3; shift 3
args=(); logs=()
for f in "$dir"/*.jsonl; do
  n=$(basename "$f" .jsonl); args+=(--log "$n=$f"); logs+=("$n=$f")
done
now() { python3 -c 'import time; print(time.time())'; }
for mode in breadth depth; do
  extra=(); [ $mode = depth ] && extra=(--depth-first)
  t0=$(now)
  out=$("$B" trace "$spec" --model "$model" "${args[@]}" "${extra[@]}" "$@" 2>&1 | tail -1)
  echo "$mode $(python3 -c "print(round($(now) - $t0, 3))")s: $out"
  "$S" "$spec" "$model" "${extra[@]}" "${logs[@]}"
done
