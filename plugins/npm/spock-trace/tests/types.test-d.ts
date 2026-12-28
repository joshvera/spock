// Type-level tests, checked by `npm run typecheck`: what a v1 report from each CLI may hold.
import type { TraceOutcome } from "../src/types.js";

type Diverges = Extract<TraceOutcome, { kind: "diverges" }>;

// Spock 0.20.0 and older send no count of the states before the line.
export const older: Diverges = { kind: "diverges", line: 2, misses: [] };
export const newer: Diverges = { kind: "diverges", line: 2, misses: [], states: 4 };

export function count(outcome: Diverges): string | undefined {
  // @ts-expect-error: an older CLI leaves it out, so it may be undefined.
  outcome.states.toFixed();
  return outcome.states?.toFixed();
}
