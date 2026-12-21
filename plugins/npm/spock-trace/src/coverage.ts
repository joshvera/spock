import type {
  CoverageRequirement,
  CoverageResult,
  CoverageSnapshot,
  CoverageTracker,
  TraceReport,
} from "./types.js";

function actionMatches(observed: ReadonlySet<string>, wanted: string): boolean {
  if (observed.has(wanted)) return true;
  const suffix = `::${wanted}`;
  for (const name of observed) {
    if (name.endsWith(suffix)) return true;
  }
  return false;
}

function fieldObserved(
  observed: ReadonlySet<string>,
  specFields: ReadonlySet<string>,
  wanted: string,
): boolean {
  if (observed.has(wanted)) return true;
  const prefix = `${wanted}.`;
  let found = false;
  for (const field of specFields) {
    if (field.startsWith(prefix)) {
      found = true;
      if (!observed.has(field)) return false;
    }
  }
  return found;
}

/** Create a suite-level coverage tracker that accumulates coverage across conforming traces. */
export function createCoverageTracker(): CoverageTracker {
  let traces = 0;
  let lines = 0;
  let stutters = 0;
  const actions = new Set<string>();
  const leafActions = new Set<string>();
  const fields = new Set<string>();
  const specFields = new Set<string>();

  return {
    record(report: TraceReport): void {
      traces += 1;
      lines += report.states;
      const cov = report.coverage;
      if (!cov) return;
      stutters += cov.stutters;
      for (const a of cov.actions) actions.add(a);
      for (const a of cov.leaf_actions) leafActions.add(a);
      for (const f of cov.observed_fields) fields.add(f);
      for (const f of cov.spec_fields) specFields.add(f);
    },

    snapshot(): CoverageSnapshot {
      return {
        traces,
        lines,
        stutters,
        actions: [...actions].sort(),
        leafActions: [...leafActions].sort(),
        fields: [...fields].sort(),
        specFields: [...specFields].sort(),
      };
    },

    check(req: CoverageRequirement): CoverageResult {
      const missingActions: string[] = [];
      if (req.requireAllActions) {
        for (const a of leafActions) {
          if (!actions.has(a)) missingActions.push(a);
        }
      }
      if (req.requireActions) {
        for (const wanted of req.requireActions) {
          if (!actionMatches(actions, wanted) && !missingActions.includes(wanted)) {
            missingActions.push(wanted);
          }
        }
      }

      const missingFields: string[] = [];
      if (req.requireAllFields) {
        for (const f of specFields) {
          if (!fields.has(f)) missingFields.push(f);
        }
      }
      if (req.requireFields) {
        for (const wanted of req.requireFields) {
          if (!fieldObserved(fields, specFields, wanted) && !missingFields.includes(wanted)) {
            missingFields.push(wanted);
          }
        }
      }

      const problems: string[] = [];
      if (traces === 0 && (req.requireAllActions || req.requireAllFields)) {
        problems.push("no conforming traces recorded (cannot verify requireAllActions/requireAllFields)");
      }
      if (missingActions.length > 0) {
        problems.push(`missing actions: ${missingActions.sort().join(", ")}`);
      }
      if (missingFields.length > 0) {
        problems.push(`missing fields: ${missingFields.sort().join(", ")}`);
      }
      if (req.maxStutters !== undefined && req.maxStutters !== null && stutters > req.maxStutters) {
        problems.push(`stutters ${stutters} exceeded maxStutters ${req.maxStutters}`);
      }

      return {
        ok: problems.length === 0,
        missingActions: missingActions.sort(),
        missingFields: missingFields.sort(),
        stutters,
        message:
          problems.length === 0
            ? `spock coverage ok (${actions.size}/${leafActions.size} actions, ${fields.size}/${specFields.size} fields, ${stutters} stutters)`
            : `spock coverage failed: ${problems.join("; ")}`,
      };
    },

    assertCoverage(req: CoverageRequirement): void {
      const res = this.check(req);
      if (!res.ok) {
        throw new Error(res.message);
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
