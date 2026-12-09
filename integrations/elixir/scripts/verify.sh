#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
: "${SPOCK_BIN:?set SPOCK_BIN to the frozen spock executable}"

logs=$(mktemp -d "${TMPDIR:-/tmp}/spock-elixir-loop.XXXXXX")
trap 'rm -rf "$logs"' EXIT HUP INT TERM

# Check the whole suite, including semantic-error classification and attempt isolation.
E2E_DROP_CREDIT=0 mix test

for attempt in healthy broken repaired; do
  drop=0
  [ "$attempt" != broken ] || drop=1
  status=0
  E2E_DROP_CREDIT="$drop" mix test test/cancellation_test.exs --seed 0 > "$logs/$attempt" 2>&1 || status=$?

  if [ "$attempt" = broken ]; then
    if [ "$status" -ne 2 ] ||
       ! grep -Fq 'spock trace: diverges at line 3 (matched 2/3, exit 14)' "$logs/$attempt" ||
       ! grep -Eq '(1 test, 1 failure|Failed: 1 test)' "$logs/$attempt"; then
      cat "$logs/$attempt"
      echo "expected a real ExUnit conformance failure, got exit $status" >&2
      exit 1
    fi
  elif [ "$status" -ne 0 ]; then
    cat "$logs/$attempt"
    exit 1
  fi

  printf '%s: ExUnit exit %s\n' "$attempt" "$status"
done
