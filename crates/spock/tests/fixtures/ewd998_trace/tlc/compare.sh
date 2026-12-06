#!/bin/bash
# For each mutant: TLC's verdict (EWD998ChanTraceOrdered, the log taken in file order) and spock's.
cd /tmp/ewd
SPEC=/home/claude/spock/crates/spock/tests/fixtures/ewd998_trace/ewd998_chan_trace.spock
for f in mutants/*.ndjson; do
  k=$(basename $f .ndjson)
  JSON=$f java -XX:+UseParallelGC -cp /tmp/tlc/tla2tools.jar:/tmp/tlc/CommunityModules-deps.jar tlc2.TLC -workers 1 -metadir /tmp/ewd/states/$k -config EWD998ChanTraceOrdered.cfg EWD998ChanTraceOrdered.tla > mutants/$k.tlc 2>&1
  if grep -q "No error has been found" mutants/$k.tlc; then tlc=accept; else tlc=reject; fi
  tlcline=$(grep -o 'breakpoint hit count [0-9]*' mutants/$k.tlc | grep -o '[0-9]*$')
  python3 -I /tmp/ewdtool/convert.py $f > mutants/$k.jsonl
  /home/claude/spock/target/release/spock trace $SPEC mutants/$k.jsonl --model trace > mutants/$k.spock 2>&1; c=$?
  if [ $c = 0 ]; then sp=accept; else sp=reject; fi
  spline=$(grep -o 'matches line [0-9]*' mutants/$k.spock | head -1 | grep -o '[0-9]*$')
  echo "$k $(cat mutants/$k.what | tr ' ' _) tlc=$tlc($tlcline) spock=$sp($spline,exit$c)"
done
