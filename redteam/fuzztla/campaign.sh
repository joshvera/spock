#!/usr/bin/env bash
# campaign.sh MCH CORPUS MODE ENTRIES: init a FuzzTLA corpus with Spock (or the capture
# stand-in) as the generic checker against TLC, run it, and print the disagreements.
set -euo pipefail
mch=$1 corpus=$2 mode=$3 entries=$4
here=$(cd "$(dirname "$0")" && pwd)
if [ "$mode" = capture ]; then toml=$here/capture.toml; export FUZZTLA_CAPTURE=$PWD/capture
else toml=$here/spock.toml; fi
"$mch/bin/fuzztla" init --how=pbt --corpus "$corpus" --generic "$toml"
python3 "$here/configure.py" "$corpus/config.toml" "$entries"
"$mch/bin/fuzztla" run --corpus "$corpus" 2>&1 | tail -80 | tee "$corpus/summary.txt"
mkdir -p "$corpus/differ"
for f in "$corpus"/03aggregator-fail/*.cbor; do
  [ -e "$f" ] || continue
  "$mch/bin/fuzztla" print --corpus "$corpus" "$f" > "$corpus/differ/$(basename "$f" .cbor).tla" || true
done
