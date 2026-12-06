#!/usr/bin/env bash
# Installs ci/nightly.sh as a launchd job on the Mac: every night at $NIGHTLY_AT
# (default 01:30 local; a night the Mac sleeps through runs when it wakes).
#
#     ci/install-nightly.sh            # install or update
#     ci/install-nightly.sh --remove   # uninstall
#
# Each run fetches `test-generation` into $NIGHTLY_HOME/spock (default ~/github/nightly)
# and runs that commit's ci/nightly.sh, so changes to the script take effect after merging.
# PATH comes from this shell, so run it where `cargo`, `python3` and `java` resolve.
set -euo pipefail
label=com.joshvera.spock-nightly
plist="$HOME/Library/LaunchAgents/$label.plist"
home="${NIGHTLY_HOME:-$HOME/github/nightly}"
at="${NIGHTLY_AT:-01:30}"

if [ "${1:-}" = --remove ]; then
  launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
  rm -f "$plist"
  echo "removed $label"
  exit 0
fi

mkdir -p "$home/logs" "$(dirname "$plist")"
[ -d "$home/spock/.git" ] || git clone --quiet https://github.com/joshvera/spock "$home/spock"
toolchain="${RUSTUP_TOOLCHAIN:-}"

# The job copies the trunk's script out of the clone before running it, since the
# script's first step checks the clone out again.
boot="cd '$home/spock' && git fetch -q origin test-generation && git checkout -q --detach FETCH_HEAD && cp ci/nightly.sh '$home/nightly.sh' && cp ci/known-failures.txt ci/test-known.sh '$home/' && exec /bin/bash '$home/nightly.sh'"

cat > "$plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$label</string>
  <key>ProgramArguments</key>
  <array><string>/bin/bash</string><string>-lc</string><string>$boot</string></array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>$PATH</string>
    <key>NIGHTLY_HOME</key><string>$home</string>
$( [ -n "$toolchain" ] && printf '    <key>RUSTUP_TOOLCHAIN</key><string>%s</string>\n' "$toolchain" )
  </dict>
  <key>StartCalendarInterval</key>
  <dict><key>Hour</key><integer>$((10#${at%:*}))</integer><key>Minute</key><integer>$((10#${at#*:}))</integer></dict>
  <key>StandardOutPath</key><string>$home/logs/launchd.log</string>
  <key>StandardErrorPath</key><string>$home/logs/launchd.log</string>
  <key>LowPriorityIO</key><true/>
  <key>Nice</key><integer>5</integer>
</dict>
</plist>
PLIST

launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
launchctl bootstrap "gui/$(id -u)" "$plist"
echo "installed $label at $at; logs in $home/logs (latest -> last night)"
echo "run it now: launchctl kickstart gui/$(id -u)/$label"
