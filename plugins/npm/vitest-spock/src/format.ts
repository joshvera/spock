import type { TraceLine, TraceMiss, TraceReport, TraceStep } from "./types.js";

function fmtVal(value: unknown): string {
  return JSON.stringify(value);
}

function fmtStep(step: TraceStep | null): string {
  if (step === null) return "(initial)";
  const head =
    step.action === null
      ? "(stutter)"
      : step.args.length > 0
        ? `${step.action}(${step.args.map(fmtVal).join(", ")})`
        : step.action;
  return `${head} ${fmtVal(step.state)}`;
}

function fmtMiss(miss: TraceMiss, index: number): string {
  const prefix = `  candidate #${index + 1} from ${fmtStep(miss.from)}:`;
  switch (miss.why.kind) {
    case "not_enabled":
      return `${prefix}\n    action is not enabled in this state`;
    case "arguments": {
      const shown = miss.why.arguments.slice(0, 6).map((args) => `(${args.map(fmtVal).join(", ")})`);
      const more = miss.why.arguments.length > 6 ? `, … (+${miss.why.arguments.length - 6} more)` : "";
      return `${prefix}\n    action enabled only for arguments: ${shown.join(", ")}${more}`;
    }
    case "differs": {
      const header = `${prefix}\n    nearest spec transition: ${fmtStep(miss.why.step)}`;
      const diffs = miss.why.differences.map(
        (d) => `      ${d.path}: observed ${fmtVal(d.seen)} != spec ${fmtVal(d.spec)}`,
      );
      return [header, ...diffs].join("\n");
    }
  }
}

/** Render a concise, actionable failure message for Vitest from a `TraceReport`. */
export function formatConformanceFailure(
  report: TraceReport,
  observedLines: readonly TraceLine[],
  negated: boolean,
): string {
  const target = report.model ? `${report.spec} (model ${report.model})` : report.spec;

  if (negated) {
    return [
      `Expected trace NOT to conform to ${target}, but all ${report.matched}/${report.states} line(s) matched.`,
      `  matched behavior (${report.behavior.length} state(s)) in ${(report.seconds * 1000).toFixed(1)} ms`,
    ].join("\n");
  }

  const out = report.outcome;
  switch (out.kind) {
    case "matches":
      return `Trace conformed to ${target} (${report.matched}/${report.states} matched).`;

    case "coverage":
      return [
        `Trace conformed to ${target}, but failed coverage gate:`,
        ...out.errors.map((e) => `  - ${e}`),
      ].join("\n");

    case "skipped":
      return `Spock conformance check skipped for ${target}: ${out.reason}`;

    case "diverges": {
      const obs = observedLines[out.line - 1];
      const parts = [
        `Trace diverged from ${target} at line ${out.line} (matched ${report.matched}/${report.states} line(s)):`,
      ];
      if (obs !== undefined) {
        parts.push(`  observed line ${out.line}: ${JSON.stringify(obs)}`);
      }
      const shownMisses = out.misses.slice(0, 5);
      for (let i = 0; i < shownMisses.length; i++) {
        const miss = shownMisses[i];
        if (miss !== undefined) {
          parts.push(fmtMiss(miss, i));
        }
      }
      if (out.misses.length > 5) {
        parts.push(`  … (+${out.misses.length - 5} more reachable candidate state(s))`);
      }
      return parts.join("\n");
    }

    case "invariant": {
      const obs = observedLines[out.line - 1];
      const parts = [
        `Trace violated invariant ${out.name} in ${target} at line ${out.line} (matched ${report.matched}/${report.states} line(s)):`,
      ];
      if (obs !== undefined) {
        parts.push(`  observed line ${out.line}: ${JSON.stringify(obs)}`);
      }
      return parts.join("\n");
    }

    case "step_property": {
      const obs = observedLines[out.line - 1];
      const parts = [
        `Trace violated step property ${out.name} in ${target} at line ${out.line} (matched ${report.matched}/${report.states} line(s)):`,
      ];
      if (obs !== undefined) {
        parts.push(`  observed line ${out.line}: ${JSON.stringify(obs)}`);
      }
      return parts.join("\n");
    }

    case "error": {
      const loc = out.location ? ` (${out.location.file}:${out.location.line}:${out.location.column})` : "";
      const atLine = out.line !== null ? ` at trace line ${out.line}` : "";
      return `spock trace failed for ${target}${atLine}${loc}: ${out.message}`;
    }
  }
}
