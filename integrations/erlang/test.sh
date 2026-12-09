#!/bin/sh
# OTP 27+ supplies stdlib json; no Rebar/Hex dependencies.
set -eu
: "${SPOCK_BIN:?Set SPOCK_BIN to an absolute path to spock}"
case "$SPOCK_BIN" in /*) ;; *) echo "SPOCK_BIN must be absolute" >&2; exit 1;; esac
ERL=${ERL:-erl}
ERLC=${ERLC:-erlc}
cd "$(dirname "$0")"
work=$(mktemp -d "${TMPDIR:-/tmp}/spock-erlang-tests.XXXXXX")
trap 'rm -rf "$work"' EXIT HUP INT TERM
export TMPDIR="$work"
"$ERLC" -Werror -o "$work" warehouse.erl spock_trace.erl warehouse_tests.erl
"$ERL" +S 2:2 -noshell -pa "$work" -eval '
    case eunit:test(warehouse_tests, [verbose]) of
        ok -> halt(0);
        error -> halt(1)
    end.'
