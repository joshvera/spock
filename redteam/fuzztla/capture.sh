#!/bin/sh
# Stand-in generic checker that keeps what FuzzTLA hands a checker (its JSON IR and .cfg),
# for developing the translator. Exits 0, a pass.
out="${FUZZTLA_CAPTURE:-/tmp/fuzztla-capture}"
mkdir -p "$out"
h=$(cat "$1" "$2" | sha256sum | cut -c1-16)
cp "$1" "$out/$h.json"; cp "$2" "$out/$h.cfg"
echo "0 states generated, 0 distinct states found, 0 states left on queue."
exit 0
