import type {
  CoverageRequirement,
  CoverageResult,
  CoverageSnapshot,
  CoverageTracker,
  TraceLine,
  TraceReport,
} from "./types.js";

function topLevelField(key: string): string {
  const bracket = key.indexOf("[");
  const dot = key.indexOf(".");
  let cut = key.length;
  if (bracket >= 0 && bracket < cut) cut = bracket;
  if (dot >= 0 && dot < cut) cut = dot;
  return key.slice(0, cut);
}

function fieldIsObserved(
  observed: ReadonlySet<string>,
  specFields: readonly string[],
  wanted: string,
): boolean {
  if (observed.has(wanted)) return true;
  const prefix = `${wanted}.`;
  const matching = specFields.filter((f) => f.startsWith(prefix));
  return matching.length > 0 && matching.every((leaf) => observed.has(leaf));
}

function actionMatches(observed: ReadonlySet<string>, wanted: string): boolean {
  if (observed.has(wanted)) return true;
  const suffix = `::${wanted}`;
  for (const name of observed) {
    if (name.endsWith(suffix)) return true;
  }
  return false;
}

/** Extract exercised action names, observed top-level fields, and stutter count from one run. */
export function extractTraceCoverage(
  report: TraceReport,
  observedLines: readonly TraceLine[],
): CoverageSnapshot {
  const actions = new Set<string>();
  let stutters = 0;
  for (let i = 0; i < report.behavior.length; i += 1) {
    const step = report.behavior[i];
    if (step === undefined) continue;
    if (step.action !== null) {
      actions.add(step.action);
    } else if (i > 0 && step.line !== null) {
      stutters += 1;
    }
  }
  const fields = new Set<string>();
  for (const line of observedLines) {
    if (line.state === undefined) continue;
    for (const key of Object.keys(line.state)) {
      const top = topLevelField(key);
      if (top.length > 0) fields.add(top);
    }
  }
  return {
    traces: 1,
    lines: observedLines.length,
    stutters: report.coverage?.stutters ?? stutters,
    actions: report.coverage ? [...report.coverage.actions].sort() : [...actions].sort(),
    leafActions: report.coverage ? [...report.coverage.leaf_actions].sort() : [],
    fields: report.coverage ? [...report.coverage.observed_fields].sort() : [...fields].sort(),
    specFields: report.coverage ? [...report.coverage.spec_fields].sort() : [],
  };
}

/** Evaluate `req` against an observed coverage snapshot. */
export function evaluateCoverage(
  snapshot: CoverageSnapshot,
  req: CoverageRequirement,
): CoverageResult {
  const actionSet = new Set(snapshot.actions);
  const fieldSet = new Set(snapshot.fields);

  const missingActions: string[] = [];
  if (req.requireAllActions) {
    for (const leaf of snapshot.leafActions) {
      if (!actionMatches(actionSet, leaf) && !missingActions.includes(leaf)) {
        missingActions.push(leaf);
      }
    }
  }
  if (req.requireActions !== undefined) {
    for (const wanted of req.requireActions) {
      if (!actionMatches(actionSet, wanted) && !missingActions.includes(wanted)) {
        missingActions.push(wanted);
      }
    }
  }

  const missingFields: string[] = [];
  if (req.requireAllFields) {
    for (const field of snapshot.specFields) {
      if (!fieldSet.has(field) && !missingFields.includes(field)) {
        missingFields.push(field);
      }
    }
  }
  if (req.requireFields !== undefined) {
    for (const wanted of req.requireFields) {
      if (!fieldIsObserved(fieldSet, snapshot.specFields, wanted) && !missingFields.includes(wanted)) {
        missingFields.push(wanted);
      }
    }
  }

  const emptyTrackerViolation =
    snapshot.traces === 0 && (req.requireAllActions === true || req.requireAllFields === true);
  const tooManyStutters = req.maxStutters !== undefined && snapshot.stutters > req.maxStutters;
  const ok =
    !emptyTrackerViolation &&
    missingActions.length === 0 &&
    missingFields.length === 0 &&
    !tooManyStutters;

  const parts: string[] = [];
  if (emptyTrackerViolation) {
    parts.push("no conforming traces recorded (cannot verify requireAllActions/requireAllFields)");
  }
  if (missingActions.length > 0) {
    parts.push(`missing required actions: ${missingActions.join(", ")}`);
  }
  if (missingFields.length > 0) {
    parts.push(`never observed required state fields: ${missingFields.join(", ")}`);
  }
  if (tooManyStutters && req.maxStutters !== undefined) {
    parts.push(`stutters ${snapshot.stutters} exceeded maxStutters(${req.maxStutters})`);
  }

  return {
    ok,
    missingActions,
    missingFields,
    stutters: snapshot.stutters,
    message: parts.join("\n"),
  };
}

/**
 * Create a mutable suite-level coverage tracker that accumulates exercised actions,
 * observed state fields, and stutter counts across multiple `toConformTo` assertions.
 */
export function createCoverageTracker(): CoverageTracker {
  let traces = 0;
  let lines = 0;
  let stutters = 0;
  const actions = new Set<string>();
  const leafActions = new Set<string>();
  const fields = new Set<string>();
  const specFields = new Set<string>();

  const snapshot = (): CoverageSnapshot => ({
    traces,
    lines,
    stutters,
    actions: [...actions].sort(),
    leafActions: [...leafActions].sort(),
    fields: [...fields].sort(),
    specFields: [...specFields].sort(),
  });

  return {
    record(report: TraceReport, observedLines: readonly TraceLine[]): void {
      if (report.outcome.kind !== "matches") return;
      const delta = extractTraceCoverage(report, observedLines);
      traces += delta.traces;
      lines += delta.lines;
      stutters += delta.stutters;
      for (const a of delta.actions) actions.add(a);
      for (const a of delta.leafActions) leafActions.add(a);
      for (const f of delta.fields) fields.add(f);
      for (const f of delta.specFields) specFields.add(f);
    },
    snapshot,
    check(req: CoverageRequirement): CoverageResult {
      return evaluateCoverage(snapshot(), req);
    },
    assertCoverage(req: CoverageRequirement): void {
      const res = evaluateCoverage(snapshot(), req);
      if (!res.ok) {
        throw new Error(`spock trace coverage failed:\n${res.message}`);
      }
    },
    reset(): void {
      traces = 0;
      lines = 0;
      stutters = 0;
      actions.clear();
      leafActions.clear();
      fields.clear();
      specFields.clear();
    },
  };
}
