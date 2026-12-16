import { Badge, Banner, Button } from "@cloudflare/kumo";
import { CheckCircleIcon, PlayIcon, SparkleIcon, WrenchIcon } from "@phosphor-icons/react";
import { useEffect, useState } from "react";
import { SpockEditor } from "./SpockEditor.tsx";
import {
  type WasmCheckReport,
  type WasmLintReport,
  type WasmValidateReport,
  useSpockWasm,
} from "./useSpockWasm.ts";

const PRESETS: ReadonlyArray<{ label: string; filename: string; source: string }> = [
  {
    label: "Counter",
    filename: "counter.spock",
    source: `spec Counter {
  var count: Int = 0

  action inc {
    when count < 5
    count' = count + 1
  }

  action reset {
    when count == 5
    count' = 0
  }

  invariant bounded {
    count >= 0 && count <= 5
  }
}

model Default for Counter {}
`,
  },
  {
    label: "Mutex",
    filename: "mutex.spock",
    source: `spec Mutex {
  var lock: Bool = false
  var owner: Int = 0

  action acquire_1 {
    when !lock
    lock' = true
    owner' = 1
  }

  action acquire_2 {
    when !lock
    lock' = true
    owner' = 2
  }

  action release {
    when lock
    lock' = false
    owner' = 0
  }

  invariant valid_owner {
    (!lock && owner == 0) || (lock && (owner == 1 || owner == 2))
  }
}

model Default for Mutex {}
`,
  },
];

