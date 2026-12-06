#!/bin/sh
# Stand-in generic checker that keeps what FuzzTLA hands a checker (its working directory:
# module, JSON IR, .cfg), for developing the translator. Exits 0, a pass.
# Arguments: {dir} {ir}; the IR is named so that FuzzTLA writes it.
out="${FUZZTLA_CAPTURE:-/tmp/fuzztla-capture}"
h=$(cat "$1"/FuzzInput.* | sha256sum | cut -c1-16)
mkdir -p "$out/$h"
cp "$1"/FuzzInput.* "$out/$h/"
echo "0 states generated, 0 distinct states found, 0 states left on queue."
exit 0
