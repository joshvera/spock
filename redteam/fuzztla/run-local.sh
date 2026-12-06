#!/usr/bin/env bash
# run-local.sh [ENTRIES] [CORPUS]: a Spock-vs-TLC FuzzTLA campaign on this machine (Josh's
# Mac, or any box with JDK 25, Maven, Python 3 and Rust), for runs longer than Actions' 6 h.
#
# Clones FuzzTLA at the pinned revision into $FUZZTLA_DIR (default ~/github/model-checker-
# hardening, or reuses it), builds it and spock, and runs campaign.sh. The corpus defaults to
# ~/fuzztla-corpora/spock-<date>; `campaign.sh` prints the disagreements into CORPUS/differ.
# To grow a finished corpus: raise max_entries in CORPUS/config.toml and run
#   $FUZZTLA_DIR/bin/fuzztla run --corpus CORPUS --continue
set -euo pipefail
entries=${1:-5000}
corpus=${2:-$HOME/fuzztla-corpora/spock-$(date +%Y%m%d-%H%M)}
here=$(cd "$(dirname "$0")" && pwd)
spock_root=$(cd "$here/../.." && pwd)
rev=$(sed -n 's/^  FUZZTLA_REV: //p' "$spock_root/.github/workflows/fuzztla.yml")
mch=${FUZZTLA_DIR:-$HOME/github/model-checker-hardening}

if [ ! -d "$mch/.git" ]; then
  git clone https://github.com/joshvera/model-checker-hardening.git "$mch"
fi
git -C "$mch" fetch -q origin "$rev" 2>/dev/null || git -C "$mch" fetch -q origin
git -C "$mch" -c advice.detachedHead=false checkout -q "$rev"
(cd "$mch" && mvn -B -q -DskipTests package)

(cd "$spock_root" && cargo build --profile gate -p spock-cli)
mkdir -p "$spock_root/target/release"
cp "$spock_root/target/gate/spock" "$spock_root/target/release/spock"

mkdir -p "$(dirname "$corpus")"
"$here/campaign.sh" "$mch" "$corpus" campaign "$entries" > "$corpus.log" 2>&1 || true
sed -n '/^Random seed/,/^Cex:/p' "$corpus.log"
echo "Corpus: $corpus (log $corpus.log); disagreements in $corpus/differ"