export function PlaygroundView() {
  const wasm = useSpockWasm();
  const isReady = wasm.status === "ready";
  const [filename, setFilename] = useState(PRESETS[0].filename);
  const [source, setSource] = useState(PRESETS[0].source);
  const [model, setModel] = useState("");
  const [validation, setValidation] = useState<WasmValidateReport | null>(null);
  const [validating, setValidating] = useState(false);
  const [localCheck, setLocalCheck] = useState<{ report: WasmCheckReport; ms: number } | null>(null);
  const [lintReport, setLintReport] = useState<WasmLintReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    if (!isReady) return;
    let cancelled = false;
    setValidating(true);
    const t = window.setTimeout(() => {
      wasm
        .validate(source, { path: filename })
        .then((res) => {
          if (!cancelled) setValidation(res.result);
        })
        .catch(() => {
          if (!cancelled) setValidation(null);
        })
        .finally(() => {
          if (!cancelled) setValidating(false);
        });
    }, 180);
    return () => {
      cancelled = true;
      window.clearTimeout(t);
    };
  }, [isReady, wasm.validate, source, filename]);

  async function runCheck() {
    if (!isReady) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const res = await wasm.check(source, {
        path: filename,
        ...(model ? { model } : {}),
        maxDistinct: 50_000,
      });
      setLocalCheck({ report: res.result, ms: res.ms });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function runFormat() {
    if (!isReady) return;
    setError(null);
    try {
      const res = await wasm.format(source);
      if (typeof res.result === "string") {
        setSource(res.result);
        setNotice("Formatted.");
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function runLint() {
    if (!isReady) return;
    setError(null);
    try {
      const res = await wasm.lint(source, {
        path: filename,
        ...(model ? { model } : {}),
      });
      setLintReport(res.result);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  return (
    <div className="flex-1 flex flex-col min-h-0 overflow-hidden">
      <div className="px-4 py-2 border-b border-[var(--spock-hair)] bg-[var(--spock-surface)] flex flex-wrap items-center justify-between gap-2 shrink-0">
        <div className="flex flex-wrap items-center gap-1.5">
          {PRESETS.map((preset) => (
            <button
              key={preset.filename}
              type="button"
              onClick={() => {
                setFilename(preset.filename);
                setSource(preset.source);
                setModel("");
                setLocalCheck(null);
                setLintReport(null);
                setError(null);
                setNotice(null);
              }}
              className={`px-2 py-0.5 rounded border text-[11px] font-mono transition-colors ${
                filename === preset.filename
                  ? "border-[var(--spock-teal)] bg-[var(--spock-teal)]/10 text-[var(--spock-teal)] font-semibold"
                  : "border-[var(--spock-hair)] bg-[var(--spock-paper)] text-[var(--spock-ink-2)] hover:text-[var(--spock-ink)]"
              }`}
            >
              {preset.label}
            </button>
          ))}
          <input
            value={filename}
            onChange={(e) => setFilename(e.target.value)}
            aria-label="Spock filename"
            className="ml-1 h-7 w-40 rounded border border-[var(--spock-hair)] bg-[var(--spock-paper)] px-2 text-[11px] font-mono text-[var(--spock-ink)] focus:outline-none focus:border-[var(--spock-teal)]"
          />
          {validation && validation.models.length > 0 && (
            <select
              value={model}
              onChange={(e) => setModel(e.target.value)}
              className="h-7 rounded border border-[var(--spock-hair)] bg-[var(--spock-paper)] px-1.5 text-[11px] font-mono text-[var(--spock-ink)]"
            >
              <option value="">all models</option>
              {validation.models.map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </select>
          )}
        </div>

        <div className="flex items-center gap-2">
          {notice && <span className="text-[11px] text-[var(--spock-teal)]">{notice}</span>}
          {validation && (
            <Badge variant={validation.ok ? "success" : "error"}>
              {validating ? "…" : validation.ok ? "ok" : `${validation.diagnostics.length} err`}
            </Badge>
          )}
          <Button size="sm" variant="secondary" disabled={!isReady} onClick={() => void runFormat()}>
            <SparkleIcon size={12} />
            <span>Format</span>
          </Button>
          <Button size="sm" variant="secondary" disabled={!isReady} onClick={() => void runLint()}>
            <WrenchIcon size={12} />
            <span>Lint</span>
          </Button>
          <Button
            size="sm"
            variant="primary"
            disabled={!isReady || busy}
            onClick={() => void runCheck()}
          >
            <PlayIcon size={12} weight="fill" />
            <span>{busy ? "Checking…" : isReady ? "Check in Browser" : "Loading WASM…"}</span>
          </Button>
        </div>
      </div>

      {error && (
        <div className="px-4 py-2 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)] shrink-0">
          <Banner variant="error">{error}</Banner>
        </div>
      )}

      <div className="flex-1 min-h-0 flex flex-col lg:flex-row overflow-hidden">
        <SpockEditor
          value={source}
          onChange={setSource}
          diagnostics={validation?.diagnostics ?? []}
        />

        <div className="w-full lg:w-[360px] xl:w-[400px] shrink-0 overflow-y-auto p-3.5 space-y-3 border-t lg:border-t-0 lg:border-l border-[var(--spock-hair)] bg-[var(--spock-paper)]">
          {!localCheck && !lintReport && (!validation || validation.diagnostics.length === 0) && (
            <div className="p-4 rounded-lg border border-dashed border-[var(--spock-hair)] bg-[var(--spock-surface)] text-xs text-[var(--spock-ink-2)] space-y-1.5">
              <div className="font-semibold text-[var(--spock-ink)] flex items-center gap-1.5">
                <CheckCircleIcon size={14} className="text-[var(--spock-teal)]" />
                <span>In-browser Spock Model Checker</span>
              </div>
              <p className="leading-relaxed">
                Runs <code>spock.wasm</code> directly inside your browser. Click{" "}
                <strong>Check in Browser</strong> to verify invariants and explore reachable states.
              </p>
            </div>
          )}

          {validation && validation.diagnostics.length > 0 && (
            <div className="rounded-lg border border-rose-500/30 bg-rose-500/5 p-3 space-y-1.5">
              <div className="text-[11px] font-mono font-semibold text-rose-600 dark:text-rose-400">
                Diagnostics ({validation.diagnostics.length})
              </div>
              {validation.diagnostics.map((d, idx) => (
                <div key={idx} className="text-[11px] font-mono">
                  <span className="text-[var(--spock-ink-3)]">
                    {d.line}:{d.column}
                  </span>{" "}
                  <span className="text-[var(--spock-ink)]">{d.message}</span>
                </div>
              ))}
            </div>
          )}

          {localCheck && (
            <div className="rounded-md border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-3 space-y-2">
              <div className="flex items-center justify-between text-[11px] font-mono">
                <span className="font-semibold">Check · {localCheck.ms.toFixed(0)}ms</span>
                <Badge
                  variant={
                    localCheck.report.ok || localCheck.report.verdict === "ok"
                      ? "success"
                      : "error"
                  }
                >
                  {String(localCheck.report.verdict ?? (localCheck.report.ok ? "ok" : "failed"))}
                </Badge>
              </div>
              <div className="text-[11px] font-mono text-[var(--spock-ink-3)]">
                {(localCheck.report.distinct ?? localCheck.report.states ?? 0).toLocaleString()}{" "}
                states · depth {localCheck.report.depth ?? 0}
              </div>
              {localCheck.report.text && (
                <pre className="p-2.5 rounded bg-[var(--spock-paper)] border border-[var(--spock-hair)] text-[11px] font-mono overflow-x-auto max-h-72 text-[var(--spock-ink)] whitespace-pre-wrap leading-[1.45]">
                  {localCheck.report.text}
                </pre>
              )}
            </div>
          )}

          {lintReport && (
            <div className="rounded-lg border border-[var(--spock-hair)] bg-[var(--spock-surface)] p-3 space-y-1.5">
              <div className="text-[11px] font-mono font-semibold">
                Lint ({lintReport.lints.length})
              </div>
              {lintReport.lints.length === 0 ? (
                <div className="text-[11px] font-mono text-[var(--spock-ink-3)]">Clean.</div>
              ) : (
                lintReport.lints.map((l, idx) => (
                  <div key={idx} className="text-[11px] font-mono text-[var(--spock-ink-2)]">
                    <span className="text-[var(--spock-teal)]">{l.code ?? "lint"}</span>: {l.message}
                  </div>
                ))
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
