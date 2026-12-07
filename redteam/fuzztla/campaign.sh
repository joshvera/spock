#!/usr/bin/env bash
# campaign.sh MCH CORPUS MODE ENTRIES: init a FuzzTLA corpus with Spock (or the capture
# stand-in) as the generic checker against TLC, run it, and print the disagreements.
# MAX_CPUS caps the cores the run uses (default: all of them).
set -euo pipefail
mch=$1 corpus=$2 mode=$3 entries=$4
here=$(cd "$(dirname "$0")" && pwd)
if [ "$mode" = capture ]; then toml=$here/capture.toml; export FUZZTLA_CAPTURE=$PWD/capture
else toml=$here/spock.toml; fi
"$mch/bin/fuzztla" init --how=pbt --corpus "$corpus" --generic "$toml"
python3 "$here/configure.py" "$corpus/config.toml" "$entries" "${MAX_CPUS:-}"
"$mch/bin/fuzztla" run --corpus "$corpus" ${MAX_CPUS:+--max-cpus="$MAX_CPUS"} 2>&1 | tail -80 | tee "$corpus/summary.txt"
# The modules behind each disagreement, and in capture mode TLC's verdict of every entry.
dirs="03aggregator-fail 02gen-crash"
[ "$mode" = capture ] && dirs="02tlc-pass 02tlc-counterexample 02tlc-fail 02tlc-crash"
for d in $dirs; do
  mkdir -p "$corpus/differ/$d"
  for f in "$corpus/$d"/*.cbor; do
    [ -e "$f" ] || continue
    h=$(basename "$f" .cbor)
    "$mch/bin/fuzztla" print --corpus "$corpus" "$f" > "$corpus/differ/$d/$h.tla" || true
    [ "$mode" = capture ] && continue
    "$mch/bin/fuzztla" print --corpus "$corpus" --apalache-ir "$f" > "$corpus/differ/$d/$h.json" 2>/dev/null || true
    "$mch/bin/fuzztla" print --corpus "$corpus" --envelope "$f" > "$corpus/differ/$d/$h.envelope" 2>&1 || true
  done
done
# Classify the disagreements against FuzzTLA's known findings (NEW = unexplained).
if [ "$mode" != capture ]; then
  python3 -m pip install -q -r "$mch/script/requirements.txt" >/dev/null 2>&1 || true
  python3 "$mch/script/triager.py" "$corpus" || true
  cp "$corpus"/*triage.csv "$corpus/differ/" 2>/dev/null || true
fi
# Artifacts don't reach every reader, so on CI the log carries them too, as a base64 tarball.
if [ -z "${CI:-}" ]; then
  :
elif [ "$mode" = capture ]; then
  echo "BEGIN-TARBALL"; tar czf - -C "$corpus" differ -C "$PWD" capture | base64 -w 0; echo; echo "END-TARBALL"
else
  echo "BEGIN-TARBALL"; tar czf - -C "$corpus" differ summary.txt | base64 -w 0; echo; echo "END-TARBALL"
fi
